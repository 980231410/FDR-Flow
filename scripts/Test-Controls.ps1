#requires -Version 7.0
param([Parameter(Mandatory)][string]$Package,[string]$Screenshots,[switch]$Patches,[switch]$Display,[switch]$Voice)
$ErrorActionPreference='Stop'
. "$PSScriptRoot/Version.ps1"
$mode=if($Display){'display'}elseif($Voice){'voice'}else{'controls'}
$options=@('ui','--mode',$mode,'--package',(Resolve-Path -LiteralPath $Package).Path)
if($Screenshots){$options+=@('--screens',$ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Screenshots))}
Invoke-FlowTask @options
