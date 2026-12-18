# Run from an x64 MSVC developer shell. Produces a review copy only.
param([Parameter(Mandatory)][string]$Output)
$ErrorActionPreference='Stop'
$Output=(New-Item -ItemType Directory -Path $Output -ErrorAction Stop).FullName
Push-Location $Output
try {
    git clone https://github.com/xiph/rnnoise.git source
    if($LASTEXITCODE){throw 'RNNoise source unavailable'}
    Set-Location source
    git checkout --detach 70f1d256acd4b34a572f999a05c87bf00b67730d
    if($LASTEXITCODE){throw 'RNNoise revision unavailable'}
    $hash='0a8755f8e2d834eff6a54714ecc7d75f9932e845df35f8b59bc52a7cfe6e8b37'
    Invoke-WebRequest "https://media.xiph.org/rnnoise/models/rnnoise_data-$hash.tar.gz" -OutFile weights.tar.gz
    if((Get-FileHash weights.tar.gz).Hash -ne $hash){throw 'Weights mismatch'}
    tar.exe -xf weights.tar.gz
    if($LASTEXITCODE -or (Get-FileHash src/rnnoise_data_little.c).Hash -ne 'EEA1AA6FD8726D161876508A6F7D79022BF6EC82508660B4C1AC27C4F9B76C04'){throw 'Model data mismatch'}
    cl.exe /nologo /O2 /MT /LD /std:c11 /Iinclude /Isrc /D__SSE__ /D__SSE2__ /DWIN32 /DRNNOISE_BUILD /DDLL_EXPORT /D_USE_MATH_DEFINES /Brepro src/denoise.c src/rnn.c src/pitch.c src/kiss_fft.c src/celt_lpc.c src/nnet.c src/nnet_default.c src/parse_lpcnet_weights.c src/rnnoise_data_little.c src/rnnoise_tables.c /link /Brepro /out:little.dll
    if($LASTEXITCODE){throw 'x64 build failed'}
    Copy-Item little.dll "$Output/rnnoise.dll"
    Get-FileHash "$Output/rnnoise.dll"
}finally{Pop-Location}
