[CmdletBinding()]
param()
$ErrorActionPreference='Stop'
$file=Join-Path $PSScriptRoot '..\FDR Flow.exe'
if (!(Test-Path -LiteralPath $file) -and (Split-Path -Leaf $PSScriptRoot) -eq 'devices') {$file=Join-Path $PSScriptRoot '..\..\dist\FDR Flow\FDR Flow.exe'}
$p=Start-Process -FilePath $file -ArgumentList '--stop-device-host' -PassThru -Wait -WindowStyle Hidden
switch ($p.ExitCode) {
    0 { Write-Output 'Device host is stopping. Reopen FDR Flow to reconnect.' }
    2 { Write-Output 'No idle host found for this session.' }
    3 { throw 'Exit FDR Flow from its tray menu first.' }
    default { throw 'Device host did not confirm shutdown.' }
}
