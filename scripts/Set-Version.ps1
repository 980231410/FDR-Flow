param([Parameter(Mandatory)][string]$Version)
$ErrorActionPreference='Stop'
. "$PSScriptRoot/Version.ps1"
$old=Get-FlowVersion
if($Version -notmatch '^(0|[1-9]\d{0,4})\.(0|[1-9]\d{0,4})\.(0|[1-9]\d{0,4})$' -or @($Version.Split('.')|Where-Object {[int]$_ -gt 65534}).Count){throw 'Unsupported version'}
$original=@{}
try {
    foreach($name in 'Cargo.lock','docs/使用说明.md','licenses/Rust-notices.txt','Cargo.toml','native/device-host/Cargo.toml','native/device-host/Cargo.lock','rust-engine/Cargo.toml','rust-engine/Cargo.lock'){
        $path=Join-Path $FlowRoot $name
        $original[$path]=[IO.File]::ReadAllBytes($path)
        $s=[IO.File]::ReadAllText($path)
        if($name.EndsWith('Cargo.lock')){
            $s=[regex]::Replace($s,'(?m)^(name = "(?:fdr-flow-ui|flow-app|flow-control|flow-contracts|flow-device-host|flow-mix|flow-probe|flow-setup|flow-voice|flow-win|xtask)"\r?\nversion = ")'+[regex]::Escape($old)+'"',('${1}'+$Version+'"'))
        }elseif($name.EndsWith('Cargo.toml')){
            $s=[regex]::Replace($s,'(?m)^version = "'+[regex]::Escape($old)+'"',('version = "'+$Version+'"'))
        }else{$s=$s.Replace("FDR Flow $old","FDR Flow $Version").Replace("FDR Flow-Setup-$old-x64","FDR Flow-Setup-$Version-x64")}
        [IO.File]::WriteAllText($path,$s)
    }
    if((Get-FlowVersion) -ne $Version){throw "Version sync failed"}
}catch{foreach($path in $original.Keys){[IO.File]::WriteAllBytes($path,$original[$path])};throw}
