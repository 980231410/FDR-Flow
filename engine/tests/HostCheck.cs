using System.Diagnostics;
using System.IO.Pipes;
using System.Text.Json;
using FDMixer;
using NAudio.CoreAudioApi;

internal static class HostCheck
{
    public static void FastStart()
    {
        using var devices=new MMDeviceEnumerator();
        var before=AudioPolicy.Defaults(devices,DataFlow.Render);
        var engine=new Engine(new MixerState{Listen="off"},onlyPid:0);
        int pid;
        using(engine)
        {
            if(!SpinWait.SpinUntil(()=>engine.Endpoints.Count(p=>p.Id!=""&&!p.Busy)==13&&engine.Endpoints.Count(p=>p.Enabled)==6,330000))
                throw new Exception("Not ready "+string.Join("/",engine.Errors));
            pid=engine.HostPid;
            engine.Update(new MixerState{Listen="off",FastStart=false});
            Thread.Sleep(800);
            if(engine.HostPid!=pid||engine.Endpoints.Count(p=>p.Enabled)!=6)throw new Exception("Interrupted active mixer");
            engine.Update(new MixerState{Listen="off",FastStart=true});
        }
        using var host=Process.GetProcessById(pid);
        if(engine.DisabledOnExit!=13||host.HasExited)throw new Exception("Fast start did not retain disabled devices");
        Console.WriteLine("pass · off then on preserves active devices and retains the host on exit");
        var next=new Engine(new MixerState{Listen="off",FastStart=false,CloseToTray=true},onlyPid:0);
        using(next)
        {
            if(!SpinWait.SpinUntil(()=>next.Endpoints.Count(p=>p.Enabled)==6,6000)||next.HostPid!=pid)
                throw new Exception("Could not reuse the idle host");
            next.Update(new MixerState{Listen="off",FastStart=true});
            Thread.Sleep(750);
            next.Update(new MixerState{Listen="off",FastStart=false,CloseToTray=true});
        }
        if(next.DisabledOnExit!=13||!host.WaitForExit(4000))throw new Exception("Disabled fast start left host active");
        if(!before.SequenceEqual(AudioPolicy.Defaults(devices,DataFlow.Render)))throw new Exception("Default changed");
        Console.WriteLine("pass · immediate exit after turning off disabled 13 endpoints and stopped the host");
    }
    public static void Reopen()
    {
        using var devices=new MMDeviceEnumerator();
        var before=AudioPolicy.Defaults(devices,DataFlow.Render);
        var micBefore=AudioPolicy.Defaults(devices,DataFlow.Capture);
        int pid=0;
        string[]? ids=null;
        bool Disabled()
        {
            return ids!.All(id=>{using var d=devices.GetDevice(id);return d.State==DeviceState.Disabled;});
        }
        var layout=new MixerState{Listen="off"};
        for(int pass=0;pass<4;pass++)
        {
            var time=Stopwatch.StartNew();
            int count;
            var engine=new Engine(layout,onlyPid:0);
            using(engine)
            {
                if(!SpinWait.SpinUntil(()=>engine.Endpoints.Count(p=>p.Id!=""&&!p.Busy)==13&&engine.Endpoints.Count(p=>p.Enabled)==6,pass==0?640000:10000))
                    throw new Exception("Not ready "+string.Join("/",engine.Errors));
                if(pass==0){pid=engine.HostPid;ids=engine.Endpoints.Select(p=>p.Id).ToArray();}
                if(pid!=engine.HostPid||!ids!.SequenceEqual(engine.Endpoints.Select(p=>p.Id)))throw new Exception("Host or device ID changed");
                count=engine.Endpoints.Count(x=>x.Enabled);
                Console.WriteLine($"pass · open {pass+1} host {pid}, {count} active, {time.ElapsedMilliseconds} ms");
            }
            if(engine.DisabledOnExit!=13||!Disabled())throw new Exception("Not all disabled");
            if(!before.SequenceEqual(AudioPolicy.Defaults(devices,DataFlow.Render)))throw new Exception("Default changed");
            if(!micBefore.SequenceEqual(AudioPolicy.Defaults(devices,DataFlow.Capture)))throw new Exception("Default mic changed");
            if(pass!=1)continue;
            using(var bridge=new AudioBridge())
            using(var pipe=new NamedPipeClientStream(".",DeviceLink.Name,PipeDirection.InOut,PipeOptions.CurrentUserOnly))
            {
                pipe.Connect(3000);
                using var writer=new StreamWriter(pipe,leaveOpen:true){AutoFlush=true};
                using var reader=new StreamReader(pipe,leaveOpen:true);
                var ports=Enumerable.Range(0,13).Select(i=>new DeviceRequest(EndpointHub.Key(i),EndpointHub.Name(i,layout),EndpointHub.Requested(layout,i))).ToArray();
                writer.WriteLine(JsonSerializer.Serialize(new DeviceCommand("open",bridge.Name,ports)));
                var answer=JsonSerializer.Deserialize<HostReply>(reader.ReadLine()!)!;
                var timer=Stopwatch.StartNew();
                while(answer.Ports!.Any(p=>p.Busy)&&timer.ElapsedMilliseconds<7000)
                {
                    Thread.Sleep(50);
                    writer.WriteLine(JsonSerializer.Serialize(new DeviceCommand("poll")));
                    var line=reader.ReadLineAsync().WaitAsync(TimeSpan.FromSeconds(3)).GetAwaiter().GetResult();
                    if(line!=".")answer=JsonSerializer.Deserialize<HostReply>(line!)!;
                }
                if(answer.Pid!=pid||answer.Ports!.Count(p=>p.Enabled)!=6)throw new Exception("Failed to simulate unexpected close");
                // Deliberately leave without sending the release request.
            }
            if(!SpinWait.SpinUntil(Disabled,7000))throw new Exception("Disconnected client left endpoints active");
            Console.WriteLine("pass · all disabled on broken pipe");
        }
        using var process=Process.GetProcessById(pid);
        Thread.Sleep(3000);var baseline=process.TotalProcessorTime;
        Thread.Sleep(3000);process.Refresh();
        Console.WriteLine($"pass · idle for 3 s, CPU {(process.TotalProcessorTime-baseline).TotalMilliseconds:F1} ms, private {process.PrivateMemorySize64/1048576.0:F1} MiB, working set {process.WorkingSet64/1048576.0:F1} MiB");
    }
}
