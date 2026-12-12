# Offline build for disposable Android emulators. Every build gets a new test key.
$ErrorActionPreference = 'Stop'
$sdk = $env:ANDROID_HOME
if (!$sdk) { $sdk = $env:ANDROID_SDK_ROOT }
if (!$sdk) { $sdk = Join-Path $env:LOCALAPPDATA 'Android\Sdk' }
$jdk = $env:JAVA_HOME
if (!$jdk) {
    $jdk = Join-Path $env:LOCALAPPDATA 'mobile-runner\jdk'
    if (!(Test-Path -LiteralPath "$jdk\bin\javac.exe")) {
        $jdk = Split-Path (Split-Path (Get-Command javac.exe -CommandType Application).Source)
    }
}
$bin = Join-Path (Resolve-Path -LiteralPath $jdk).Path 'bin'
$version = if ($env:BUILD_TOOLS) { $env:BUILD_TOOLS } else { '35.0.1' }
$api = if ($env:COMPILE_SDK) { $env:COMPILE_SDK } else { '35' }
$sdk = (Resolve-Path -LiteralPath $sdk).Path
$tools = Join-Path $sdk "build-tools\$version"
$platform = Join-Path $sdk "platforms\android-$api\android.jar"
if (!(Test-Path -LiteralPath $platform) -or !(Test-Path -LiteralPath "$tools\lib\d8.jar")) {
    throw 'Set BUILD_TOOLS and COMPILE_SDK to installed SDK versions.'
}
function Invoke-ReaderBuildTool([string]$Tool, [string[]]$Arguments) {
    & $Tool @Arguments
    if ($LASTEXITCODE -ne 0) { throw "$Tool failed with exit code $LASTEXITCODE" }
}

$artifacts = Join-Path (Split-Path $PSScriptRoot) 'artifacts'
$output = Join-Path $artifacts 'mobile-runner-ui.apk'
$tempRoot = (Resolve-Path -LiteralPath ([IO.Path]::GetTempPath())).Path.TrimEnd('\')
$tempName = 'mobile-runner-ui-' + [guid]::NewGuid().ToString('N')
$tempPath = Join-Path $tempRoot $tempName
$work = New-Item -ItemType Directory -Path $tempPath
Push-Location -LiteralPath $work.FullName
try {
    New-Item -ItemType Directory -Path classes | Out-Null
    Invoke-ReaderBuildTool "$bin\javac.exe" @('-encoding', 'UTF-8', '-source', '8', '-target', '8',
        '-bootclasspath', $platform, '-d', 'classes', "$PSScriptRoot\Reader.java")
    Invoke-ReaderBuildTool "$bin\jar.exe" @('cf', 'classes.jar', '-C', 'classes', '.')
    Invoke-ReaderBuildTool "$bin\java.exe" @('-cp', "$tools\lib\d8.jar", 'com.android.tools.r8.D8',
        '--min-api', '26', '--lib', $platform, '--output', '.', 'classes.jar')
    Invoke-ReaderBuildTool "$tools\aapt.exe" @('package', '-f', '-M', "$PSScriptRoot\AndroidManifest.xml",
        '-I', $platform, '-F', 'base.apk')
    Invoke-ReaderBuildTool "$bin\jar.exe" @('uf', 'base.apk', 'classes.dex')
    Invoke-ReaderBuildTool "$tools\zipalign.exe" @('4', 'base.apk', 'aligned.apk')
    Invoke-ReaderBuildTool "$bin\keytool.exe" @('-genkeypair', '-keystore', 'test.jks', '-alias', 'test',
        '-keyalg', 'RSA', '-keysize', '2048', '-validity', '30', '-storepass', 'android',
        '-keypass', 'android', '-dname', 'CN=Test')
    $signer = "$tools\lib\apksigner.jar"
    Invoke-ReaderBuildTool "$bin\java.exe" @('-jar', $signer, 'sign', '--ks', 'test.jks',
        '--ks-pass', 'pass:android', '--out', 'reader.apk', 'aligned.apk')
    Invoke-ReaderBuildTool "$bin\java.exe" @('-jar', $signer, 'verify', 'reader.apk')
    New-Item -ItemType Directory -Path $artifacts -Force | Out-Null
    Copy-Item -LiteralPath 'reader.apk' -Destination $output -Force
    Write-Output "Built $output"
} finally {
    Pop-Location
    $resolved = (Resolve-Path -LiteralPath $tempPath).Path
    if ($resolved -ne $tempPath -or (Split-Path $resolved) -ne $tempRoot -or
        (Split-Path $resolved -Leaf) -ne $tempName -or (Get-Item -LiteralPath $resolved).LinkType) {
        throw "Unexpected temporary directory: $resolved"
    }
    Remove-Item -LiteralPath $resolved -Recurse -Force
}
