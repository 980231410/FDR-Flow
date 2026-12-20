#requires -Version 7.0
# Exercise the maintenance script only against copies of the versioned files.
[CmdletBinding()]
param([Parameter(Mandatory)][string]$OutputDir)
$ErrorActionPreference='Stop'
. "$PSScriptRoot/Version.ps1"
$original=Get-FlowVersion
$next=if($original -eq '9.42.12'){'10.12.40'}else{'9.42.12'}
$dir=(New-Item -Path $OutputDir -ItemType Directory -ErrorAction Stop).FullName
$files=@(
    'scripts/Set-Version.ps1','scripts/Version.ps1','Cargo.lock','Cargo.toml',
    'docs/使用说明.md','licenses/Rust-notices.txt','native/device-host/Cargo.toml',
    'native/device-host/Cargo.lock','rust-engine/Cargo.toml','rust-engine/Cargo.lock'
)
$hash=@{}
foreach($name in $files){
    $source=Join-Path $FlowRoot $name
    $copy=Join-Path $dir $name
    [IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($copy))|Out-Null
    [IO.File]::Copy($source,$copy,$false)
    $hash[$name]=(Get-FileHash -LiteralPath $copy).Hash
}
& "$dir/scripts/Set-Version.ps1" -Version $next
$guide=[IO.File]::ReadAllText("$dir/docs/使用说明.md")
if(!$guide.StartsWith("# FDR Flow $next") -or !$guide.Contains("FDR Flow-Setup-$next-x64.exe") -or
   ![IO.File]::ReadAllText("$dir/licenses/Rust-notices.txt").StartsWith("FDR Flow $next ")){throw 'Versioned documentation is inconsistent'}
foreach($bad in '65535.1.0','1.0','1.2.03'){
    $rejected=$false
    try{& "$dir/scripts/Set-Version.ps1" -Version $bad}catch{$rejected=$_.Exception.Message -eq 'Unsupported version'}
    if(!$rejected){throw "Invalid version accepted: $bad"}
}
& "$dir/scripts/Set-Version.ps1" -Version $original
foreach($name in $files){
    if((Get-FileHash -LiteralPath "$dir/$name").Hash -ne $hash[$name]){throw "Version round trip changed $name"}
}
"Version round trip: $original -> $next -> $original. Invalid versions rejected."
