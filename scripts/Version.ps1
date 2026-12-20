#requires -Version 7.0
$FlowRoot=Split-Path -Parent $PSScriptRoot
function Get-FlowVersion {
    $version=[regex]::Match([IO.File]::ReadAllText("$FlowRoot/Cargo.toml"),'(?m)^version = "([^"]+)"').Groups[1].Value
    if($version -notmatch '^(0|[1-9]\d{0,4})\.(0|[1-9]\d{0,4})\.(0|[1-9]\d{0,4})$' -or @($version.Split('.')|Where-Object {[int]$_ -gt 65534}).Count){throw "Unsupported version $version"}
    foreach($path in 'native/device-host/Cargo.toml','rust-engine/Cargo.toml'){
        if (![regex]::IsMatch([IO.File]::ReadAllText("$FlowRoot/$path"),'(?m)^version = "'+[regex]::Escape($version)+'"')){throw "Version mismatch $path"}
    }
    $locks=@{'Cargo.lock'=@('fdr-flow-ui','flow-contracts');'native/device-host/Cargo.lock'=@('flow-device-host');'rust-engine/Cargo.lock'=@('flow-app','flow-control','flow-contracts','flow-device-host','flow-mix','flow-probe','flow-setup','flow-voice','flow-win','xtask')}
    foreach($path in $locks.Keys){
        $data=[IO.File]::ReadAllText("$FlowRoot/$path")
        foreach($name in $locks[$path]){
            if(![regex]::IsMatch($data,'(?m)^name = "'+[regex]::Escape($name)+'"\r?\nversion = "'+[regex]::Escape($version)+'"')){throw "$name version mismatch in $path"}
        }
    }
    return $version
}
function Assert-FlowVersion([string]$Path,[string]$Version){
    $info=(Get-Item -LiteralPath $Path -ErrorAction Stop).VersionInfo
    $numeric="$($info.FileMajorPart).$($info.FileMinorPart).$($info.FileBuildPart).$($info.FilePrivatePart)"
    if($numeric -ne "$Version.0" -or ([string]$info.ProductVersion).Trim() -ne $Version){throw "$Path expected $Version, found $numeric / $($info.ProductVersion)"}
}
function Enable-FlowLocalTools {
    $tools=Join-Path $env:LOCALAPPDATA 'FDRFlow-Build'
    $env:RUSTUP_HOME="$tools\rustup"
    $env:PATH="$tools\cargo\bin;$env:PATH"
    if(!$env:CARGO_HOME){
        $env:CARGO_HOME=if(Test-Path "$FlowRoot/.work/engine-cargo/registry"){"$FlowRoot/.work/engine-cargo"}else{"$tools/cargo"}
    }
    if(!$env:CARGO_TARGET_DIR){$env:CARGO_TARGET_DIR="$tools/target-rust"}
    $pf=[Environment]::GetFolderPath('ProgramFilesX86')
    $vc=Get-ChildItem -Directory "$pf\Microsoft Visual Studio\*\BuildTools\VC\Tools\MSVC\*" |
        Sort-Object Name -Descending | Select-Object -First 1 -ExpandProperty FullName
    if ($vc -and (Test-Path -LiteralPath "$tools\sdk\c\um\x64")) {
        $env:LIB="$vc\lib\x64;$tools\sdk\c\um\x64;$tools\sdk\c\ucrt\x64;$env:LIB"
        $env:PATH="$vc\bin\Hostx86\x64;$env:PATH"
    }
}
function Invoke-FlowTask {
    $manifest=Join-Path $FlowRoot 'rust-engine/Cargo.toml'
    $options=@('run','--locked','--manifest-path',$manifest,'-p','xtask')
    if($args -contains '--offline'){$options+='--offline'}
    & cargo @options -- @args
    if($LASTEXITCODE){throw "xtask failed ($LASTEXITCODE)"}
}
