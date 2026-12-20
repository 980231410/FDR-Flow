#requires -Version 7.0
# Static, synthetic and isolated Slint checks only. Live endpoint tests remain separate.
[CmdletBinding()]
param([Parameter(Mandatory)][string]$Folder,[switch]$LocalTools,[switch]$Baseline,[switch]$Build,[switch]$Offline,[switch]$Headless)
$ErrorActionPreference='Stop'
. "$PSScriptRoot/Package.ps1"
if($LocalTools){Enable-FlowLocalTools}
$oldOffline=$env:CARGO_NET_OFFLINE
if($Offline){$env:CARGO_NET_OFFLINE="true"}
$version=Get-FlowVersion
$Folder=$ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Folder)
$package=Join-Path $Folder 'FDR Flow'
$report=Join-Path $Folder ('checks-'+[guid]::NewGuid().ToString('N'))
$groups=[Collections.Generic.List[object]]::new()
function Record-Check([string]$Group,[string]$Status,[string]$Detail,[long]$Elapsed){
    $groups.Add([PSCustomObject]@{version=$version;group=$Group;status=$Status;detail=$Detail;elapsedMs=$Elapsed})
    [IO.File]::WriteAllText("$report/results.json", (ConvertTo-Json -InputObject $groups.ToArray() -Depth 5))
}
function Invoke-Check([string]$Group,[scriptblock]$Task){
    $timer=[Diagnostics.Stopwatch]::StartNew()
    try{
        & $Task *> "$report/$Group.log"
        Record-Check $Group PASS "See $Group.log" $timer.ElapsedMilliseconds
        Write-Output "PASS $Group"
    }catch{
        Record-Check $Group FAIL "$($_.Exception.Message)" $timer.ElapsedMilliseconds
        throw
    }
}
function Invoke-CargoCheck {
    & cargo @args
    if($LASTEXITCODE){throw "Cargo failed ($LASTEXITCODE): $args"}
}
Push-Location -LiteralPath $FlowRoot
try{
    if($Build){& "$PSScriptRoot/Build.ps1" -OutputDir $package -Setup -Baseline:$Baseline -Offline:$Offline}
    New-Item -ItemType Directory -Path $report|Out-Null
    foreach($group in 'physical-13-ports','install-upgrade-uninstall','mixed-DPI','long-soak'){
        Record-Check $group NOT_RUN 'Separate live validation required' 0
    }
    Invoke-Check distribution {
        $null=Test-FlowDistribution $package $Folder "$report/payload" $version
        & "$PSScriptRoot/Test-Catalog.ps1"
        $artifact=Get-FileHash "$Folder/FDR Flow-Setup-$version-x64.exe"
        if((Get-Content -LiteralPath "$Folder/SHA256SUMS.txt" -Raw).Trim() -ne ($artifact.Hash+'  '+[IO.Path]::GetFileName($artifact.Path))){throw 'Installer digest mismatch'}
        $artifact|Export-Csv "$report/artifacts.csv"
    }
    Invoke-Check faults {
        $caught=$false
        try{Assert-FlowVersion "$package/UI/FlowUI.exe" '0.0.0.0'}catch{$caught=$_.Exception.Message.Contains('expected 0.0.0.0')}
        if(!$caught){throw 'Incorrect UI version accepted'}
        & "$PSScriptRoot/Test-Version.ps1" -OutputDir "$report/version-fixture"
        Invoke-CargoCheck test --release --locked --manifest-path rust-engine/Cargo.toml -p flow-control --test store
    }
    Invoke-Check host {Invoke-CargoCheck test --release --locked --manifest-path native/device-host/Cargo.toml}
    Invoke-Check engine {Invoke-CargoCheck test --release --locked --manifest-path rust-engine/Cargo.toml --workspace}
    Invoke-Check performance {
        Invoke-CargoCheck test --release --locked --manifest-path rust-engine/Cargo.toml -p flow-mix --test allocation
        Invoke-CargoCheck test --release --locked --manifest-path native/flow-rt/Cargo.toml
        Invoke-CargoCheck run --release --locked --manifest-path rust-engine/Cargo.toml -p flow-probe '--' selftest
    }
    Invoke-Check rust {
        Invoke-CargoCheck test --release --locked
        Invoke-CargoCheck clippy --locked --all-targets --workspace --no-deps --manifest-path rust-engine/Cargo.toml '--' -D warnings
    }
    Invoke-Check voice {& "$PSScriptRoot/Test-VoiceFaults.ps1" -Package $package -Report $report}
    if(!$Headless){
        Invoke-Check window {
            $samples=@(& "$PSScriptRoot/Measure-Preview.ps1" -Package $package -Runs 5)
            if($samples.Count -ne 5){throw 'Incomplete preview launch data'}
            $samples|ConvertTo-Json -Depth 4|Set-Content -LiteralPath "$report/preview.json"
        }
        Invoke-Check subscriptions {& "$PSScriptRoot/Test-Controls.ps1" -Package $package -Display}
        Invoke-Check controls {
            & "$PSScriptRoot/Test-Controls.ps1" -Package $package -Patches -Voice -Screenshots "$report/voice"
            & "$PSScriptRoot/Test-Controls.ps1" -Package $package -Patches -Screenshots "$report/screens"
        }
    }else{
        foreach($key in 'window','subscriptions','controls'){Record-Check $key NOT_RUN 'Headless run' 0}
    }
    Write-Output "Report $report"
}finally{
    Pop-Location
    $env:CARGO_NET_OFFLINE=$oldOffline
}
