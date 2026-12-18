param([Parameter(Mandatory)][string]$Report)
$ErrorActionPreference='Stop'
$src="$PSScriptRoot/../engine/tests/bin/Release/net10.0-windows/win-x64"
$test=New-Item -ItemType Directory "$Report/isolated-voice"
foreach($file in Get-ChildItem -LiteralPath $src -File){Copy-Item -LiteralPath $file.FullName -Destination $test.FullName}
foreach($name in 'Models','Effects','runtimes'){if(Test-Path "$src/$name"){Copy-Item -LiteralPath "$src/$name" -Destination $test.FullName -Recurse}}
foreach($pair in @('quality/Models/denoiser_model.onnx','performance/Effects/rnnoise.dll')){
    $mode,$file=$pair.Split('/',2)
    $path=Join-Path $test.FullName $file
    Move-Item -LiteralPath $path -Destination "$Report/held-resource"
    try{
        & "$test/FDMixer.Tests.exe" --fault-mode $mode
        if($LASTEXITCODE){throw "failed fault injection $mode"}
        if($mode -eq 'performance'){
            [IO.File]::WriteAllBytes($path,[byte[]]@(0x4D,0x5A,0,0))
            & "$test/FDMixer.Tests.exe" --fault-mode $mode
            if($LASTEXITCODE){throw "invalid library did not mute"}
        }
    }finally{Move-Item -LiteralPath "$Report/held-resource" -Destination $path -Force}
}
