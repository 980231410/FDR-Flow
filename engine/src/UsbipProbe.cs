using System;
using System.Diagnostics;
using System.IO;
using System.Threading;
using Microsoft.Win32;

// Shared by the installer helper and desktop launcher. "port" only lists
// imported devices. An empty controller is ready, too.
internal static class UsbipProbe
{
    internal enum Status { Ready=0, Missing=4, Incomplete=5, Waiting=6, QueryFailed=7, Restart=3010 }
    static readonly object gate=new object();
    static long validUntil;
    internal static int LastCode;
    internal static long LastDuration;
    internal static Status Classify(bool file,bool service,bool disabled,bool ready,int installCode,bool queryError)
    {
        if(ready)return Status.Ready;
        if(queryError)return Status.QueryFailed;
        if(installCode==3010)return Status.Restart;
        if(!file&&!service)return Status.Missing;
        return !file||!service||disabled?Status.Incomplete:Status.Waiting;
    }
    internal static void Invalidate(){lock(gate)validUntil=0;}
    internal static Status Inspect(int timeout=3500,int installCode=0)
    {
        lock(gate)
        {
            if(Stopwatch.GetTimestamp()<validUntil)return Status.Ready;
            var clock=Stopwatch.StartNew();
            try
            {
                var file=File.Exists(Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles),"USBip","usbip.exe"));
                using(var key=Registry.LocalMachine.OpenSubKey(@"SYSTEM\CurrentControlSet\Services\usbip2_ude"))
                {
                    var disabled=key!=null&&Convert.ToInt32(key.GetValue("Start",4))==4;
                    var available=file&&key!=null&&!disabled;
                    var ready=available&&WaitReady(Query,timeout);
                    if(ready)validUntil=Stopwatch.GetTimestamp()+5*Stopwatch.Frequency;
                    return Classify(file,key!=null,disabled,ready,installCode,available&&LastCode<0);
                }
            }
            catch(Exception){return Status.QueryFailed;}
            finally{LastDuration=clock.ElapsedMilliseconds;}
        }
    }
    internal static bool Query()
    {
        LastCode=-1;
        string exe=Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles),"USBip","usbip.exe");
        try
        {
            if(!File.Exists(exe))return false;
            using(var key=Registry.LocalMachine.OpenSubKey(@"SYSTEM\CurrentControlSet\Services\usbip2_ude"))
                if(key==null || Convert.ToInt32(key.GetValue("Start",4))==4)return false;
            using(var p=Process.Start(new ProcessStartInfo(exe,"port"){
                WorkingDirectory=Path.GetDirectoryName(exe) ?? Environment.SystemDirectory,
                UseShellExecute=false,CreateNoWindow=true}))
            {
                if(p==null)return false;
                if(p.WaitForExit(1800)){LastCode=p.ExitCode;return LastCode==0;}
                p.Kill();
            }
        }
        catch(System.ComponentModel.Win32Exception){}
        catch(InvalidOperationException){}
        catch(IOException){}
        catch(UnauthorizedAccessException){}
        return false;
    }

    internal static bool WaitReady(Func<bool> query,int timeout=12000)
    {
        var elapsed=Stopwatch.StartNew();
        do {
            if(query())return true;
            if(elapsed.ElapsedMilliseconds>=timeout)return false;
            Thread.Sleep(350);
        } while(true);
    }
}

