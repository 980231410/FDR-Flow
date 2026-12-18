#requires -Version 7.0
param([Parameter(Mandatory)][string]$Package,[Parameter(Mandatory)][string]$Screenshots)
$ErrorActionPreference='Stop'
$Package=(Resolve-Path -LiteralPath $Package).Path
New-Item -ItemType Directory -Path $Screenshots -Force | Out-Null
$Screenshots=(Resolve-Path -LiteralPath $Screenshots).Path
Add-Type -AssemblyName System.Drawing
Add-Type @"
using System;
using System.Runtime.InteropServices;
public static class FlowPreview {
 [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr w, out RECT r);
 [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr w, IntPtr dc, int flags);
 [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr w,int msg,IntPtr wp,IntPtr lp);
 [DllImport("user32.dll")] public static extern uint GetDpiForWindow(IntPtr w);
 [DllImport("user32.dll")] public static extern IntPtr SetThreadDpiAwarenessContext(IntPtr ctx);
 [StructLayout(LayoutKind.Sequential)] public struct RECT {public int left,top,right,bottom;}
}
"@
function Save-PreviewFrame([string]$Name) {
    Start-Sleep -Milliseconds 280
    if ($child.HasExited) {throw "UI exited early. $($child.ExitCode)"}
    $rc=[FlowPreview+RECT]::new()
    if (![FlowPreview]::GetClientRect($hw,[ref]$rc)){throw 'Window unavailable'}
    $bmp=[Drawing.Bitmap]::new($rc.right,$rc.bottom)
    $g=[Drawing.Graphics]::FromImage($bmp)
    $dc=$g.GetHdc()
    try {if (![FlowPreview]::PrintWindow($hw,$dc,3)){throw 'PrintWindow failed'}}
    finally {$g.ReleaseHdc($dc);$g.Dispose()}
    try {$bmp.Save("$Screenshots\$Name.png",[Drawing.Imaging.ImageFormat]::Png)}
    finally {$bmp.Dispose()}
}
function Invoke-PreviewClick([int]$X,[int]$Y,[switch]$Right) {
    $p=[int]($X*$dpi)+65536*[int]($Y*$dpi)
    $down=if ($Right){0x204}else{0x201}
    [void][FlowPreview]::PostMessage($hw,0x200,0,$p)
    [void][FlowPreview]::PostMessage($hw,$down,1,$p)
    Start-Sleep -Milliseconds 70
    [void][FlowPreview]::PostMessage($hw,($down+1),0,$p)
    Start-Sleep -Milliseconds 180
}
$prev=[FlowPreview]::SetThreadDpiAwarenessContext(-4)
$child=$null
$prior=@(Get-Process FlowUI -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Id)
$proc=Start-Process -FilePath "$Package\FDR Flow.exe" -ArgumentList '--preview-host' -WorkingDirectory $Package -WindowStyle Hidden -PassThru
try {
    for($i=0;$i -lt 100;$i++){
        Start-Sleep -Milliseconds 100
        $child=Get-Process FlowUI -ErrorAction SilentlyContinue | Where-Object {$_.Id -notin $prior -and $_.Path -eq "$Package\UI\FlowUI.exe" -and $_.MainWindowHandle -ne 0} | Select-Object -First 1
        if($child){break}
        if($proc.HasExited){throw "Preview host exited before UI was ready. $($proc.ExitCode)"}
    }
    if(!$child){throw "Preview UI failed to appear"}
    $hw=$child.MainWindowHandle
    $dpi=[FlowPreview]::GetDpiForWindow($hw)/96
    Start-Sleep -Milliseconds 500
    Save-PreviewFrame 'mix'
    [void][FlowPreview]::PostMessage($hw,0x200,0,([int](405*$dpi)+65536*[int](758*$dpi)))
    Start-Sleep -Milliseconds 560
    Save-PreviewFrame 'delay'
    $child.Refresh()
    "DPI scale $dpi  UI working set $([math]::Round($child.WorkingSet64/1MB,1)) MiB  private $([math]::Round($child.PrivateMemorySize64/1MB,1)) MiB"
    Invoke-PreviewClick 190 245
    Invoke-PreviewClick 952 212
    Save-PreviewFrame 'route'
    Invoke-PreviewClick 202 193 -Right
    Save-PreviewFrame 'context'
    Invoke-PreviewClick 540 43
    Invoke-PreviewClick 1015 44
    Save-PreviewFrame 'monitor'
    Invoke-PreviewClick 1140 96
    Save-PreviewFrame 'priority'
    Invoke-PreviewClick 455 52
    Invoke-PreviewClick 32 91
    Save-PreviewFrame 'effects'
    Invoke-PreviewClick 143 179
    $point=([int](346*$dpi)*65536+[int](517*$dpi))
    [void][FlowPreview]::PostMessage($hw,0x200,0,$point)
    [void][FlowPreview]::PostMessage($hw,0x201,1,$point)
    Start-Sleep -Milliseconds 80
    $point=([int](295*$dpi)*65536+[int](534*$dpi))
    [void][FlowPreview]::PostMessage($hw,0x200,1,$point)
    [void][FlowPreview]::PostMessage($hw,0x202,0,$point)
    Save-PreviewFrame 'eq-edit'
    Invoke-PreviewClick 32 742
    Save-PreviewFrame 'settings'
    Invoke-PreviewClick 961 216
    Save-PreviewFrame 'selector'
    Invoke-PreviewClick 564 115
    Invoke-PreviewClick 251 111
    Save-PreviewFrame 'devices'
    Invoke-PreviewClick 29 42
    Invoke-PreviewClick 424 124
    Save-PreviewFrame 'rules'
    Invoke-PreviewClick 85 47
    Invoke-PreviewClick 32 690
    Save-PreviewFrame 'about'
} finally {
    if ($child -and !$child.HasExited){[void]$child.CloseMainWindow()}
    if (!$proc.WaitForExit(4000)){[void]$proc.CloseMainWindow()}
    [void][FlowPreview]::SetThreadDpiAwarenessContext($prev)
}
if(!$proc.HasExited -or $proc.ExitCode -ne 0){throw 'Host did not exit normally'}
"Preview host exit $($proc.ExitCode)"
