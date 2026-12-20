[CmdletBinding()]
param(
    [Parameter(Mandatory,Position=0)][ValidateSet('speaker','mix')][string]$Type,
    [Parameter(Mandatory,Position=1)][string]$Id,
    [Parameter(Mandatory,Position=2)][ValidateSet('on','off')][string]$State,
    [switch]$SystemEndpoint
)
$ErrorActionPreference='Stop'
$ids = if ($Type -eq 'mix') { 'personal','stream','aux1','aux2','aux3' } else { 'game','chat','media','browser','aux1','aux2','mic1','mic2' }
if ($ids -notcontains $Id) {throw "Invalid $Type. Available names are $($ids -join ', ')"}
$exe = Join-Path $PSScriptRoot '..\FDR Flow.exe'
if (!(Test-Path -LiteralPath $exe) -and (Split-Path -Leaf $PSScriptRoot) -eq 'devices') {$exe = Join-Path $PSScriptRoot '..\..\dist\FDR Flow\FDR Flow.exe'}
$action = if ($SystemEndpoint) { '--endpoint' } else { '--device' }
$proc = Start-Process -FilePath $exe -ArgumentList @($action,$Type.ToLowerInvariant(),$Id.ToLowerInvariant(),$State.ToLowerInvariant()) -WindowStyle Hidden -PassThru
if ($SystemEndpoint -and $State -eq 'on' -and !$proc.WaitForExit(2400)) {
    Write-Output "FDR Flow started to host $Type $Id. Check device status in FDR Flow."
    return
}
$proc.WaitForExit()
if ($proc.ExitCode -ne 0) {throw "FDR Flow failed. See $env:LOCALAPPDATA\FDRFlow\error.log"}
Write-Output "$Type $Id $State"
