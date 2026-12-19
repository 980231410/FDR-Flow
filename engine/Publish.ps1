[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$OutputDir,
    [string]$Transport,
    [switch]$Test
)
$ErrorActionPreference='Stop'
$destination=$ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputDir)
if (Test-Path -LiteralPath $destination) {
    if (!(Test-Path -LiteralPath $destination -PathType Container) -or (Get-ChildItem -LiteralPath $destination -Force | Select-Object -First 1)) {
        throw "Publish to a new or empty directory. Output already in use: $destination"
    }
}
if(!$Transport){
    & "$PSScriptRoot/../scripts/Build-Transport.ps1" -Test:$Test
    $Transport=$env:FlowNativeDll
}
$env:FlowNativeDll=(Resolve-Path -LiteralPath $Transport).Path
$stage=$null
Push-Location -LiteralPath $PSScriptRoot
try {
    $dotnet=if ($env:DOTNET_ROOT -and (Test-Path -LiteralPath "$env:DOTNET_ROOT\dotnet.exe")) {
        Join-Path $env:DOTNET_ROOT 'dotnet.exe'
    } else {
        (Get-Command dotnet.exe).Source
    }
    $sdkVersion=(& $dotnet --version).Trim()
    if ($LASTEXITCODE -ne 0 -or !$sdkVersion.StartsWith('10.')) { throw '.NET SDK 10 (Windows x64) is required' }
    $sdkRoot=Split-Path -Parent $dotnet
    $sdk=Join-Path $sdkRoot "sdk\$sdkVersion"
    $template=Get-ChildItem -Path (Join-Path $sdkRoot 'packs\Microsoft.NETCore.App.Host.win-x64\10.*\runtimes\win-x64\native\apphost.exe') |
        Sort-Object -Property LastWriteTime -Descending | Select-Object -First 1
    if (!$template) { throw 'Windows x64 .NET 10 apphost missing' }
    Add-Type -Path (Join-Path $sdk 'Microsoft.NET.HostModel.dll')
    $checks=Get-Content -LiteralPath 'src\Model\meta.json' -Raw | ConvertFrom-Json
    if ((Get-FileHash -LiteralPath 'src\Model\denoiser_model.onnx').Hash -ne $checks.sha256.onnx -or
        (Get-FileHash -LiteralPath 'src\Model\initial_states.npz').Hash -ne $checks.sha256.initial_states) { throw 'Model verification failed' }
    if ($Test) {
        & $dotnet run --project tests -c Release
        if ($LASTEXITCODE -ne 0) { throw 'Offline tests failed' }
    }
    # Isolate concurrent publishes and leave no stale runtime or license files.
    $stage=Join-Path $PSScriptRoot ('obj\publish-'+[Guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Path $stage | Out-Null
    $common=@('-c','Release','-r','win-x64','--self-contained','true','-p:PublishSingleFile=false','-p:DebugSymbols=false','-p:DebugType=None')
    & $dotnet publish src @common -o "$stage\core"
    if ($LASTEXITCODE -ne 0) { throw 'FDR Flow publish failed' }
    $manifest=Join-Path $PSScriptRoot '../native/device-host/Cargo.toml'
    if($Test){
        & cargo test --release --locked --manifest-path $manifest
        if($LASTEXITCODE){throw 'Native device host tests failed'}
    }
    & cargo build --release --locked --manifest-path $manifest
    if($LASTEXITCODE){throw 'Native device host build failed'}
    $meta=cargo metadata --format-version 1 --no-deps --locked --manifest-path $manifest | ConvertFrom-Json
    . "$PSScriptRoot/../scripts/Version.ps1"
    if($LASTEXITCODE -or $meta.packages[0].version -ne (Get-FlowVersion)){throw 'Native device host version mismatch'}
    foreach ($name in 'Devices','Runtime','UI','scripts') {
        New-Item -ItemType Directory -Path (Join-Path $destination $name) -Force | Out-Null
    }
    foreach ($file in Get-ChildItem -LiteralPath "$stage\core" -File) {
        if ($file.Name -notin @('FDR Flow.exe','webrtc-apm.dll','onnxruntime_providers_shared.lib','onnxruntime.lib')) {
            Copy-Item -LiteralPath $file.FullName -Destination "$destination\Runtime"
        }
    }
    foreach ($folder in 'Models','Rules','Effects','licenses') {
        Copy-Item -LiteralPath "$stage\core\$folder" -Destination $destination -Recurse
    }
    Copy-Item -LiteralPath $env:FlowNativeDll -Destination "$destination/Runtime/flow_rt.dll"
    if((Get-FileHash "$destination/Runtime/flow_rt.dll").Hash -ne (Get-FileHash $env:FlowNativeDll).Hash){throw 'Transport copy verification failed'}
    # Only the audio engine requires the .NET runtime.
    [Microsoft.NET.HostModel.AppHost.HostWriter]::CreateAppHost($template.FullName,"$destination\FDR Flow.exe",'Runtime\FDR Flow.dll',$true,"$destination\Runtime\FDR Flow.dll",$false,$false,$null)
    Copy-Item -LiteralPath "$($meta.target_directory)/release/FDDeviceHost.exe" -Destination "$destination/Devices"
    & "$PSScriptRoot/../scripts/Set-FlowIcon.ps1" -Exe "$destination/Devices/FDDeviceHost.exe" -Icon "$PSScriptRoot/../assets/fd.ico"
    foreach ($file in 'Stop-FDDeviceHost.ps1','Set-FDDevice.ps1') {
        Copy-Item -LiteralPath "scripts\$file" -Destination "$destination\scripts"
    }
    Write-Output "Published FDR Flow engine in $destination"
}
finally {
    Pop-Location
    if ($stage -and (Test-Path -LiteralPath $stage -PathType Container)) {
        $path=(Resolve-Path -LiteralPath $stage).ProviderPath
        $parent=Join-Path $PSScriptRoot 'obj'
        if ((Split-Path -Parent $path) -eq $parent -and $path -eq $stage -and
            (Split-Path -Leaf $path) -match '^publish-[0-9a-f]{32}$' -and
            !((Get-Item -LiteralPath $parent).Attributes -band [IO.FileAttributes]::ReparsePoint) -and
            !((Get-Item -LiteralPath $path).Attributes -band [IO.FileAttributes]::ReparsePoint)) {
            Remove-Item -LiteralPath $path -Recurse -Force
        }
    }
}
