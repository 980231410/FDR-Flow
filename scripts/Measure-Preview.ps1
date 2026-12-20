#requires -Version 7.0
param([Parameter(Mandatory)][string]$Package,[ValidateRange(1,20)][int]$Runs=5,[int]$HoldSeconds=1)
$ErrorActionPreference='Stop'
. "$PSScriptRoot/Version.ps1"
$folder=(Resolve-Path -LiteralPath $Package).Path
Invoke-FlowTask ui --package $folder --mode measure --runs $Runs --hold-ms ([math]::Max(250,$HoldSeconds*1000)) |
    Where-Object {$_ -like '{*'} |ForEach-Object {$_|ConvertFrom-Json}
