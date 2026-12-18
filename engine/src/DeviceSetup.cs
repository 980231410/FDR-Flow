using System.Diagnostics;

namespace FDMixer;

// Installation initializes only the USB/IP devices. No audio engine, session
// routing, physical microphone or Windows default preferences are opened.
internal static class DeviceSetup
{
    public static int Prepare()
    {
        if(!File.Exists(EndpointHub.Usbip))return 4;
        var state=StateStore.SetupState();
        int last=-1;
        var hub=new EndpointHub(state,prepareOnly:true);
        using(hub)
        {
            var elapsed=Stopwatch.StartNew();
            while(true)
            {
                var ports=hub.Status;
                int count=ports.Where(p=>!p.Busy&&!p.Enabled&&p.Error==""&&p.Id!="")
                    .Select(p=>p.Id).Distinct(StringComparer.OrdinalIgnoreCase).Count();
                if(count!=last)
                {
                    Console.WriteLine($"FD_PORTS={count}");
                    last=count;
                }
                if(count==13){FlowLog.Setup.Write("prepare","ready","13/13",ms:elapsed.ElapsedMilliseconds);break;}
                if(elapsed.Elapsed.TotalMinutes>=8 || (elapsed.Elapsed.TotalSeconds>20 && ports.Any(p=>p.Error!="") && !ports.Any(p=>p.Busy)))
                {
                    foreach(var p in ports.Where(p=>p.Busy||p.Error!=""))
                        FlowLog.Setup.Write("prepare","failed",p.Stage+" "+p.Error,p.Key,5,elapsed.ElapsedMilliseconds);
                    return 5;
                }
                Thread.Sleep(120);
            }
        }
        return hub.DisabledOnExit==13&&hub.ShutdownErrors.Count==0?0:6;
    }

    // Another instance can own the per-session device host.
    // Only release that shared connection when the user requested device or driver removal.
    public static int StopInstalledHost(bool sharedDevices=false)
    {
        string path=Path.Combine(AppFiles.Root,"Devices","FDDeviceHost.exe");
        using var current=Process.GetCurrentProcess();
        foreach(var host in Process.GetProcessesByName("FDDeviceHost"))
        using(host)
        {
            try
            {
                if(host.SessionId!=current.SessionId)
                {
                    if(sharedDevices)return 3;
                    continue;
                }
                if(!sharedDevices&&!string.Equals(host.MainModule?.FileName,path,StringComparison.OrdinalIgnoreCase))continue;
                EndpointHub.StopHost();
                if(!host.WaitForExit(8000))return 7;
            }
            catch(InvalidOperationException) when(host.HasExited){}
        }
        return 0;
    }
}
