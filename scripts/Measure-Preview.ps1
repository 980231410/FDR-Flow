#requires -Version 7.0
param([Parameter(Mandatory)][string]$Package,[int]$Runs=3,[int]$HoldSeconds=1)
$ErrorActionPreference='Stop'
$pkg=(Resolve-Path -LiteralPath $Package).Path
$uiPath=Join-Path $pkg "UI\FlowUI.exe"
if(Get-Process FlowUI -ErrorAction Ignore|Where-Object Path -eq $uiPath){throw 'Preview requires isolated files'}
if(!('FlowPreviewMemory' -as [type])){
Add-Type @'
using System;
using System.Runtime.InteropServices;
public class FlowPreviewMemory{
 [StructLayout(LayoutKind.Sequential)] struct Rect { public int l,t,r,b; }
 [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr h,out Rect r);
 [DllImport("user32.dll")] static extern bool SystemParametersInfo(int what,int unused,out Rect r,int flags);
 [DllImport("user32.dll")] static extern IntPtr SetThreadDpiAwarenessContext(IntPtr ctx);
 public static string Bounds(IntPtr h){
    var old=SetThreadDpiAwarenessContext((IntPtr)(-4));
    try {
        if(!GetWindowRect(h,out var r)||!SystemParametersInfo(48,0,out var a,0))throw new InvalidOperationException();
        return $"{r.l}/{r.t}/{r.r-r.l}/{r.b-r.t} offset={(r.l+r.r-a.l-a.r)/2},{(r.t+r.b-a.t-a.b)/2}";
    } finally{SetThreadDpiAwarenessContext(old);}
 }
 [DllImport("psapi.dll")] static extern bool GetProcessMemoryInfo(IntPtr proc,[Out] byte[] data,int size);
 public static long PrivateResident(IntPtr proc){
    var data=new byte[96];
    if(!Environment.Is64BitProcess || !GetProcessMemoryInfo(proc,data,data.Length))return -1;
    return BitConverter.ToInt64(data,80);
 }
}
'@
}
foreach($run in 1..$Runs){
    $watch=[Diagnostics.Stopwatch]::StartNew()
    $core=Start-Process -FilePath "$pkg\FDR Flow.exe" -ArgumentList '--preview-host' -WorkingDirectory $pkg -WindowStyle Hidden -PassThru
    $ui=$null
    try{
        do{
            Start-Sleep -Milliseconds 15
            $ui=Get-Process FlowUI -ErrorAction Ignore|Where-Object Path -eq $uiPath|Select-Object -First 1
        }until(($ui -and $ui.MainWindowHandle -and $ui.MainWindowTitle -eq 'FDR Flow') -or $watch.ElapsedMilliseconds -gt 12000 -or $core.HasExited)
        if(!$ui -or !$ui.MainWindowHandle){throw 'Preview window timeout'}
        $visible=$watch.ElapsedMilliseconds
        $first=[FlowPreviewMemory]::Bounds($ui.MainWindowHandle)
        Start-Sleep -Seconds $HoldSeconds
        $ui.Refresh()
        $last=[FlowPreviewMemory]::Bounds($ui.MainWindowHandle)
        foreach($p in $core,$ui){
            $p.Refresh()
            [pscustomobject]@{run=$run;name=$p.ProcessName;visibleMs=$visible;initial=$first;settled=$last;privateResident=[FlowPreviewMemory]::PrivateResident($p.Handle);workingSet=$p.WorkingSet64;privateBytes=$p.PrivateMemorySize64;threads=$p.Threads.Count;handles=$p.HandleCount;cpuMs=$p.TotalProcessorTime.TotalMilliseconds}
        }
    }finally{
        if($ui -and !$ui.HasExited){[void]$ui.CloseMainWindow();if(!$ui.WaitForExit(4000)){$ui.Kill()}}
        if(!$core.WaitForExit(4000)){$core.Kill();throw "Preview did not exit normally"}
        if($core.ExitCode){throw "Preview exit $($core.ExitCode)"}
    }
}
