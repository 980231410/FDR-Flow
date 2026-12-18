#requires -Version 7.0
# Run separately only after acceptance on a disposable Windows system.
[CmdletBinding(SupportsShouldProcess)]
param([Parameter(Mandatory)][string]$Report,[Parameter(Mandatory)][string]$Root,[switch]$HardwareAccepted)
$ErrorActionPreference='Stop'
. "$PSScriptRoot/Package.ps1"
$v=Get-FlowVersion
$Root=(Resolve-Path -LiteralPath $Root).Path
$Report=(Resolve-Path -LiteralPath $Report).Path
$folder=Split-Path $Report -Parent
$dest=Join-Path $Root '打包产物'
if(!$HardwareAccepted){throw 'Complete physical device and upgrade tests before promotion'}
$results=Get-Content -LiteralPath "$Report/results.json" -Raw|ConvertFrom-Json
foreach($test in 'distribution','faults','host','engine','performance','rust','window','voice','subscriptions','controls'){
    if(!($results|Where-Object {$_.group -eq $test -and $_.status -eq 'PASS' -and $_.version -eq $v})){throw "No pass for $test"}
}
foreach($path in $dest){
    if(!(Test-Path -LiteralPath $path -PathType Container) -or (Get-Item -LiteralPath $path).LinkType){throw "Check release folder $path"}
}

$name="FDR Flow-Setup-$v-x64.exe"
$source=Join-Path $folder $name
Assert-FlowVersion $source $v
$hash=(Get-FileHash -LiteralPath $source).Hash
if(!(Import-Csv "$Report/artifacts.csv"|Where-Object {(Split-Path $_.Path -Leaf) -eq $name -and $_.Hash -eq $hash})){throw "Unverified installer"}
if($PSCmdlet.ShouldProcess($dest,"Publish $name")){[IO.File]::Copy($source,"$dest/$name",$false)}
