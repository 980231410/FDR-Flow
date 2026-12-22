#requires -Version 7.0
# Run only in an isolated test session, with the desktop mixer closed. Canonical
# output files and captured PCM are kept in a new per-run folder outside the repo.
param(
    [string]$InstallRoot = "$env:LOCALAPPDATA\Programs\FDR Flow",
    [string]$BuildRoot = "$env:LOCALAPPDATA\FDRFlow-Build\managed-prototype",
    [switch]$UseYaoplayer,
    [switch]$CaptureTestOutputs
)
$ErrorActionPreference='Stop'
if (!$CaptureTestOutputs) {throw 'Use -CaptureTestOutputs to record ONLY the isolated Chat and Media endpoint test.'}
if (Get-Process -Name 'FDR Flow' -ErrorAction SilentlyContinue) {throw '请先从托盘退出 FDR Flow。'}
if (!(Test-Path -LiteralPath "$InstallRoot\Devices\FDDeviceHost.exe")) {throw '找不到 FDR Flow 设备宿主。'}
$python=(Get-Command python).Source
& $python -c 'import numpy'
if ($LASTEXITCODE) {throw 'Python 需要 numpy。'}
$root=(Resolve-Path -LiteralPath "$PSScriptRoot\..\..").Path
$target=if($env:CARGO_TARGET_DIR){[IO.Path]::GetFullPath($env:CARGO_TARGET_DIR)}else{Join-Path $BuildRoot 'target'}
foreach($spec in @('native/device-host','rust-engine')) {
    $options=if($spec -eq 'rust-engine'){@('-p','flow-probe','--example','managed')}else{@('--example','managed_input')}
    & cargo build --locked --manifest-path "$root/$spec/Cargo.toml" --target-dir $target @options
    if($LASTEXITCODE){throw "Failed to build $spec"}
}
$run=Join-Path $BuildRoot ("check-"+[guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $run | Out-Null
New-Item -ItemType File -Path "$run/armed" | Out-Null
Write-Host "测试目录 $run"
$previous=$env:FLOW_TEST_MPV
try {
    $env:FLOW_TEST_MPV=$null
    if($UseYaoplayer){
        if(!(Test-Path -LiteralPath "$env:LOCALAPPDATA/Programs/Yaoplayer/runtime/core-builds/current/Yaoplayer.exe")){throw '未找到 Yaoplayer 核心'}
        $env:FLOW_TEST_MPV='1'
        & $python -c "import sys,wave,numpy as np;w=wave.open(sys.argv[1],'wb');w.setparams((2,2,48000,0,'NONE','NONE'));w.writeframes(np.repeat((786*np.sin(np.arange(48000)*np.pi*880/48000)).astype('<i2'),2).tobytes()*43);w.close()" "$run/test.wav"
        if($LASTEXITCODE){throw '测试音生成失败'}
    }
    $obs=Start-Process -FilePath $python -ArgumentList ('-u "'+$PSScriptRoot+'\obs_capture.py"') -WorkingDirectory $run -WindowStyle Hidden -PassThru -RedirectStandardOutput "$run/obs.log" -RedirectStandardError "$run/obs.err"
    try {
        $process=Start-Process -FilePath "$target/debug/examples/managed.exe" -ArgumentList ('run "'+$InstallRoot+'"') -WorkingDirectory $run -WindowStyle Hidden -RedirectStandardOutput "$run/run.log" -RedirectStandardError "$run/run.err" -PassThru -Wait
    } finally {
        [IO.File]::WriteAllText("$run/stop","")
        if(!$obs.WaitForExit(10000)){throw 'OBS 测试进程未按时完成'}
    }
    Get-Content "$run/run.log"
    if($process.ExitCode -or $obs.ExitCode){Get-Content "$run/run.err","$run/obs.err" -TotalCount 14;throw '设备或采集失败'}
    & $python "$PSScriptRoot/verify.py" $run
    if($LASTEXITCODE){throw '录音校验失败'}
} finally {
    $env:FLOW_TEST_MPV=$previous
}
