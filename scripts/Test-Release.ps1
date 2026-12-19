#requires -Version 7.0
# This entry point uses synthetic data only. Run in an interactive desktop.
[CmdletBinding()]
param([Parameter(Mandatory)][string]$Folder,[switch]$LocalTools,[switch]$Baseline,[switch]$Build)
$ErrorActionPreference='Stop'
. "$PSScriptRoot/Package.ps1"
$version=Get-FlowVersion
$Folder=$ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Folder)
$package=Join-Path $Folder 'FDR Flow'
$report=Join-Path $Folder ('checks-'+[guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory $report -Force|Out-Null
$rows=[Collections.Generic.List[object]]::new()
function Record-Result($group,$status,$expected,$result,$ms){
    $rows.Add([pscustomobject]@{version=$version;group=$group;status=$status;expected=$expected;actual=$result;ms=$ms})
    $rows|ConvertTo-Json -AsArray -Depth 4|Set-Content -LiteralPath "$report/results.json"
    Write-Host "$status $group $result"
}
function Invoke-Check($group,$expected,[scriptblock]$action){
    $watch=[Diagnostics.Stopwatch]::StartNew()
    $log=Join-Path $report "$group.log"
    try{
        & $action *> $log
        Record-Result $group 'PASS' $expected ((Get-Content $log -Tail 3) -join ' ') $watch.ElapsedMilliseconds
    }catch{
        Record-Result $group 'FAIL' $expected "$_ $($_.InvocationInfo.PositionMessage) $($_.ScriptStackTrace)" $watch.ElapsedMilliseconds
        throw
    }
}
function Expect-Rejection([scriptblock]$check,[string]$expected){
    try{& $check}catch{
        if("$($_.Exception.Message)" -notmatch $expected){throw}
        "rejected $expected"
        return
    }
    throw "Missing rejection $expected"
}
Push-Location $FlowRoot
try{
    if($LocalTools){
        $tools="$env:LOCALAPPDATA\FDRFlow-Build"
        $env:DOTNET_ROOT="$tools\dotnet"
        $env:CARGO_HOME="$tools\cargo"
        $env:RUSTUP_HOME="$tools\rustup"
        $env:CARGO_TARGET_DIR="$tools\target"
        $env:CARGO_PROFILE_RELEASE_DEBUG='0'
        $env:PATH="$tools\dotnet;$tools\cargo\bin;$env:PATH"
        $vc=Get-ChildItem -Directory "$([Environment]::GetFolderPath('ProgramFilesX86'))\Microsoft Visual Studio\*\BuildTools\VC\Tools\MSVC\*"|Sort-Object Name -Descending|Select-Object -First 1 -ExpandProperty FullName
        $env:LIB="$vc\lib\x64;$tools\sdk\c\um\x64;$tools\sdk\c\ucrt\x64;$env:LIB"
        $env:PATH="$vc\bin\Hostx86\x64;$env:PATH"
    }
    foreach($group in 'physical-13-ports','install-upgrade-uninstall','mixed-DPI','soak-30m-8h'){
        Record-Result $group 'NOT_RUN' 'separate controlled acceptance' 'Excluded from offline preview' 0
    }
    if($Build){
        Invoke-Check build 'build installer' {& "$PSScriptRoot/Build.ps1" -OutputDir $package -Setup -Baseline:$Baseline -LocalTools:$LocalTools}
    }
    Invoke-Check distribution 'matching versions, models, driver, hashes' {
        $script:extracted=Test-FlowDistribution $package $Folder "$report/payload" $version
        & "$PSScriptRoot/Test-Catalog.ps1"
        Get-FileHash "$Folder/FDR Flow-Setup-$version-x64.exe"|Export-Csv "$report/artifacts.csv"
        "Verified $(@(Import-Csv "$report/payload/manifest.csv").Count) files"
    }
    Invoke-Check faults 'reject wrong version and missing model' {
        Expect-Rejection {Assert-FlowVersion "$extracted/UI/FlowUI.exe" '0.0.0.0'} 'expected 0.0.0.0'
        $model=Join-Path $extracted 'Models/denoiser_model.onnx'
        Move-Item -LiteralPath $model -Destination "$report/held.onnx"
        try {Expect-Rejection {Test-FlowPayload $extracted $version} 'denoiser_model.onnx'}
        finally {Move-Item -LiteralPath "$report/held.onnx" -Destination $model}
        Test-FlowPayload $extracted $version
    }
    Invoke-Check transport 'native USB/IP clock, protocol and pool' {
        & "$PSScriptRoot/Build-Transport.ps1" -Test
        if((Get-FileHash $env:FlowNativeDll).Hash -ne (Get-FileHash "$package/Runtime/flow_rt.dll").Hash){throw 'Unexpected transport binary'}
    }
    Invoke-Check host 'native device host tests' {
        cargo test --locked --release --manifest-path native/device-host/Cargo.toml
        if($LASTEXITCODE){throw 'native host tests'}
        if(Get-ChildItem "$package/Runtime" -Filter 'FDDeviceHost*'){throw 'unexpected managed host'}
    }
    Invoke-Check engine '01-29 simulated routes, effects, telemetry, profiles, drivers, cleanup, logs' {
        $env:FDR_PATCH_BENCH='1'
        dotnet run --project engine/tests -c Release
        if($LASTEXITCODE){throw 'engine tests'}
    }
    Invoke-Check pcm-offline 'P1 and P2 interprocess PCM, lifetime, held control and GC' {
        dotnet run --project engine/tests -c Release --no-build -- --pcm-offline
        if($LASTEXITCODE){throw 'PCM interop'}
    }
    Invoke-Check usb-offline 'compare identities and cycle isolated sockets' {
        dotnet run --project engine/tests -c Release --no-build -- --usb-offline
        if($LASTEXITCODE){throw 'USB/IP lifecycle'}
    }
    Invoke-Check performance 'repeat synthetic mix and transport' {
        1..2|ForEach-Object {dotnet run --project engine/tests -c Release --no-build -- --perf;if($LASTEXITCODE){throw 'performance'}}
    }
    Invoke-Check rust 'locked tests and lint' {
        cargo test --release --locked
        if($LASTEXITCODE){throw 'cargo test'}
        cargo clippy --release --locked --all-targets --no-deps
        if($LASTEXITCODE){throw 'clippy'}
    }
    Invoke-Check window 'normal launch centered from first visible sample' {
        $samples=& "$PSScriptRoot/Measure-Preview.ps1" -Package $extracted -Runs 5
        $samples|Export-Csv "$report/preview.csv"
        if($samples.Count -ne 10 -or ($samples|Where-Object {$_.initial -ne $_.settled -or $_.initial -notlike '*offset=0,0'})){throw 'position mismatch, see preview.csv'}
        '5 preview launches'
    }
    Invoke-Check subscriptions 'hide and reopen' {& "$PSScriptRoot/Test-Controls.ps1" -Package $extracted -Display}
    Invoke-Check voice 'mic modes and AI independence' {
        & "$PSScriptRoot/Test-VoiceFaults.ps1" -Report $report
        New-Item -ItemType Directory "$report/voice"|Out-Null
        & "$PSScriptRoot/Test-Controls.ps1" -Package $extracted -Patches -Voice -Screenshots "$report/voice"
    }
    Invoke-Check controls 'synthetic UI with parameter patches' {
        New-Item -ItemType Directory "$report/screens"|Out-Null
        & "$PSScriptRoot/Test-Controls.ps1" -Package $extracted -Patches -Screenshots "$report/screens"
    }
    Write-Host "Offline checks complete $report"
}finally{Pop-Location}
