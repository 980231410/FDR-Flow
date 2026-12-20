#requires -Version 7.0
# Optional wrapper. The Rust xtask is the canonical build and packaging entry point.
[CmdletBinding()]
param([string]$OutputDir,[switch]$Test,[switch]$Setup,[switch]$LocalTools,[switch]$Offline,[switch]$Baseline)
$ErrorActionPreference='Stop'
. "$PSScriptRoot/Version.ps1"
if($LocalTools){Enable-FlowLocalTools}
$version=Get-FlowVersion
if(!$OutputDir){$OutputDir=Join-Path $FlowRoot ("dist/candidate-"+[guid]::NewGuid().ToString('N')+"/FDR Flow")}
$dest=$ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputDir)
$options=@('package','--out',(Split-Path -Parent $dest),'--app-name',(Split-Path -Leaf $dest))
if($Test){$options+='--test'}
if($Setup){$options+='--setup'}
if($Offline){$options+='--offline'}
if($Baseline){$options+='--baseline'}
Invoke-FlowTask @options
Assert-FlowVersion "$dest/FDR Flow.exe" $version
"FDR Flow $version  $dest"
