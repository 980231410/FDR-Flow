using System.Diagnostics;
using System.IO.Pipes;
using System.Text.Json;
using System.Runtime.InteropServices;
using NAudio.CoreAudioApi;
namespace FDMixer;

// A single pipe connection owns the live layout. Release always disables
// devices before deciding whether to retain their USB connections.
internal sealed class DeviceHost
{
    // A stalled driver sometimes takes >150 s even with one request.
    // Never retry a live attach: duplicating it can leave two devices with the same serial.
    internal const int DriverLimitMs=300_000;
    static string Usbip=>DeviceLink.Usbip;
    readonly UsbPortFactory backend=new();
    readonly UsbImports imports=new();
    readonly SemaphoreSlim attaching=new(3);
    readonly long[] started=new long[13];
    readonly IUsbPort?[] units=new IUsbPort?[13];
    readonly Task<string>?[] pending=new Task<string>?[13];
    readonly PortStatus?[] ports=new PortStatus?[13];
    readonly string?[] stages=new string?[13];
    readonly long[] retry=new long[13];
    readonly long[] renameRetry=new long[13];
    readonly EndpointSwitch confirmations=new(4);
    readonly bool[] requestedState=new bool[13];
    readonly int[] failures=new int[13];
    readonly CancellationTokenSource stop=new();
    readonly MMDeviceEnumerator devices=new();
    DeviceRequest[] layout=[];
    Dictionary<Role,string> render=[],capture=[];
    HostBridge? bridge;
    readonly WindowsDefaults speakers=new(DataFlow.Render),microphones=new(DataFlow.Capture);
    string[] priority=[];
    bool prepareOnly;
    string defaultError="";
    long nextDefaults;
    long guardUntil,generation;
    [DllImport("winmm")]static extern int timeBeginPeriod(int ms);
    [DllImport("winmm")]static extern int timeEndPeriod(int ms);
    static void Log(string message)=>FlowLog.Host.Write("host","failed",message);
    static int Main()
    {
        using var gate=new Mutex(true,@"Local\"+DeviceLink.Name,out bool first);
        if(!first)return 0;
        try{new DeviceHost().Serve();return 0;}
        catch(Exception ex){FlowLog.Host.Write("startup","failed",ex.Message,code:ex.HResult);return 1;}
        finally{FlowLog.Finish();}
    }
    long nextReport;
    long pauseTicks=GC.GetTotalPauseDuration().Ticks;
    long cpuTicks;
    long priorSample;
    void ReportRuntime(){
        long pause=GC.GetTotalPauseDuration().Ticks,now=Environment.TickCount64;
        using var process=Process.GetCurrentProcess();
        long cpu=process.TotalProcessorTime.Ticks;
        if(priorSample>0 && now>priorSample && (pause-pauseTicks>=20000||ThreadPool.PendingWorkItemCount>5))
            FlowLog.Host.Write("audio","runtime",$"gcPauseUs={(pause-pauseTicks)/10} cpuPermille={(cpu-cpuTicks)/10/(now-priorSample)/Environment.ProcessorCount} pendingWorkers={ThreadPool.PendingWorkItemCount}");
        pauseTicks=pause;cpuTicks=cpu;priorSample=now;
    }
    void Serve()
    {
        try
        {
            while(true)
            {
                using var pipe=new NamedPipeServerStream(DeviceLink.Name,PipeDirection.InOut,1,
                    PipeTransmissionMode.Byte,PipeOptions.Asynchronous|PipeOptions.CurrentUserOnly);
                using var initial=new CancellationTokenSource();
                if(layout.Length==0)initial.CancelAfter(30000);
                var wait=pipe.WaitForConnectionAsync(initial.Token);
                // Only wake for late attachment completions during early mixer exit.
                while(!wait.IsCompleted && (pending.Any(t=>t!=null)||Environment.TickCount64<guardUntil))
                {
                    if(wait.Wait(150))break;
                    Refresh();
                }
                wait.GetAwaiter().GetResult();
                using var reader=new StreamReader(pipe,leaveOpen:true);
                using var writer=new StreamWriter(pipe,leaveOpen:true){AutoFlush=true};
                bool keepAlive=true;
                try
                {
                    long sent=-1;
                    while(true)
                    {
                        using var timeout=new CancellationTokenSource(15000);
                        var line=reader.ReadLineAsync(timeout.Token).AsTask().GetAwaiter().GetResult();
                        if(line==null)break;
                        var msg=JsonSerializer.Deserialize<DeviceCommand>(line)??throw new InvalidDataException();
                        if(msg.Action=="stop"&&bridge==null)
                        {
                            writer.WriteLine("ok");
                            return;
                        }
                        if(msg.Action=="release")
                        {
                            keepAlive=msg.KeepAlive??keepAlive;
                            var result=Release(msg.Defaults) with {Retained=keepAlive};
                            writer.WriteLine(JsonSerializer.Serialize(result));
                            break;
                        }
                        if(msg.Action=="open"&&bridge==null&&msg.Buffer!=null)
                        {
                            const string prefix=@"Local\FD.PCM.";
                            if(!msg.Buffer.StartsWith(prefix,StringComparison.Ordinal)||
                               !Guid.TryParseExact(msg.Buffer[prefix.Length..],"N",out _)||msg.Layout?.Length!=13)
                                throw new InvalidDataException("无效的音频连接");
                            imports.Recover();
                            bridge=new HostBridge(msg.Buffer,backend.Direct);
                            FlowLog.Host.Write("pcm","open",backend.Capability);
                            timeBeginPeriod(1);
                            render=AudioPolicy.Defaults(devices,DataFlow.Render);
                            capture=AudioPolicy.Defaults(devices,DataFlow.Capture);
                            Array.Clear(retry);Array.Clear(failures);
                            prepareOnly=msg.PrepareOnly;
                            if(!prepareOnly)
                            {
                                var recovery=new List<string>();
                                speakers.Restore(devices,recovery);
                                microphones.Restore(devices,recovery);
                                if(recovery.Count!=0)Log(string.Join(" / ",recovery));
                            }
                            for(int i=0;i<13;i++)bridge.Clear(i);
                        }
                        if(bridge==null)break;
                        if(Environment.TickCount64>=nextReport){
                            nextReport=Environment.TickCount64+1000;
                            ReportRuntime();
                            foreach(var unit in units)unit?.Report();
                        }
                        keepAlive=msg.KeepAlive??keepAlive;
                        if(msg.Layout!=null)
                        {
                            if(msg.Layout.Length!=13||msg.Layout.Any(x=>string.IsNullOrEmpty(x.Name)||x.Name.Length>1024))throw new InvalidDataException();
                            layout=msg.Layout;
                        }
                        if(layout.Length!=13)throw new InvalidDataException();
                        var issues=new List<string>();
                        // Restore the prior recording default before hiding the selected mix.
                        if(microphones.VirtualTarget is {} micId&&
                            Enumerable.Range(8,5).Any(i=>ports[i]?.Id==micId&&!layout[i].Enabled))
                            microphones.Restore(devices,issues);
                        if(msg.Defaults is {} prefs)
                        {
                            speakers.Select(prefs.Output??"",prefs.Reapply=="windowsOutput");
                            microphones.Select(prefs.Input??"",prefs.Reapply=="windowsInput");
                            priority=prefs.Priority??[];
                            nextDefaults=0;
                        }
                        long priorGeneration=generation;
                        if(msg.RetryKey is {} key)
                        {
                            int slot=Array.FindIndex(layout,x=>x.Key==key);
                            if(slot>=0&&ports[slot] is {Busy:false,Retryable:true}&&pending[slot]==null)
                            {
                                retry[slot]=0;
                                failures[slot]=0;
                            }
                        }
                        Refresh(msg.Action=="open");
                        if(!prepareOnly&&(speakers.Active||microphones.Active)&&
                            (Environment.TickCount64>=nextDefaults||priorGeneration!=generation))
                        {
                            try
                            {
                                var online=Snapshot.Scan().Devices;
                                var current=ports.OfType<PortStatus>().ToArray();
                                if(speakers.Active)speakers.Sync(devices,online,current,priority,issues);
                                if(microphones.Active)microphones.Sync(devices,online,current,priority,issues);
                            }
                            catch(Exception ex){issues.Add("Windows 默认设备 · "+ex.Message);}
                            nextDefaults=Environment.TickCount64+400;
                        }
                        else if((speakers.Active||microphones.Active)&&defaultError!="")issues.Add(defaultError);
                        string issue=string.Join(" / ",issues.Distinct());
                        if(issue!=defaultError){defaultError=issue;generation++;}
                        if(sent==generation)writer.WriteLine(".");
                        else
                        {
                            sent=generation;
                            writer.WriteLine(JsonSerializer.Serialize(new HostReply(Environment.ProcessId,generation,ports.OfType<PortStatus>().ToArray(),Error:defaultError,Pcm:backend.Capability)));
                        }
                    }
                }
                catch(Exception e)when(e is not OutOfMemoryException){Log(e.Message);}
                finally{if(bridge!=null)Release();}
                if(!keepAlive)return;
            }
        }
        catch(OperationCanceledException){}
        finally
        {
            stop.Cancel();
            try{Task.WaitAll(pending.OfType<Task>().ToArray(),3000);}catch(AggregateException){}
            // Let the audio service finish closing disabled endpoints before ejecting USB.
            if(units.Any(u=>u?.Connected==true))Thread.Sleep(500);
            imports.Retire();
            foreach(var unit in units)unit?.Dispose();
            // Recheck unresolved imports after closing the TCP streams.
            imports.Retire(afterClose:true);
            devices.Dispose();
        }
    }

    Task<string> Confirm(string id,bool enabled)
        =>confirmations.Schedule(id,token=>
        {
            using var lookup=new MMDeviceEnumerator();
            using var device=lookup.GetDevice(id);
            var desired=enabled?DeviceState.Active:DeviceState.Disabled;
            EndpointSwitch.Confirm(()=>device.State==desired,()=>AudioPolicy.Enable(id,enabled),token);
        },stop.Token);

    void Refresh(bool verify=false)
    {
        long now=Environment.TickCount64;
        for(int pass=0;pass<2;pass++)
        for(int i=0;i<13;i++)
        {
            var request=layout[i];
            if(request.Enabled!=(pass==0))continue;
            var old=ports[i];
            bool enable=bridge!=null&&request.Enabled;
            if(pending[i] is {IsCompleted:false})
            {
                var stage=Volatile.Read(ref stages[i])??"";
                if(old!=null&&stage!=old.Stage){ports[i]=old with {Stage=stage};generation++;}
                continue;
            }
            if(pending[i]==null && bridge==null)continue;
            if(now<retry[i] && old!=null && old.Name==request.Name && requestedState[i]==enable)continue;
            if(!verify&&old is {Busy:false,Error:""}&&old.Enabled==enable&&old.Name==request.Name&&
                units[i]?.Lifetime.IsCompleted==false)continue;
            try
            {
                if(units[i] is {Lifetime.IsCompleted:true} dead&&pending[i]==null)
                {
                    dead.Dispose();units[i]=null;
                }
                if(units[i]==null)
                {
                    started[i]=Environment.TickCount64;
                    var unit=units[i]=backend.Create(i,request.Name);
                    int index=i;
                    ports[i]=new(request.Key,"",request.Name,Wanted:enable,Busy:true);
                    stages[i]="";
                    pending[i]=Task.Factory.StartNew(()=>Attach(unit,index,request.Name,request.Enabled,stop.Token),
                        CancellationToken.None,TaskCreationOptions.LongRunning,TaskScheduler.Default);
                    generation++;
                    continue;
                }
                // Renaming a connected endpoint must not unbind or clear its ring.
                if(!verify && pending[i]==null && old is {Busy:false,Error:"",Id.Length:>0}
                    && old.Enabled==enable && old.Name!=request.Name)
                {
                    if(now<renameRetry[i])continue;
                    try {
                        AudioPolicy.Rename(old.Id,request.Name);
                        renameRetry[i]=0;
                        ports[i]=old with {Name=request.Name};
                        generation++;
                    } catch(Exception e) {
                        renameRetry[i]=now+5000;
                        Log("rename "+request.Key+": "+e.Message);
                    }
                    continue;
                }
                var id=old!.Id;
                bool confirmed=pending[i]!=null&&old.Stage=="confirm"&&requestedState[i]==enable;
                if(pending[i] is {} task)
                {
                    pending[i]=null;
                    id=task.GetAwaiter().GetResult();
                }
                if(old.Name!=request.Name || (!confirmed && (old.Id.Length==0 || failures[i]>0))){
                    ports[i]=old=old with {Id=id};
                    using var current=devices.GetDevice(id);
                    if(current.FriendlyName!=request.Name)AudioPolicy.Rename(id,request.Name);
                }
                var unitNow=units[i]!;
                if(!confirmed)
                {
                    // A single in-flight task per port. Late results must match the latest intent.
                    bridge?.Bind(unitNow,i,false);
                    bridge?.Clear(i);
                    requestedState[i]=enable;
                    stages[i]="confirm";
                    ports[i]=new(request.Key,id,request.Name,Wanted:enable,Busy:true,Stage:"confirm");
                    pending[i]=Confirm(id,enable);
                    guardUntil=Environment.TickCount64+2500;
                    generation++;
                    continue;
                }
                // Mic mirrors are already sourced from WASAPI. Their USB return
                // path has no mixer reader. Keep serving the endpoint itself.
                bridge?.Bind(unitNow,i,enable);
                guardUntil=Environment.TickCount64+2500;
                ports[i]=new(request.Key,id,request.Name,Enabled:enable,Wanted:enable);
                if(started[i]!=0){FlowLog.Host.Write("endpoint","ready",request.Key,unitNow.BusId,ms:Environment.TickCount64-started[i]);started[i]=0;}
                if(failures[i]>0)FlowLog.Host.Write("connect","recovered",device:request.Key);
                failures[i]=0;
                generation++;
            }
            catch(Exception ex)
            {
                // A policy failure must not discard a healthy USB transport.
                bool reusable=old is {Id.Length:>0} && units[i] is {Lifetime.IsCompleted:false};
                if(!reusable){units[i]?.Dispose();units[i]=null;}
                requestedState[i]=enable;
                FlowLog.Host.Write("connect","failed",ex.Message,request.Key,ex.HResult);
                bool again=++failures[i]<=2&&ex is not TimeoutException;
                retry[i]=again?Environment.TickCount64+3000:long.MaxValue;
                ports[i]=new(request.Key,reusable?old!.Id:"",request.Name,ex.Message+(again?"，稍后重试":""),Stage:again?"backoff":"failed",Retryable:!again,Wanted:enable);
                generation++;
            }
        }
        if(Environment.TickCount64<guardUntil)
        {
            var current=ports.OfType<PortStatus>().ToArray();
            try{
                AudioPolicy.RestoreBatch(devices,DataFlow.Render,render,current);
                AudioPolicy.RestoreBatch(devices,DataFlow.Capture,capture,current,microphones.VirtualTarget);
            }catch(COMException ex){Log(ex.Message);}
        }
    }

    HostReply Release(DefaultRequest? exitMonitor=null)
    {
        if(bridge==null)return new(Environment.ProcessId,generation);
        var errors=new List<string>();
        if(!prepareOnly)
        {
            microphones.Restore(devices,errors);
            if(exitMonitor==null) speakers.Restore(devices,errors);
            else
            {
                try
                {
                    speakers.FinishOutput(Snapshot.Scan().Devices,exitMonitor,
                        ()=>AudioPolicy.Defaults(devices,DataFlow.Render),AudioPolicy.SetDefault,errors);
                }
                catch(Exception ex)
                {
                    errors.Add("退出时设置默认输出 · "+ex.Message);
                    speakers.Restore(devices,errors);
                }
            }
        }
        defaultError="";
        for(int i=0;i<units.Length;i++)if(units[i] is {} u)bridge.Bind(u,i,false);
        FlowLog.Host.Write("pcm","release",$"backend={backend.Capability} refs={bridge.References}");
        bridge.Dispose();bridge=null;
        timeEndPeriod(1);
        Refresh();
        int count=0;
        var outstanding=new HashSet<int>();
        for(int i=0;i<13;i++)if(ports[i] is {Id.Length:>0})outstanding.Add(i);
        long deadline=Environment.TickCount64+4500;
        var sent=new HashSet<int>();
        do
        {
            foreach(var i in outstanding.ToArray())
            {
                if(pending[i]!=null)continue;
                var p=ports[i]!;
                try
                {
                    using var d=devices.GetDevice(p.Id);
                    if(d.State==DeviceState.Disabled)
                    {
                        count++;
                        outstanding.Remove(i);
                        ports[i]=p with {Enabled=false,Busy=false,Stage=""};
                    }
                    else if(d.State==DeviceState.Active&&sent.Add(i))AudioPolicy.Enable(p.Id,false);
                }
                catch(COMException){sent.Remove(i);}
            }
            if(outstanding.Count==0)break;
            if(pending.Any(t=>t is {IsCompleted:true}))Refresh();
            Thread.Sleep(35);
        }while(Environment.TickCount64<deadline);
        foreach(int i in outstanding)errors.Add(ports[i]!.Name+" · 未确认禁用");
        if(errors.Count>0)Log(string.Join(" / ",errors));
        generation++;
        return new(Environment.ProcessId,generation,ports.OfType<PortStatus>().ToArray(),count,string.Join(" / ",errors));
    }
    // Share a short-lived snapshot between concurrent attach workers. Only strings
    // cross threads. Never reuse an MMDevice or an enumerator on another worker.
    sealed record Endpoint(string Id,string Name);
    sealed class EndpointScan
    {
        long next;
        readonly Dictionary<int,Endpoint> devices=new();
        public Endpoint? Find(MMDeviceEnumerator enumerator,DataFlow flow,int index)
        {
            lock(devices)
            {
                if(Environment.TickCount64>=next)
                {
                    devices.Clear();
                    foreach(var d in enumerator.EnumerateAudioEndPoints(flow,DeviceState.Active|DeviceState.Disabled))
                    using(d)
                    {
                        var model=d.DeviceFriendlyName;
                        if(!model.StartsWith("FD Mixer ",StringComparison.OrdinalIgnoreCase))continue;
                        for(int i=flow==DataFlow.Render?0:8;i<(flow==DataFlow.Render?8:13);i++)
                            if(model.StartsWith(UsbIdentity.Model(i)+" ",StringComparison.OrdinalIgnoreCase))
                            {
                                devices[i]=new(d.ID,d.FriendlyName);
                                break;
                            }
                    }
                    next=Environment.TickCount64+45;
                }
                return devices.GetValueOrDefault(index);
            }
        }
    }
    readonly EndpointScan playback=new(),recording=new();
    static readonly bool trace=Environment.GetEnvironmentVariable("FD_STARTUP_TRACE")=="1";

    static void Trace(int index,string stage)
    {
        if(trace)FlowLog.Host.Write(stage,"trace",device:(index+1).ToString("D2"));
    }
    Process StartImport(IUsbPort unit,int index,CancellationToken token)
    {
        imports.BeforeImport(index);
        attaching.Wait(token);
        try{
            token.ThrowIfCancellationRequested();
            unit.Start();
            imports.Remember(unit,index);
            token.ThrowIfCancellationRequested();
            var info=new ProcessStartInfo(Usbip,$"-t {unit.Port} attach --once --receive-mode low-latency -r 127.0.0.1 -b {unit.BusId}")
                {UseShellExecute=false,CreateNoWindow=true,WindowStyle=ProcessWindowStyle.Hidden};
            Volatile.Write(ref stages[index],"connect");
            Trace(index,"attach");
            var child=Process.Start(info)??throw new IOException("无法启动 USBip");
            child.WaitForExit(80);
            return child;
        }finally{attaching.Release();}
    }

    string Attach(IUsbPort unit,int index,string name,bool enabled,CancellationToken token)
    {
        token.ThrowIfCancellationRequested();
        if(!File.Exists(Usbip))throw new InvalidOperationException("缺少 USBip 传输驱动");
        using var enumerator=new MMDeviceEnumerator();
        var flow=index<8?DataFlow.Render:DataFlow.Capture;
        // The Windows endpoint ID is derived from the stable USB serial. A device
        // from a previous process may still be leaving the PnP tree. Never send
        // application audio to it or register a second copy while it is present.
        var scan=index<8?playback:recording;
        Trace(index,"waiting");
        var release=Stopwatch.StartNew();
        bool warned=false;
        while(scan.Find(enumerator,flow,index)!=null)
        {
            Volatile.Write(ref stages[index],"release");
            if(release.ElapsedMilliseconds>DriverLimitMs)throw new IOException("旧音频端点尚未释放");
            if(!warned && release.ElapsedMilliseconds>=3000){
                warned=true;
                FlowLog.Host.Write("release","pending",name,unit.BusId,ms:release.ElapsedMilliseconds);
            }
            if(token.WaitHandle.WaitOne(release.ElapsedMilliseconds<2000?60:180))token.ThrowIfCancellationRequested();
        }
        // Give active rows and mixes the first slots in the driver's queue.
        // No dependency on a different device completing its handshake.
        if(!enabled && token.WaitHandle.WaitOne(250))token.ThrowIfCancellationRequested();
        token.ThrowIfCancellationRequested();
        FlowLog.Host.Write("release","clear",name,unit.BusId,ms:release.ElapsedMilliseconds);
        // Limit launch bursts, not outstanding driver requests. A busy controller
        // can complete every queued attach in one batch after a long stall.
        var wait=Stopwatch.StartNew();
        using var child=StartImport(unit,index,token);
        bool reported=false;
        while(!child.WaitForExit(150))
        {
            if(token.IsCancellationRequested)
            {
                // Only this invocation's transient client, never another USBip connection.
                try {if(!child.HasExited)child.Kill();}catch(InvalidOperationException){}
                token.ThrowIfCancellationRequested();
            }
            if(!reported && wait.ElapsedMilliseconds>=3000){
                reported=true;
                FlowLog.Host.Write("attach","pending",name,unit.BusId,ms:wait.ElapsedMilliseconds);
            }
            // Never issue another attach for this device while this invocation is still pending.
            if(wait.ElapsedMilliseconds>DriverLimitMs)
            {
                try {if(!child.HasExited)child.Kill();}catch(InvalidOperationException){}
                throw new TimeoutException("USBip 等待 Windows 设备枚举超时，请检查驱动");
            }
        }
        if(child.ExitCode!=0)throw new IOException($"USBip 连接失败 ({child.ExitCode})，请检查驱动与权限");
        FlowLog.Host.Write("attach","connected",name,unit.BusId,ms:wait.ElapsedMilliseconds);
        Trace(index,"connected");
        Volatile.Write(ref stages[index],"enumerate");
        var enumeration=Stopwatch.StartNew();
        while(enumeration.ElapsedMilliseconds<20000)
        {
            token.ThrowIfCancellationRequested();
            if(unit.Lifetime.IsCompleted)throw new IOException("USB 音频连接中断 "+unit.Failure);
            if(scan.Find(enumerator,flow,index) is {} found)
            {
                // Rename on the control thread once the endpoint id is retained.
                // Refresh guards both default-device roles for 2.5 s after
                // publication, so no fixed stabilization sleep is needed here.
                FlowLog.Host.Write("enumerate","found",name,unit.BusId,ms:enumeration.ElapsedMilliseconds);
                Trace(index,"enumerated");
                return found.Id;
            }
            if(token.WaitHandle.WaitOne(50))token.ThrowIfCancellationRequested();
        }
        throw new IOException("Windows 未能枚举 "+name+"，请检查 USB 音频驱动");
    }
}
