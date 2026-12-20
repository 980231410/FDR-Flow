#requires -Version 7.0
param([string]$BuildDir='dist\FDR Flow',[string]$Destination,[switch]$Baseline,[switch]$Offline)
$ErrorActionPreference='Stop'
. "$PSScriptRoot/Version.ps1"
$build=(Resolve-Path -LiteralPath $BuildDir).Path
$parent=Split-Path -Parent $build
if($Destination -and $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Destination) -ne $parent){throw 'Use the package parent as the installer destination'}
$options=@('setup','--out',$parent,'--app-name',(Split-Path -Leaf $build))
if($Offline){$options+='--offline'}
if($Baseline){$options+='--baseline'}
Invoke-FlowTask @options
$version=Get-FlowVersion
Assert-FlowVersion "$parent/FDR Flow-Setup-$version-x64.exe" $version
Get-FileHash "$parent/FDR Flow-Setup-$version-x64.exe"
