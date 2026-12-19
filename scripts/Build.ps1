#requires -Version 7.0
[CmdletBinding()]
param([string]$OutputDir,[switch]$Test,[switch]$Setup,[switch]$LocalTools,[switch]$Baseline)
$ErrorActionPreference='Stop'
$root=Split-Path -Parent $PSScriptRoot
. "$PSScriptRoot/Package.ps1"
$version=Get-FlowVersion
$profile=if($Baseline){'release'}else{'compact'}
if (!$OutputDir) { $OutputDir="$root\dist\candidate-$([guid]::NewGuid().ToString('N'))\FDR Flow" }
$dest=$ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputDir)
if ((Test-Path -LiteralPath $dest) -and (Get-ChildItem -LiteralPath $dest -Force | Select-Object -First 1)) {
    throw "请选择空目录，以免覆盖其他版本。$dest"
}
$folder=Split-Path -Parent $dest
if (($Setup -and (Test-Path -LiteralPath "$folder\FDR Flow-Setup-$version-x64.exe"))){throw "已有同名产物，请使用空暂存目录。"}
if ($LocalTools) {
    $tools=Join-Path $env:LOCALAPPDATA 'FDRFlow-Build'
    $env:CARGO_HOME="$tools\cargo"
    $env:RUSTUP_HOME="$tools\rustup"
    $env:CARGO_TARGET_DIR="$tools\target"
    $env:PATH="$env:CARGO_HOME\bin;$env:PATH"
    $pf=[Environment]::GetFolderPath('ProgramFilesX86')
    $vc=Get-ChildItem -Directory "$pf\Microsoft Visual Studio\*\BuildTools\VC\Tools\MSVC\*" |
        Sort-Object Name -Descending | Select-Object -First 1 -ExpandProperty FullName
    if ($vc -and (Test-Path -LiteralPath "$tools\sdk\c\um\x64")) {
        $env:LIB="$vc\lib\x64;$tools\sdk\c\um\x64;$tools\sdk\c\ucrt\x64;$env:LIB"
        $env:PATH="$vc\bin\Hostx86\x64;$env:PATH"
    }
    if (!(Test-Path -LiteralPath "$env:DOTNET_ROOT\dotnet.exe") -and (Test-Path -LiteralPath "$tools\dotnet\dotnet.exe")) {
        $env:DOTNET_ROOT="$tools\dotnet"
    }
    $env:CARGO_PROFILE_RELEASE_DEBUG='0'
}
& "$PSScriptRoot/Test-Catalog.ps1"
Push-Location -LiteralPath $root
try {
    if ($Test) {
        cargo test --release --locked
        if ($LASTEXITCODE -ne 0){throw "Rust tests failed"}
    }
    cargo build --profile $profile --locked
    if ($LASTEXITCODE -ne 0){throw "Rust build failed"}
    $target=(cargo metadata --format-version=1 --no-deps --locked | ConvertFrom-Json).target_directory
    & "$PSScriptRoot/Build-Transport.ps1" -Test:$Test
    & "$root\engine\Publish.ps1" -Transport $env:FlowNativeDll -OutputDir $dest -Test:$Test
    Copy-Item -LiteralPath "$target\$profile\FlowUI.exe" -Destination "$dest\UI"
    & "$root\scripts\Set-FlowIcon.ps1" -Exe "$dest\UI\FlowUI.exe" -Icon "$root\assets\fd.ico"
    Copy-Item -LiteralPath "$root\assets\classification.json" -Destination "$dest\Rules"
    Copy-Item -LiteralPath "$root\docs\使用说明.md" -Destination "$dest\README.md"
    if (Get-ChildItem -LiteralPath $dest -Recurse -File -Filter '*webview*') {throw 'Unexpected browser dependency'}
    $driverDir=(New-Item -ItemType Directory -Path "$dest\Drivers" -Force).FullName
    $driver=Join-Path (New-Item -ItemType Directory -Path "$root\.work" -Force).FullName 'usb-final.exe'
    if(!(Test-Path -LiteralPath $driver)){
        Invoke-WebRequest 'https://github.com/vadimgrn/usbip-win2/releases/download/v.0.9.8.1/USBip-0.9.8.1-x64.exe' -OutFile $driver
    }
    if((Get-FileHash -LiteralPath $driver).Hash -ne '38CAD6D4432B52D5BB9409D9AD03B72FDFFC4ADA4CD3A48FBECA1A2752A8518A' -or
       (Get-AuthenticodeSignature -LiteralPath $driver).Status -ne 'Valid'){throw 'USBip driver verification failed'}
    Copy-Item -LiteralPath $driver -Destination "$driverDir\USBip-0.9.8.1-x64.exe"
    Test-FlowPayload $dest $version
    if ($Setup) { & "$root\scripts\Build-Setup.ps1" -BuildDir $dest -Destination $folder -Baseline:$Baseline }

    Write-Output "FDR Flow $version  $dest"
} finally { Pop-Location }
