#requires -Version 7.0
param([Parameter(Mandatory)][string]$Package,[string]$Report)
$ErrorActionPreference='Stop'
$manifest=(Resolve-Path "$PSScriptRoot/../rust-engine/Cargo.toml").Path
$old=$env:FLOW_TEST_PACKAGE
try{
    $env:FLOW_TEST_PACKAGE=(Resolve-Path -LiteralPath $Package).Path
    $options=@('test','--manifest-path',$manifest,'-p','flow-voice','--locked','--release','--','--include-ignored','--nocapture')
    if($Report){
        New-Item -ItemType Directory -Path $Report -Force|Out-Null
        & cargo @options 2>&1|Tee-Object -FilePath "$Report/voice-native.log"
    }else{& cargo @options}
    if($LASTEXITCODE){throw "Voice model verification failed"}
}finally{$env:FLOW_TEST_PACKAGE=$old}
