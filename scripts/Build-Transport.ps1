param([switch]$Test)
$ErrorActionPreference='Stop'
$manifest="$PSScriptRoot/../native/flow-rt/Cargo.toml"
if($Test){
    cargo test --locked --release --manifest-path $manifest | Out-Host
    if($LASTEXITCODE){throw 'Transport tests failed'}
}
cargo build --locked --release --manifest-path $manifest | Out-Host
if($LASTEXITCODE){throw 'Transport build failed'}
$meta=cargo metadata --locked --no-deps --format-version 1 --manifest-path $manifest | ConvertFrom-Json
if($LASTEXITCODE -or !$meta.target_directory){throw 'Transport metadata failed'}
if($meta.packages[0].dependencies.Count -ne 0){throw 'Update transport dependency notices before publishing'}
$env:FlowNativeDll=(Resolve-Path -LiteralPath "$($meta.target_directory)/release/flow_rt.dll").Path
