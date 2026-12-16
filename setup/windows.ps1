param([Parameter(Mandatory=$true)][string]$Runtime)
$ErrorActionPreference='Stop'
$root=$env:MOBILE_RUNNER_HOME
if (!$root) {throw 'MOBILE_RUNNER_HOME missing'}
New-Item -ItemType Directory -Force $root | Out-Null

function Get-Zip($url,$sha,$dest) {
    $zip=Join-Path $root ([guid]::NewGuid().ToString()+'.zip')
    try {
        $ProgressPreference='SilentlyContinue'
        if (Get-Command curl.exe -ErrorAction SilentlyContinue) {
            & curl.exe -fsSL -o $zip $url
            if ($LASTEXITCODE) {throw "curl download failed ($LASTEXITCODE)"}
        } else {
            Invoke-WebRequest -UseBasicParsing -Uri $url -OutFile $zip
        }
        if ((Get-FileHash $zip -Algorithm SHA256).Hash.ToLower() -ne $sha) {throw 'SHA256 mismatch'}
        Expand-Archive -LiteralPath $zip -DestinationPath $dest
    } finally {Remove-Item -Force -LiteralPath $zip -ErrorAction SilentlyContinue}
}

switch ($Runtime) {
'android' {
    if (!$env:JAVA_HOME) {
        $candidates=@(Join-Path $root 'jdk')
        if ($env:LOCALAPPDATA) { $candidates+=Join-Path $env:LOCALAPPDATA 'mobile-runner\jdk' }
        foreach ($candidate in $candidates) {
            if (Test-Path -LiteralPath (Join-Path $candidate 'bin\java.exe') -PathType Leaf) {
                $env:JAVA_HOME=$candidate
                break
            }
        }
    }
    if ($env:JAVA_HOME) {
        if (!(Test-Path -LiteralPath (Join-Path $env:JAVA_HOME 'bin\java.exe') -PathType Leaf)) {
            throw 'JAVA_HOME must point to a JDK 17 or newer.'
        }
    } elseif (!(Get-Command java.exe -ErrorAction SilentlyContinue)) {
        throw "Install JDK 17 or newer, set JAVA_HOME or unpack the JDK into $root\jdk."
    }
    $sdk=if ($env:ANDROID_HOME) {$env:ANDROID_HOME} elseif ($env:ANDROID_SDK_ROOT) {$env:ANDROID_SDK_ROOT} else {
        $managed=Join-Path $root 'sdk'
        function Test-SdkManager($path) {
            (Test-Path -LiteralPath (Join-Path $path 'cmdline-tools\latest\bin\sdkmanager.bat') -PathType Leaf) -or
                (Test-Path -LiteralPath (Join-Path $path 'cmdline-tools\22.0\bin\sdkmanager.bat') -PathType Leaf)
        }
        if ($env:LOCALAPPDATA -and !(Test-SdkManager $managed) -and
            (Test-SdkManager (Join-Path $env:LOCALAPPDATA 'Android\Sdk'))) {
            Join-Path $env:LOCALAPPDATA 'Android\Sdk'
        } else { $managed }
    }
    $env:ANDROID_HOME=$sdk
    $cmdlineDir=Join-Path $sdk 'cmdline-tools'
    $latestDir=Join-Path $cmdlineDir 'latest'
    $tools=Join-Path $latestDir 'bin'
    # Match the Rust SDK selection when 22.0 is installed alongside an older bootstrap.
    $upgraded=Join-Path $cmdlineDir '22.0\bin'
    if ((Test-Path -LiteralPath (Join-Path $upgraded 'sdkmanager.bat') -PathType Leaf) -and
        (Test-Path -LiteralPath (Join-Path $upgraded 'avdmanager.bat') -PathType Leaf)) {
        $props=Join-Path $latestDir 'source.properties'
        if (!(Test-Path -LiteralPath (Join-Path $tools 'sdkmanager.bat') -PathType Leaf) -or
            !(Test-Path -LiteralPath (Join-Path $tools 'avdmanager.bat') -PathType Leaf) -or
            ((Test-Path -LiteralPath $props -PathType Leaf) -and
              [IO.File]::ReadAllText($props) -match '(?m)^Pkg\.Revision\s*=\s*(\d+)' -and [int]$Matches[1] -lt 22)) {
            $tools=$upgraded
        }
    }
    $sdkmanager=Join-Path $tools 'sdkmanager.bat'
    $avdmanager=Join-Path $tools 'avdmanager.bat'
    $emuExe=Join-Path (Join-Path $sdk 'emulator') 'emulator.exe'
    if (!(Test-Path -LiteralPath $sdkmanager -PathType Leaf) -or !(Test-Path -LiteralPath $avdmanager -PathType Leaf)) {
        if (Test-Path -LiteralPath $latestDir) {
            throw "Incomplete SDK in $latestDir. Repair the command-line tools or install version 22.0 alongside it."
        }
        # Stage on the destination volume. Directory.Move fails if a concurrent
        # installation has already populated latest.
        New-Item -ItemType Directory -Force $cmdlineDir | Out-Null
        $parent=(Resolve-Path -LiteralPath $cmdlineDir).ProviderPath
        $stage=Join-Path $parent ('.setup-'+[guid]::NewGuid().ToString())
        New-Item -ItemType Directory -Path $stage | Out-Null
        try {
            Get-Zip 'https://dl.google.com/android/repository/commandlinetools-win-15859902_latest.zip' '90ae805d20434428bffcb699c290860f19bb5f66a67e6b330067e3de801fb04a' $stage
            [IO.Directory]::Move((Join-Path $stage 'cmdline-tools'), (Join-Path $parent 'latest'))
        } finally {
            $item=Get-Item -LiteralPath $stage -Force -ErrorAction SilentlyContinue
            if ($item -and $item.FullName -eq $stage -and $item.Parent.FullName -eq $parent -and
                !($item.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
                Remove-Item -LiteralPath $stage -Recurse -Force
            }
        }
    }
    $image=$env:MOBILE_ANDROID_IMAGE
    if (!$image) {$image='system-images;android-35;google_apis;x86_64'}
    $name=$env:MOBILE_AVD
    if ([string]::IsNullOrWhiteSpace($name)) {$name='MobileRunner'}
    # Ask only for licenses associated with the packages being installed.
    & $sdkmanager "--sdk_root=$sdk" 'platform-tools' 'emulator' $image
    if ($LASTEXITCODE) {exit $LASTEXITCODE}
    $avds=@(& $emuExe -list-avds)
    if ($LASTEXITCODE) {exit $LASTEXITCODE}
    if ($avds -notcontains $name) {
        $device=$env:MOBILE_AVD_DEVICE
        if ([string]::IsNullOrWhiteSpace($device)) {
            # The newest Pixel phone profile these command-line tools know.
            # Warnings on stderr must not stop setup here.
            $known=@()
            try {
                $ErrorActionPreference='Continue'
                $known=@(& $avdmanager list device -c 2>$null | ForEach-Object { "$_".Trim() })
            } catch {
            } finally {
                $ErrorActionPreference='Stop'
            }
            $device='pixel'
            foreach ($candidate in 'pixel_10','pixel_9','pixel_8','pixel_7') {
                if ($known -contains $candidate) { $device=$candidate; break }
            }
        } elseif ($device.StartsWith('-')) {
            throw 'MOBILE_AVD_DEVICE must be a device profile ID, such as pixel_9.'
        }
        'no' | & $avdmanager create avd --name $name --package $image --device $device
        if ($LASTEXITCODE) {exit $LASTEXITCODE}
        $avdDir=if ($env:ANDROID_AVD_HOME) { $env:ANDROID_AVD_HOME }
            elseif ($env:ANDROID_USER_HOME) { Join-Path $env:ANDROID_USER_HOME 'avd' }
            elseif ($env:HOME) { Join-Path $env:HOME '.android\avd' }
            else { Join-Path $env:USERPROFILE '.android\avd' }
        $meta=Join-Path $avdDir ($name+'.ini')
        $target=$image.Split(';')[1]
        if ($target -match '^android-[0-9]+\.[0-9]+(-beta[0-9]+)?$' -and (Test-Path -LiteralPath $meta)) {
            # Command-line Tools 12.0 can misidentify decimal API levels.
            $lines=[IO.File]::ReadAllLines($meta)
            if ($lines -contains 'target=android-0') {
                [IO.File]::WriteAllLines($meta,[string[]]($lines -replace '^target=android-0$',"target=$target"))
            }
        }
        $cfg=Join-Path $avdDir ($name+'.avd\config.ini')
        if (Test-Path -LiteralPath $cfg) {
            $ram=if ($target -match '^android-3[78]\.') {'4096M'} else {'1024M'}
            # Drop every key set below, so that each appears once.
            $config=@([IO.File]::ReadAllLines($cfg) | Where-Object {$_ -notmatch '^(disk\.dataPartition\.size|hw\.ramSize|hw\.cpu\.ncore|vm\.heapSize|showDeviceFrame|hw\.camera\.(back|front)|hw\.audio(Input|Output))\s*='})
            [IO.File]::WriteAllLines($cfg,[string[]]$config)
            Add-Content -LiteralPath $cfg -Value @(
                'disk.dataPartition.size = 6442450944',
                "hw.ramSize = $ram",
                'hw.cpu.ncore = 2',
                'vm.heapSize = 256M',
                'showDeviceFrame = no',
                'hw.camera.back = none',
                'hw.camera.front = none',
                'hw.audioInput = no',
                'hw.audioOutput = no'
            )
        }
    }
}
'ios' {
    $dst=Join-Path $root 'vphone'
    $vms=Join-Path $dst 'vms'
    $app=Join-Path $dst 'app'
    $managedLauncher=Join-Path $app 'mobile-runner.ps1'
    $package=$env:MOBILE_VPHONE_WINDOWS_DIR
    if (!$package -and $env:LOCALAPPDATA) {
        $default=Join-Path $env:LOCALAPPDATA 'Programs\vphone-windows'
        if (Test-Path -LiteralPath $default -PathType Container) { $package=$default }
    }
    Write-Host 'vphone-windows requires Windows x64, at least 16 GB of RAM and a Vulkan GPU with VK_EXT_external_memory_host. Creating a new iOS image uses WSL2.'
    $install='Install vphone-windows from https://github.com/atomsprout/vphone-windows/releases/latest and rerun setup ios. For a custom installation, set MOBILE_VPHONE_WINDOWS_DIR to its directory.'
    if ($package) {
        $package=(Resolve-Path -LiteralPath $package).Path
        foreach ($file in 'vphone.ps1','vphone-ctl.ps1','vphone-devices.ps1','vphone-transfer-ui.ps1','bin\qemu-system-aarch64.exe') {
            if (!(Test-Path -LiteralPath (Join-Path $package $file) -PathType Leaf)) {
                throw "Missing $file under $package. $install"
            }
        }
        $launcher=Join-Path $package 'vphone.ps1'
        $qemu=Join-Path $package 'bin\qemu-system-aarch64.exe'
    } else {
        $launcher=Join-Path $app 'vphone.ps1'
        if (!(Test-Path -LiteralPath (Join-Path $dst '.git')) -and !(Test-Path -LiteralPath $launcher)) {
            throw $install
        }
        $qemu=$null
        foreach ($relative in 'app\bin','_work\out\qemu-release','_work\qemu-vphone\build-opt','_work\qemu-vphone\build') {
            $candidate=Join-Path (Join-Path $dst $relative) 'qemu-system-aarch64.exe'
            if (Test-Path -LiteralPath $candidate -PathType Leaf) { $qemu=$candidate; break }
        }
        if (!$qemu) {
            throw "This checkout has no qemu-system-aarch64.exe. Build the vphone fork as described in $dst\README.md. $install"
        }
    }
    # The upstream launcher reads resource limits from -Smp, -Mem and VPHONE_TB_SIZE.
    # Forward the Studio display settings where the launcher builds its QEMU arguments.
    if (Test-Path -LiteralPath $launcher -PathType Leaf) {
        # Preserve the upstream translation-cache sizing and its override limits.
        $scriptText = [IO.File]::ReadAllText($launcher)
        if ($package) {
            # Keep the installed helpers, DLLs and BIOS next to their original launcher.
            # The runner owns only a patched copy in its own app directory.
            $scriptText = $scriptText.Replace('Join-Path $PSScriptRoot ', "Join-Path '" + $package.Replace("'", "''") + "' ")
            if ($scriptText.Contains('$PSScriptRoot') -or !$scriptText.Contains('bin\qemu-system-aarch64.exe')) {
                throw 'Unsupported vphone-windows package layout.'
            }
        }
        # A managed VM must not update the standalone UI's shared last-phone file.
        $scriptText = $scriptText.Replace('if (Test-PhoneFolder $VM) {', 'if ($env:MOBILE_VPHONE_MANAGED -ne ''1'' -and (Test-PhoneFolder $VM)) {')
        $settings = @'
if ($env:GFX_RES -match '^[0-9]{3,5}x[0-9]{3,5}$') { $res = $env:GFX_RES }
$refresh = if ($env:GFX_FPS -match '^[1-9][0-9]{0,2}$') { $env:GFX_FPS } else { '30' }
'@
        if ($scriptText -match 'gfx-modes=\$res@(60|30)"' -and $scriptText.Contains('$machine = "vresearch101,')) {
            $scriptText = $scriptText.Replace('$machine = "vresearch101,', $settings + [Environment]::NewLine + '$machine = "vresearch101,')
            $scriptText = $scriptText.Replace('gfx-modes=$res@60"', 'gfx-modes=$res@$refresh"').Replace('gfx-modes=$res@30"', 'gfx-modes=$res@$refresh"')
        }
        # A standalone GUI launch still uses the upstream process-wide check.
        # Only the runner allocates separate QMP and vsock ports for each VM.
        if (!$scriptText.Contains('# Mobile Runner: VM disk lock')) {
            $guard = 'if (Get-Process qemu-system-aarch64 -ErrorAction SilentlyContinue) {'
            $window = '$env:REIMS_VGPU_WINDOW = ''1'''
            foreach ($anchor in $guard, $window, '$p = Start-Process -FilePath $Qemu ', 'if ($Vsock -gt 0 -and -not $NoBar) {') {
                if ([regex]::Matches($scriptText, [regex]::Escape($anchor)).Count -ne 1) {
                    throw "Unsupported vphone-windows launcher. Missing or ambiguous: $anchor"
                }
            }
            # Only enable disposable replicas for the known two-drive layout.
            # Older launchers can keep starting ordinary VMs unchanged.
            $files = 'foreach ($f in $PhoneFiles) {'
            $flash = '"file=$vmQemu/Disk.img,if=pflash,format=raw,file.locking=off"'
            $disk = '"file=$vmQemu/Disk.img,if=none,id=root-pci,format=raw,file.locking=off$diskCache"'
            $exportGuard = 'if ($Export) {'
            $compatible = $true
            foreach ($anchor in $files, $flash, $disk, $exportGuard) {
                if ([regex]::Matches($scriptText, [regex]::Escape($anchor)).Count -ne 1) { $compatible = $false }
            }
            $prepare = "throw 'This vphone launcher does not support disposable VMs.'"
            if ($compatible) {
                $prepare = @'
# mobile-runner: disposable-vphone-v1
    if (!$mobileManaged -or !$mobileMarker -or !$env:MOBILE_VPHONE_BASE -or $Export -or $Extra) {
        throw 'A disposable VM requires a managed private folder, a marker and a base. Export and extra drives are not supported.'
    }
    $base = $env:MOBILE_VPHONE_BASE
    if (![IO.Path]::IsPathRooted($base) -or ([IO.Path]::DirectorySeparatorChar -eq '\' -and $base -notmatch '^[A-Za-z]:[\\/]')) {
        throw 'MOBILE_VPHONE_BASE must be an absolute local path.'
    }
    $base = [IO.Path]::GetFullPath($base)
    $private = [IO.Path]::GetFullPath($VM)
    if ($private.TrimEnd([char[]]'\/') -eq $base.TrimEnd([char[]]'\/') -or $private.IndexOfAny([char[]]'[]') -ge 0) {
        throw 'Invalid private VM directory.'
    }
    $sourceDisk = Join-Path $base 'Disk.img'
    foreach ($path in @($base, $sourceDisk, $private) + [IO.Directory]::GetFileSystemEntries($private)) {
        if ([IO.File]::GetAttributes($path) -band [IO.FileAttributes]::ReparsePoint) {
            throw 'Disposable VMs require local files without links.'
        }
    }
    if ((Get-Item -Force -LiteralPath $mobileMarker).Length -ne 1 -or [IO.File]::ReadAllBytes($mobileMarker)[0] -ne 49) {
        throw 'Invalid disposable VM marker.'
    }
    if ((Test-Path -LiteralPath (Join-Path $private 'Disk.img')) -or
        (Test-Path -LiteralPath (Join-Path $private 'Disk.qcow2')) -or
        (Test-Path -LiteralPath (Join-Path $base 'Disk.qcow2'))) {
        throw 'Disposable VMs support a raw base only and no private input disk.'
    }
    if ((Test-Path -LiteralPath (Join-Path $base '.vphone-copy-started')) -and
        !(Test-Path -LiteralPath (Join-Path $base '.vphone-copy-done') -PathType Leaf)) {
        throw 'Incomplete vphone base copy.'
    }
    # Rust arms the launcher only after it belongs to its kill-on-close job.
    # Never spawn an unowned emulator if the caller exits during startup.
    $armed = Join-Path $private '.mobile-runner-armed'
    $elapsed = [Diagnostics.Stopwatch]::StartNew()
    while (![IO.File]::Exists($armed)) {
        if ($elapsed.ElapsedMilliseconds -ge 10000) { throw 'Disposable VM was not armed within 10 seconds.' }
        Start-Sleep -Milliseconds 25
    }
    # Hold the read share until QEMU exits. Other replicas may read the same
    # base, but neither a managed nor a standalone VM can open it for writing.
    $mobileBaseLease = [IO.File]::Open($sourceDisk, 'Open', 'Read', 'Read')
    if (!$mobileBaseLease.Length) { throw 'Empty base disk.' }
    $mobileDisk = $sourceDisk.Replace('\', '/').Replace(',', ',,')
    # QEMU puts its temporary QCOW2 in g_get_tmp_dir(). Contain leftovers
    # from an interrupted run in the disposable directory too.
    $env:TMP = $env:TEMP = $env:TMPDIR = $private
'@
                $scriptText = $scriptText.Replace($files, $files + ' if ($mobileBaseLease -and $f -eq ''Disk.img'') { continue }')
                $scriptText = $scriptText.Replace($flash, '$(if ($mobileBaseLease) { "file=$mobileDisk,if=pflash,format=raw,readonly=on,file.locking=off" } else { ' + $flash + ' })')
                $scriptText = $scriptText.Replace($disk, '$(if ($mobileBaseLease) { "file=$mobileDisk,if=none,id=root-pci,format=raw,snapshot=on" } else { ' + $disk + ' })')
            }
            $init = @'
# Mobile Runner: VM disk lock
$mobileManaged = $env:MOBILE_VPHONE_MANAGED -eq '1' -and !$Gui -and $PSBoundParameters.ContainsKey('VM')
$mobileHeadless = $mobileManaged -and $env:MOBILE_VPHONE_HEADLESS -eq '1'
$mobileBaseLease = $null
$mobileMarker = $null
if ($PSBoundParameters.ContainsKey('VM')) {
    $candidate = Join-Path $VM '.mobile-runner-disposable'
    if (Test-Path -LiteralPath $candidate) { $mobileMarker = $candidate }
}
if ($mobileMarker -or $env:MOBILE_VPHONE_BASE) {
    # prepare-disposable
}
'@
            $init = $init.Replace('    # prepare-disposable', $prepare) + [Environment]::NewLine
            $managed = @'
if ($mobileManaged) {
    # QEMU opens the raw image twice with file.locking=off. Hold a separate
    # exclusive handle across startup and for the life of this VM. A stale
    # lock file is harmless, as Windows releases handles on process exit.
    $mobileLease = [IO.File]::Open((Join-Path $VM '.mobile-runner.lock'), 'OpenOrCreate', 'ReadWrite', 'None')
    # Also refuse a disk already open by an older or standalone launcher.
    if (!$mobileBaseLease) { [IO.File]::Open((Join-Path $VM 'Disk.img'), 'Open', 'Read', 'None').Dispose() }
    if ($mobileHeadless) { $NoBar = $true }
} elseif (Get-Process qemu-system-aarch64 -ErrorAction SilentlyContinue) {
'@
            if ($compatible) {
                $scriptText = $scriptText.Replace($exportGuard, $init + $exportGuard)
            } else {
                $managed = $init + $managed
            }
            $scriptText = $scriptText.Replace($guard, $managed)
            $scriptText = $scriptText.Replace($window, '$env:REIMS_VGPU_WINDOW = if ($mobileHeadless) { ''0'' } else { ''1'' }')
            $scriptText += [Environment]::NewLine + @'
if ($mobileManaged) {
    try { $p.WaitForExit(); exit $p.ExitCode }
    finally {
        if ($mobileBaseLease) { $mobileBaseLease.Dispose() }
        $mobileLease.Dispose()
    }
}
'@
        }
        New-Item -ItemType Directory -Force $app | Out-Null
        if (!(Test-Path -LiteralPath $managedLauncher) -or [IO.File]::ReadAllText($managedLauncher) -cne $scriptText) {
            $parseErrors = $null
            [void][Management.Automation.Language.Parser]::ParseInput($scriptText, [ref]$null, [ref]$parseErrors)
            if ($parseErrors) { throw "Cannot update vphone-windows launcher: $parseErrors" }
            $stage = $managedLauncher + '.' + [guid]::NewGuid().ToString()
            try {
                [IO.File]::WriteAllText($stage, $scriptText, [Text.UTF8Encoding]::new($true))
                if (Test-Path -LiteralPath $managedLauncher) {
                    [IO.File]::Replace($stage, $managedLauncher, [Management.Automation.Language.NullString]::Value)
                } else {
                    [IO.File]::Move($stage, $managedLauncher)
                }
            } finally { Remove-Item -LiteralPath $stage -Force -ErrorAction SilentlyContinue }
        }
    } else {
        throw "Missing vphone-windows launcher: $launcher"
    }
    New-Item -ItemType Directory -Force $vms | Out-Null
    Write-Host "Configured $managedLauncher with $qemu"
    Write-Host 'iOS is not bundled. Follow https://github.com/atomsprout/vphone-windows#readme to prepare a VM with Disk.img, nvram.bin, ecid, config.plist and the boot ROMs.'
    Write-Host "Stop the VM before launching it in Studio. Use the standard vphone-windows phone directory, a folder under $vms or set MOBILE_VPHONE_VMS to your VM directory."
    Write-Host 'Rerun setup ios after updating vphone-windows.'
}
default {exit 2}
}
