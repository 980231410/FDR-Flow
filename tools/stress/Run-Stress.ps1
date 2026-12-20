#requires -Version 7.0
[CmdletBinding()]
param(
    [string]$Package,
    [ValidateSet('Direct','Mixer')][string]$Scenario='Mixer',
    [ValidateRange(10,1800)][int]$Seconds=1800,
    [ValidateRange(95,100)][int]$TargetCpu=95,
    [switch]$NoLoad,
    [switch]$IsolateMonitor,
    [ValidateSet(250)][int]$SampleMs=250,
    [string]$OutputDir,
    [string]$MonitorId,
    [string]$MicId,
    [switch]$Live,
    [string]$ProbePath,
    [string]$LogDirectory
)
$ErrorActionPreference='Stop'
if($IsolateMonitor -and $Scenario -ne 'Mixer'){throw 'Isolated monitoring requires Mixer'}
$effectiveTarget=if($NoLoad){0}else{$TargetCpu}
if($LogDirectory){$env:FLOW_TEST_LOGS=(Resolve-Path -LiteralPath $LogDirectory).Path}
if($ProbePath){
    $exe=(Resolve-Path -LiteralPath $ProbePath).Path
}else{
    $manifest=(Resolve-Path -LiteralPath "$PSScriptRoot/../../rust-engine/Cargo.toml").Path
    & cargo build --release --locked --manifest-path $manifest -p flow-probe
    if($LASTEXITCODE){throw 'Rust probe build failed'}
    $target=(& cargo metadata --locked --manifest-path $manifest --no-deps --format-version 1|ConvertFrom-Json).target_directory
    $exe=(Resolve-Path -LiteralPath "$target/release/flow-probe.exe").Path
}
& $exe selftest
if($LASTEXITCODE){throw 'marker test failed'}
& python "$PSScriptRoot\report.py" --selftest
if($LASTEXITCODE){throw 'analysis test failed'}
if(!$Live){Write-Output 'Offline checks only';return}
if(!$Package -or !$OutputDir -or !$MonitorId){throw 'Specify package, a new result directory and physical monitor ID'}
$root=(Resolve-Path -LiteralPath $Package).Path
$programs=@{core='FDR Flow.exe';host='Devices\FDDeviceHost.exe'}
$ids=@{}
$hashes=@{}
foreach($name in $programs.Keys){
    $path=Join-Path $root $programs[$name]
    $procs=@(Get-Process -Name ([IO.Path]::GetFileNameWithoutExtension($path))|Where-Object {$_.Path -eq $path})
    if($procs.Count -ne 1){throw "Wrong running package or host: $path"}
    $ids[$name]=$procs[0].Id
    $binary=if($name -eq 'core' -and (Test-Path -LiteralPath "$root/Runtime/FDR Flow.dll")){"$root/Runtime/FDR Flow.dll"}elseif($name -eq 'host' -and (Test-Path -LiteralPath "$root/Runtime/FDDeviceHost.dll")){"$root/Runtime/FDDeviceHost.dll"}else{$path}
    $hashes[$name]=(Get-FileHash -LiteralPath $binary).Hash
}
$devices=foreach($flow in 'Render','Capture'){
    $prefix=if($flow -eq 'Render'){'{0.0.0.00000000}.'}else{'{0.0.1.00000000}.'}
    foreach($d in Get-ChildItem -LiteralPath "HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\$flow"){
        if($d.GetValue('DeviceState') -ne 1){continue}
        $prop=Get-Item -LiteralPath "$($d.PSPath)\Properties"
        [pscustomobject]@{id=$prefix+$d.PSChildName;product=$prop.GetValue('{b3f8fa53-0004-438e-9003-51a46e139bfc},6');flow=$flow}
    }
}
$phone=@($devices|Where-Object {$_.id -eq $MonitorId -and $_.flow -eq 'Render' -and $_.product -notlike 'FD Mixer *'})
if($phone.Count -ne 1){throw 'Physical monitor unavailable'}
$ports=@{'3'=$phone[0].id}
if($Scenario -eq 'Mixer'){
    foreach($i in 0,1,2,4){
        $model=@('02','01','03','','09')[$i]
        $direction=if($i -eq 4){'Capture'}else{'Render'}
        $port=@($devices | Where-Object {$_.product -like "FD Mixer $model *" -and $_.flow -eq $direction})
        if($port.Count -ne 1){throw "Missing or duplicate FD endpoint $model"}
        $ports[[string]$i]=$port[0].id
    }
}
if($MicId){
    if($Scenario -ne 'Mixer'){throw 'Mic timing requires Mixer'}
    foreach($i in 5,6,7){
        $slot=($i+5).ToString("00")
        $hits=@($devices|Where-Object {$_.flow -eq 'Capture' -and (($_.product -like "FD Mixer $slot *" -and $i -lt 7) -or ($i -eq 7 -and $_.id -eq $MicId -and $_.product -notlike 'FD Mixer *'))})
        if($hits.Count -ne 1){throw "Missing input $i"}
        $ports[[string]$i]=$hits[0].id
    }
}
$out=New-Item -Path $OutputDir -ItemType Directory -ErrorAction Stop
@{exe=$exe;ports=$ports;pids=$ids;hashes=$hashes;scenario=$Scenario;seconds=$Seconds;target=$effectiveTarget;sampleMs=$SampleMs;isolateMonitor=[bool]$IsolateMonitor} |
    ConvertTo-Json -Depth 5 | Set-Content -LiteralPath "$($out.FullName)\input.json" -Encoding utf8
& python "$PSScriptRoot\run.py" $out.FullName
if($LASTEXITCODE){throw "Run incomplete. See $($out.FullName)"}
