#requires -Version 7.0
param([Parameter(Mandatory)][string]$Package,[Parameter(Mandatory)][string]$Screenshots)
$ErrorActionPreference='Stop'
. "$PSScriptRoot/Version.ps1"

$screenDir=$ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Screenshots)
foreach($mode in 'controls','voice'){
    Invoke-FlowTask ui --package (Resolve-Path -LiteralPath $Package).Path --mode $mode --screens $screenDir
}
