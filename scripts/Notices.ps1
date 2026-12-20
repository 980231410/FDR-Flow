#requires -Version 7
$ErrorActionPreference='Stop'
$base=Split-Path -Parent $PSScriptRoot
Push-Location -LiteralPath $base
try {
  $cargoRoot=if ($env:CARGO_HOME){$env:CARGO_HOME}else{"$HOME\.cargo"}
  $registries=Get-ChildItem -LiteralPath "$cargoRoot\registry\src" -Directory
  $names=cargo tree --locked --prefix none --format "{p}" --edges normal --target x86_64-pc-windows-msvc
  if ($LASTEXITCODE -ne 0){ throw 'cargo tree failed' }
  $names+=cargo tree --manifest-path "$base/native/device-host/Cargo.toml" --locked --prefix none --format "{p}" --edges normal --target x86_64-pc-windows-msvc
  if ($LASTEXITCODE -ne 0){ throw 'host cargo tree failed' }
  $names+=cargo tree --manifest-path "$base/rust-engine/Cargo.toml" --locked --prefix none --format "{p}" --edges normal --target x86_64-pc-windows-msvc -p flow-app -p flow-setup
  if ($LASTEXITCODE -ne 0){ throw 'engine cargo tree failed' }
  $out=[Text.StringBuilder]::new()
  . "$PSScriptRoot/Version.ps1"
  [void]$out.AppendLine("FDR Flow $(Get-FlowVersion) / Windows x64 — Rust dependency notices")
  [void]$out.AppendLine('flow_rt is an in-tree Rust component without external crate dependencies. The local i-slint-renderer-software 1.15.1 adaptation uses Swash for on-demand rasterization. Slint terms are in Slint.md.')
  $out.Replace("`r`n","`n") | Out-Null
  $map=@{}
  $parts=foreach ($line in $names) { if ($line -match '^(\S+) v([^\s]+)'){ "$($Matches[1])-$($Matches[2])" } }
  foreach($part in $parts|Sort-Object -Unique){
    $dir=$registries | ForEach-Object {Join-Path $_.FullName $part} | Where-Object {Test-Path -LiteralPath $_} | Select-Object -First 1
    if(!$dir){continue}
    $meta=[IO.File]::ReadAllText("$dir\Cargo.toml")
    $license=[regex]::Match($meta,'(?m)^license = "(.+)"').Groups[1].Value
    [void]$out.Append("$part  $license`n")
    if ($part -match '^(i-slint-|slint-)'){continue}
    $files=Get-ChildItem -LiteralPath $dir -File | Where-Object { $_.Name -match '^(LICENSE|LICENCE|COPYING|NOTICE|COPYRIGHT|UNLICENSE)' }
    foreach($file in $files) {
      $hash=(Get-FileHash -LiteralPath $file.FullName).Hash
      if (!$map[$hash]) {$map[$hash]=@{text=[IO.File]::ReadAllText($file.FullName);names=@()}}
      $map[$hash].names+="$part/$($file.Name)"
    }
  }
  foreach ($key in $map.Keys|Sort-Object){
    [void]$out.AppendLine()
    [void]$out.AppendLine(($map[$key].names -join ', '))
    [void]$out.AppendLine($map[$key].text)
  }
  [IO.File]::WriteAllText("$base\licenses\Rust-notices.txt",($out.ToString().TrimEnd() -replace "(?m)[ `t]+(?=`r?$)","").Replace("`r`n","`n")+"`n")
} finally {Pop-Location}
