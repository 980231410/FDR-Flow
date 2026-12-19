. "$PSScriptRoot/Version.ps1"
function Get-FlowInventory([string]$Package){
    $pkg=(Resolve-Path -LiteralPath $Package).Path
    $refs=@{}
    foreach($program in 'FDR Flow'){
        $deps=Get-Content -LiteralPath "$pkg/Runtime/$program.deps.json" -Raw |ConvertFrom-Json -AsHashtable
        foreach($lib in $deps.targets[$deps.runtimeTarget.name].GetEnumerator()){
            foreach($kind in 'runtime','native'){
                foreach($rel in $lib.Value[$kind].Keys){
                    $name=[IO.Path]::GetFileName($rel)
                    if(!$refs[$name]){$refs[$name]=@{source=$lib.Key;consumer=@()}}
                    $refs[$name].consumer+=$program
                }
            }
        }
    }
    foreach($file in Get-ChildItem -LiteralPath $pkg -File -Recurse -Force){
        $rel=[IO.Path]::GetRelativePath($pkg,$file.FullName)
        $source='FDR Flow'
        $consumer=switch -Wildcard ($rel){
            'Runtime\*' {
                $dep=$refs[$file.Name]
                if($dep){$source=$dep.source;$dep.consumer -join '+'}
                elseif($file.Name -eq 'flow_rt.dll'){$source='native/flow-rt/Cargo.lock';'FDR Flow / WASAPI'}

                else{'CLR / host bootstrap / dynamic'}
            }
            'UI\*' {$source='Cargo.lock + local Slint';'Desktop'}
            'Models\*' {$source='DeepFilterNet3';'ONNX Runtime'}
            'Effects\*' {$source=if($file.Name -eq 'rnnoise.dll'){'Xiph RNNoise Little'}else{'WebRTC APM'};'FDR Flow / native'}
            'Drivers\*' {$source='usbip-win2';'setup'}
            'Rules\*' {'FDR Flow / FlowUI'}
            'Devices\*' {$source='native/device-host/Cargo.lock';'EndpointHub'}
            default {'user / documentation'}
        }
        [pscustomobject]@{path=$rel;bytes=$file.Length;sha256=(Get-FileHash -LiteralPath $file.FullName).Hash;source=$source;consumer=$consumer}
    }
}
function Test-FlowPayload([string]$Package,[string]$Version){
    foreach($file in 'FDR Flow.exe','Devices\FDDeviceHost.exe','UI\FlowUI.exe','Runtime\FDR Flow.dll'){
        Assert-FlowVersion "$Package\$file" $Version
    }
    if(Get-ChildItem -LiteralPath "$Package/Runtime" -Filter 'FDDeviceHost*'){throw 'Managed device host leaked into payload'}
    # Loading via the x64 build host also checks PE architecture and load-time imports.
    $native=[Runtime.InteropServices.NativeLibrary]::Load((Resolve-Path "$Package/Runtime/flow_rt.dll").Path)
    try{
        foreach($op in 'create','run','stats','layout','open','clear','close','attach','refs','bind','stop','destroy','monitor_abi','monitor_open','monitor_control','monitor_write','monitor_stats','monitor_event','monitor_close'){
            [void][Runtime.InteropServices.NativeLibrary]::GetExport($native,"flow_$op")
        }
        if(!('FlowVersionDelegate' -as [type])){Add-Type 'public delegate uint FlowVersionDelegate();'}
        $addr=[Runtime.InteropServices.NativeLibrary]::GetExport($native,'flow_monitor_abi')
        if([Runtime.InteropServices.Marshal]::GetDelegateForFunctionPointer($addr,[FlowVersionDelegate]).Invoke() -ne 65537){throw 'Monitor ABI mismatch'}
        $addr=[Runtime.InteropServices.NativeLibrary]::GetExport($native,'flow_version')
        if([Runtime.InteropServices.Marshal]::GetDelegateForFunctionPointer($addr,[FlowVersionDelegate]).Invoke() -ne 65538){throw 'USB/IP ABI mismatch'}
    }finally{[Runtime.InteropServices.NativeLibrary]::Free($native)}
    foreach($doc in 'README.md','licenses\Rust-notices.txt'){
        if(!([IO.File]::ReadLines("$Package\$doc")|Select-Object -First 1).Contains("FDR Flow $Version")){throw "Wrong $doc version"}
    }
    $driver="$Package/Drivers/USBip-0.9.8.1-x64.exe"
    if((Get-FileHash -LiteralPath $driver -ErrorAction Stop).Hash -ne '38CAD6D4432B52D5BB9409D9AD03B72FDFFC4ADA4CD3A48FBECA1A2752A8518A' -or (Get-AuthenticodeSignature $driver).Status -ne 'Valid'){throw 'Invalid driver'}
    $pins=@{
        'Effects/rnnoise.dll'='A5A3A1F2A37BA4AE7D0527EB01B91F6887AFB46A2CED277DB3A1E51E5AF2FA39'
    }
    foreach($item in $pins.Keys){
        if((Get-FileHash -LiteralPath "$Package/$item" -ErrorAction Stop).Hash -ne $pins[$item]){throw "Invalid voice asset $item"}
    }
    foreach($license in 'RNNoise.txt','Voice-sources.md'){
        if(!(Test-Path -LiteralPath "$Package/licenses/$license")){throw "Missing license $license"}
    }
    foreach($file in 'denoiser_model.onnx','initial_states.npz','meta.json'){
        if((Get-FileHash -LiteralPath "$Package/Models/$file" -ErrorAction Stop).Hash -ne (Get-FileHash "$FlowRoot/engine/src/Model/$file").Hash){throw "Invalid model $file"}
    }
    foreach($name in 'Runtime/coreclr.dll','Runtime/onnxruntime.dll','Effects/webrtc-apm.dll','Rules/apps.json','Rules/games.bin','Rules/classification.json'){
        if(!(Test-Path -LiteralPath "$Package/$name" -PathType Leaf)){throw "Missing $name"}
    }
    if(Get-ChildItem $Package -File -Recurse -Filter '*WebView*'){throw 'Unexpected browser dependency'}
}

function Test-FlowDistribution([string]$Package,[string]$Folder,[string]$Out,[string]$Version){
    Assert-FlowVersion "$Folder/FDR Flow-Setup-$Version-x64.exe" $Version
    Test-FlowPayload $Package $Version
    New-Item -ItemType Directory -Path $Out -ErrorAction Stop|Out-Null
    Get-FlowInventory $Package|Export-Csv -LiteralPath "$Out/manifest.csv" -Encoding utf8
    return $Package
}
