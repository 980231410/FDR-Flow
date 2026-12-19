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
    & $dotnet publish host @common -o "$stage\host"
    if ($LASTEXITCODE -ne 0) { throw 'Device host publish failed' }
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
    foreach ($file in 'FDDeviceHost.dll','FDDeviceHost.runtimeconfig.json','FDDeviceHost.deps.json') {
        Copy-Item -LiteralPath "$stage\host\$file" -Destination "$destination\Runtime"
    }
    Copy-Item -LiteralPath $env:FlowNativeDll -Destination "$destination/Runtime/flow_rt.dll"
    if((Get-FileHash "$destination/Runtime/flow_rt.dll").Hash -ne (Get-FileHash $env:FlowNativeDll).Hash){throw 'Transport copy verification failed'}
    # The host may acquire an additional dependency in a later SDK or NuGet update.
    foreach($file in Get-ChildItem -LiteralPath "$stage\host" -File){
        if($file.Name -eq 'FDDeviceHost.exe'){continue}
        $shared=Join-Path "$destination\Runtime" $file.Name
        if(!(Test-Path -LiteralPath $shared)){Copy-Item -LiteralPath $file.FullName -Destination $shared}
        elseif((Get-FileHash -LiteralPath $file.FullName).Hash -ne (Get-FileHash -LiteralPath $shared).Hash){
            # WindowsDesktop supplies the WinForms forwarding facades instead of
            # the smaller Core.App variants. Preserve the SDK-selected desktop copy.
            $coreName=[Reflection.AssemblyName]::GetAssemblyName($shared)
            $hostName=[Reflection.AssemblyName]::GetAssemblyName($file.FullName)
            if($file.Name -in 'Microsoft.VisualBasic.dll','System.Drawing.dll' -and
               $file.VersionInfo.FileVersion -eq (Get-Item $shared).VersionInfo.FileVersion -and
               $coreName.Name -eq $hostName.Name -and $coreName.Version -ge $hostName.Version -and
               [Convert]::ToHexString($coreName.GetPublicKeyToken()) -eq [Convert]::ToHexString($hostName.GetPublicKeyToken())){
                Write-Output "WindowsDesktop facade selected: $($file.Name)"
                continue
            }
            throw "Core and device host disagree on $($file.Name)"
        }
    }
    # Both launchers use the same self-contained runtime. No extraction at startup.
    [Microsoft.NET.HostModel.AppHost.HostWriter]::CreateAppHost($template.FullName,"$destination\FDR Flow.exe",'Runtime\FDR Flow.dll',$true,"$destination\Runtime\FDR Flow.dll",$false,$false,$null)
    [Microsoft.NET.HostModel.AppHost.HostWriter]::CreateAppHost($template.FullName,"$destination\Devices\FDDeviceHost.exe",'..\Runtime\FDDeviceHost.dll',$true,"$destination\Runtime\FDDeviceHost.dll",$false,$false,$null)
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
