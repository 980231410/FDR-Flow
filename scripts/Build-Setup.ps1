param([string]$BuildDir='dist\FDR Flow',[string]$Destination,[switch]$Baseline)
$ErrorActionPreference='Stop'
Push-Location (Split-Path -Parent $PSScriptRoot)
try {
    $build=(Resolve-Path -LiteralPath $BuildDir).Path
    . "$PSScriptRoot/Version.ps1"
    $version=Get-FlowVersion
    Assert-FlowVersion "$(Join-Path $BuildDir 'FDR Flow.exe')" $version
    if($version -notmatch '^\d+\.\d+\.\d+$' -or !(Test-Path -LiteralPath "$build\Devices\FDDeviceHost.exe")){throw 'Run Build.ps1 first'}
    $cache=New-Item -ItemType Directory -Force -Path '.work\installer-tools'
    function Get-SetupDependency([string]$Uri,[string]$File,[string]$Sha256){
        if(!(Test-Path -LiteralPath $File)){Invoke-WebRequest -Uri $Uri -OutFile $File}
        if((Get-FileHash -LiteralPath $File).Hash -ne $Sha256){throw "Unexpected SHA-256 for $File"}
    }
    $pkg=Join-Path $cache.FullName 'tools.innosetup.7.1.1.nupkg'
    Get-SetupDependency 'https://api.nuget.org/v3-flatcontainer/tools.innosetup/7.1.1/tools.innosetup.7.1.1.nupkg' $pkg '116CC1548C861F2F9BB9AEF9B3017ED834E49804B6435853A8B6BA2E8F76BA67'
    $compiler=Join-Path $cache.FullName 'tools\ISCC.exe'
    if(!(Test-Path -LiteralPath $compiler)){[IO.Compression.ZipFile]::ExtractToDirectory($pkg,$cache.FullName)}
    $driver=Join-Path $build 'Drivers\USBip-0.9.8.1-x64.exe'
    $driverHash='38CAD6D4432B52D5BB9409D9AD03B72FDFFC4ADA4CD3A48FBECA1A2752A8518A'
    if((Get-FileHash -LiteralPath $driver).Hash -ne $driverHash){throw 'Unexpected USBip package'}
    foreach($item in $compiler,$driver){
        if((Get-AuthenticodeSignature -LiteralPath $item).Status -ne 'Valid'){throw "Signature check failed: $item"}
    }
    $updateTool=Join-Path $cache.FullName 'FD-SetupUpdate.exe'
    $csc=Join-Path $env:WINDIR 'Microsoft.NET\Framework64\v4.0.30319\csc.exe'
    $attrs=New-FlowAttributes $cache $version Setup
    & $csc /nologo /target:winexe /platform:x64 /optimize+ /codepage:65001 "/win32icon:$PSScriptRoot\..\assets\fd.ico" "/out:$updateTool" "$PSScriptRoot\SetupUpdate.cs" "$PSScriptRoot\..\engine\src\UsbipProbe.cs" $attrs
    if($LASTEXITCODE){throw 'Update helper compilation failed'}
    Assert-FlowVersion $updateTool $version
    if(!$Destination){$Destination=Split-Path -Parent $build}
    $mode=if($Baseline){'lzma2/fast'}else{'lzma2/max'}
    & $compiler "/DDestination=$Destination" "/DPackMode=$mode" "/DUpdateTool=$updateTool" "/DBuildDir=$build" "/DVersion=$version" "/DDriver=$driver" "/DDriverHash=$driverHash" "$PSScriptRoot\FDR-Flow.iss"
    if($LASTEXITCODE){throw 'Setup compilation failed'}
    $installer=Join-Path $Destination "FDR Flow-Setup-$version-x64.exe"
    Assert-FlowVersion $installer $version
    Get-FileHash -LiteralPath $installer
} finally {Pop-Location}
