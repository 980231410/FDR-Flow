#requires -Version 7.0
. "$PSScriptRoot/Version.ps1"
function Test-FlowPayload([string]$Package,[string]$Version){
    foreach($file in 'FDR Flow.exe','UI/FlowUI.exe','Devices/FDDeviceHost.exe','Runtime/FD-SetupUpdate.exe'){
        Assert-FlowVersion "$Package/$file" $Version
    }
    Invoke-FlowTask verify --out (Split-Path -Parent $Package) --app-name (Split-Path -Leaf $Package) | Out-Host
}
function Test-FlowDistribution([string]$Package,[string]$Folder,[string]$Out,[string]$Version){
    Assert-FlowVersion "$Folder/FDR Flow-Setup-$Version-x64.exe" $Version
    Test-FlowPayload $Package $Version
    New-Item -ItemType Directory -Path $Out -ErrorAction Stop|Out-Null
    $list=Get-Content -LiteralPath "$Folder/manifest.json" -Raw|ConvertFrom-Json -AsHashtable
    $rows=foreach($pair in $list.GetEnumerator()){[PSCustomObject]@{path=$pair.Key;bytes=$pair.Value.bytes;sha256=$pair.Value.sha256}}
    $rows | Export-Csv -LiteralPath "$Out/manifest.csv" -Encoding utf8
    return $Package
}
