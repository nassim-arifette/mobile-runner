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
        Expand-Archive -Path $zip -DestinationPath $dest -Force
    } finally {Remove-Item -Force $zip -ErrorAction SilentlyContinue}
}

switch ($Runtime) {
'android' {
    if (!(Get-Command java -ErrorAction SilentlyContinue)) {throw 'Install JDK 17 or newer first.'}
    $sdk=if ($env:ANDROID_HOME) {$env:ANDROID_HOME} elseif ($env:ANDROID_SDK_ROOT) {$env:ANDROID_SDK_ROOT} else {Join-Path $root 'sdk'}
    $env:ANDROID_HOME=$sdk
    $cmdlineDir=Join-Path $sdk 'cmdline-tools'
    $latestDir=Join-Path $cmdlineDir 'latest'
    $tools=Join-Path $latestDir 'bin'
    $sdkmanager=Join-Path $tools 'sdkmanager.bat'
    $avdmanager=Join-Path $tools 'avdmanager.bat'
    $emuExe=Join-Path (Join-Path $sdk 'emulator') 'emulator.exe'
    if (!(Test-Path $sdkmanager)) {
        $stage=Join-Path $root ([guid]::NewGuid().ToString())
        try {
            Get-Zip 'https://dl.google.com/android/repository/commandlinetools-win-11076708_latest.zip' '4d6931209eebb1bfb7c7e8b240a6a3cb3ab24479ea294f3539429574b1eec862' $stage
            New-Item -ItemType Directory -Force $cmdlineDir | Out-Null
            Move-Item (Join-Path $stage 'cmdline-tools') $latestDir
        } finally {Remove-Item -Recurse -Force $stage -ErrorAction SilentlyContinue}
    }
    $image=$env:MOBILE_ANDROID_IMAGE
    if (!$image) {$image='system-images;android-35;google_apis;x86_64'}
    $name=$env:MOBILE_AVD
    if (!$name) {$name='MobileRunner'}
    & $sdkmanager "--sdk_root=$sdk" --licenses
    if ($LASTEXITCODE) {exit $LASTEXITCODE}
    & $sdkmanager "--sdk_root=$sdk" 'platform-tools' 'emulator' $image
    if ($LASTEXITCODE) {exit $LASTEXITCODE}
    $avds=@(& $emuExe -list-avds)
    if ($LASTEXITCODE) {exit $LASTEXITCODE}
    if ($avds -notcontains $name) {
        'no' | & $avdmanager create avd --name $name --package $image --device pixel
        if ($LASTEXITCODE) {exit $LASTEXITCODE}
        $cfg=Join-Path (Join-Path (Join-Path $env:USERPROFILE '.android') 'avd') ($name+'.avd\config.ini')
        if (Test-Path $cfg) {
            Add-Content -Path $cfg -Value @(
                'hw.ramSize = 1024M',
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
    if (!(Test-Path (Join-Path $dst '.git'))) {
        if (!(Get-Command git -ErrorAction SilentlyContinue)) {throw 'Install Git for Windows first.'}
        git clone --depth 1 https://github.com/atomsprout/vphone-windows.git $dst
        if ($LASTEXITCODE) {exit $LASTEXITCODE}
    }
    # The upstream launcher reads resource limits from -Smp, -Mem and VPHONE_TB_SIZE.
    # Forward the Studio display settings where the launcher builds its QEMU arguments.
    $launcher = Join-Path (Join-Path $dst 'app') 'vphone.ps1'
    if (Test-Path -LiteralPath $launcher) {
        $original = [IO.File]::ReadAllText($launcher)
        # The upstream RAM-based calculation ends with a 1 GiB floor on explicit overrides.
        $scriptText = $original.Replace('[Math]::Max(1024, [int]$env:VPHONE_TB_SIZE)', '[Math]::Max(512, [int]$env:VPHONE_TB_SIZE)')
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
            $managed = @'
# Mobile Runner: VM disk lock
$mobileManaged = $env:MOBILE_VPHONE_MANAGED -eq '1' -and !$Gui -and $PSBoundParameters.ContainsKey('VM')
$mobileHeadless = $mobileManaged -and $env:MOBILE_VPHONE_HEADLESS -eq '1'
if ($mobileManaged) {
    # QEMU opens the raw image twice with file.locking=off. Hold a separate
    # exclusive handle across startup and for the life of this VM. A stale
    # lock file is harmless, as Windows releases handles on process exit.
    $mobileLease = [IO.File]::Open((Join-Path $VM '.mobile-runner.lock'), 'OpenOrCreate', 'ReadWrite', 'None')
    # Also refuse a disk already open by an older or standalone launcher.
    [IO.File]::Open((Join-Path $VM 'Disk.img'), 'Open', 'Read', 'None').Dispose()
    if ($mobileHeadless) { $NoBar = $true }
} elseif (Get-Process qemu-system-aarch64 -ErrorAction SilentlyContinue) {
'@
            $scriptText = $scriptText.Replace($guard, $managed)
            $scriptText = $scriptText.Replace($window, '$env:REIMS_VGPU_WINDOW = if ($mobileHeadless) { ''0'' } else { ''1'' }')
            $scriptText += [Environment]::NewLine + @'
if ($mobileManaged) {
    try { $p.WaitForExit(); exit $p.ExitCode }
    finally { $mobileLease.Dispose() }
}
'@
        }
        if ($scriptText -cne $original) {
            $parseErrors = $null
            [void][Management.Automation.Language.Parser]::ParseInput($scriptText, [ref]$null, [ref]$parseErrors)
            if ($parseErrors) { throw "Cannot update vphone-windows launcher: $parseErrors" }
            $stage = $launcher + '.' + [guid]::NewGuid().ToString()
            try {
                [IO.File]::WriteAllText($stage, $scriptText, [Text.UTF8Encoding]::new($true))
                [IO.File]::Replace($stage, $launcher, [Management.Automation.Language.NullString]::Value)
            } finally { Remove-Item -LiteralPath $stage -Force -ErrorAction SilentlyContinue }
        }
    } else {
        throw "Missing vphone-windows launcher: $launcher"
    }
    New-Item -ItemType Directory -Force $vms | Out-Null
    $readme=Join-Path $dst 'README.md'
    $vmExample=Join-Path $vms '<iphone-name>'
    Write-Host "vphone-windows installed & Eco-tuned in: $dst"
    Write-Host ""
    Write-Host "Next steps for your local Windows iPhone VM (no Mac or Xcode required):"
    Write-Host "  1. Follow $readme to prepare the iOS VM folder (Disk.img, nvram.bin, config.plist)."
    Write-Host "  2. Copy the VM folder to: $vmExample"
    Write-Host "  3. Run 'mobile-runner.exe studio': the VM will be auto-detected in the sidebar."
}
default {exit 2}
}
