param([Parameter(Mandatory)][string]$Version)
$ErrorActionPreference='Stop'
. "$PSScriptRoot/Version.ps1"
$old=Get-FlowVersion
if($Version -notmatch '^(0|[1-9]\d{0,4})\.(0|[1-9]\d{0,4})\.(0|[1-9]\d{0,4})$' -or @($Version.Split('.')|Where-Object {[int]$_ -gt 65534}).Count){throw "Unsupported version"}
$original=@{}
try {
    foreach($name in 'Cargo.lock','docs/使用说明.md','licenses/Rust-notices.txt','Cargo.toml','native/device-host/Cargo.toml','native/device-host/Cargo.lock','DEVELOPMENT.md'){
        $path=Join-Path $FlowRoot $name
        $original[$path]=[IO.File]::ReadAllBytes($path)
        $s=[IO.File]::ReadAllText($path)
        $s=switch($name){
            'Cargo.lock' {[regex]::Replace($s,'(name = "fdr-flow-ui"\r?\nversion = ")'+[regex]::Escape($old)+'"',('${1}'+$Version+'"'))}
            'Cargo.toml' {[regex]::Replace($s,'(?m)^version = "'+[regex]::Escape($old)+'"',('version = "'+$Version+'"'))}
            'native/device-host/Cargo.toml' {$s.Replace('version = "'+$old+'"','version = "'+$Version+'"')}
            'native/device-host/Cargo.lock' {[regex]::Replace($s,'(name = "flow-device-host"\r?\nversion = ")'+[regex]::Escape($old)+'"',('${1}'+$Version+'"'))}
            default {$s.Replace("FDR Flow $old","FDR Flow $Version").Replace("FDR Flow-Setup-$old-x64","FDR Flow-Setup-$Version-x64")}
        }
        [IO.File]::WriteAllText($path,$s)
    }
    if((Get-FlowVersion) -ne $Version){throw "Version sync failed"}
} catch {foreach($path in $original.Keys){[IO.File]::WriteAllBytes($path,$original[$path])};throw}
