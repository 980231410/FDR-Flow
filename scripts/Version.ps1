$FlowRoot=Split-Path -Parent $PSScriptRoot
function Get-FlowVersion {
    $v=[regex]::Match([IO.File]::ReadAllText("$FlowRoot\Cargo.toml"),'(?m)^version = "([^"]+)"').Groups[1].Value
    if($v -notmatch '^(0|[1-9]\d{0,4})\.(0|[1-9]\d{0,4})\.(0|[1-9]\d{0,4})$' -or @($v.Split('.')|Where-Object {[int]$_ -gt 65534}).Count){throw "Unsupported version $v"}
    if(![regex]::IsMatch([IO.File]::ReadAllText("$FlowRoot\Cargo.lock"),'(?m)^name = "fdr-flow-ui"\r?\nversion = "'+[regex]::Escape($v)+'"')){throw 'Cargo.lock version mismatch'}
    foreach($name in 'Cargo.lock','Cargo.toml'){
        if(![regex]::IsMatch([IO.File]::ReadAllText("$FlowRoot\native\device-host\$name"),'(?m)^name = "flow-device-host"\r?\nversion = "'+[regex]::Escape($v)+'"')){throw "Device host $name version mismatch"}
    }
    return $v
}
function Assert-FlowVersion([string]$Path,[string]$Version){
    $info=(Get-Item -LiteralPath $Path -ErrorAction Stop).VersionInfo
    $numeric="$($info.FileMajorPart).$($info.FileMinorPart).$($info.FileBuildPart).$($info.FilePrivatePart)"
    if($numeric -ne "$Version.0" -or ([string]$info.ProductVersion).Trim() -ne $Version){throw "$Path expected $Version, found $numeric / $($info.ProductVersion)"}
}
function New-FlowAttributes([string]$Folder,[string]$Version,[string]$Title){
    $path=Join-Path $Folder "$Title.version.cs"
    @"
using System.Reflection;
[assembly:AssemblyVersion("$Version.0")]
[assembly:AssemblyFileVersion("$Version.0")]
[assembly:AssemblyInformationalVersion("$Version")]
[assembly:AssemblyTitle("$Title")]
[assembly:AssemblyProduct("FDR Flow")]
"@ | Set-Content -LiteralPath $path -Encoding utf8BOM
    return $path
}
