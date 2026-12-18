using System.Diagnostics;
using System.Runtime.InteropServices;

namespace FDMixer;

internal sealed class Engine : IDisposable
{
    readonly Mixer mixer=new(realtime:true);
    readonly PlaybackPolicy policy=new();
    readonly Thread audio, control;
    readonly Dictionary<string,AudioPort> ports=[];
    readonly Dictionary<string,(Task<AudioPort> Task,long Start)> opening=[];
    readonly Func<string,AudioPort>? openPort;
    int portReady;
    readonly AutoResetEvent wake=new(false);
    volatile bool stopping,stopAudio;
    readonly TaskCompletionSource controlDone=new(TaskCreationOptions.RunContinuationsAsynchronously);
    readonly TaskCompletionSource audioDone=new(TaskCreationOptions.RunContinuationsAsynchronously);
    Task? shutdown;
    static void RunWorker(Action action,TaskCompletionSource done)
    {
        try { action(); done.TrySetResult(); }
        catch(Exception ex){done.TrySetException(ex);}
    }
    public bool RestoreFailed=>shutdownErrors.Count!=0;
    internal sealed record Frame(long Version,MixerState State,Wiring Plan);
    readonly object publish=new();
    volatile Frame frame;
    long rendered;
    readonly List<(AudioPort Port,long After)> retired=[];
    volatile string[] errors=[];
    void Publish(MixerState next,Wiring plan)=>frame=new(frame.Version+1,next,plan);
    void Retire(AudioPort port)=>retired.Add((port,long.MaxValue));
    void Collect()
    {
        long done=Interlocked.Read(ref rendered);
        for(int i=retired.Count-1;i>=0;i--)
            if(done>=retired[i].After)
            {
                var port=retired[i].Port;
                retired.RemoveAt(i);
                port.Dispose();
            }
    }
    volatile MixerState state;
    public volatile Snapshot Snapshot=new([],[]);
    public volatile AppCard[] Cards=[];
    readonly EndpointHub hub;
    readonly uint? onlyPid;
    public PortStatus[] Endpoints=>hub.Status;
    public void Retry(string key)=>hub.Retry(key);
    internal int HostPid=>hub.HostPid;
    public int DisabledOnExit=>hub.DisabledOnExit;
    readonly List<string> shutdownErrors=[];
    public string[] Errors=>errors;
    public Meters Levels()=>mixer.Levels();
    public bool ReadPeaks(float[] destination)=>mixer.ReadPeaks(destination);
    public Engine(MixerState initial, Func<string,AudioPort>? opener=null,uint? onlyPid=null)
    {
        openPort=opener;
        state=initial;
        frame=new(0,initial,new([],[],[]));
        this.onlyPid=onlyPid;
        hub=new(initial);
        audio=new Thread(()=>RunWorker(Render,audioDone)){ Name="FD · DSP", IsBackground=true,Priority=ThreadPriority.AboveNormal };
        control=new Thread(()=>RunWorker(Manage,controlDone)){ Name="FD · WASAPI", IsBackground=true };
        control.Start(); audio.Start();
    }
    // Only topology updates replace the control thread's state. A late device
    // open must retain the newest gain/effects snapshot.
    public void UpdateParameters(MixerState next)
    {
        lock(publish)Publish(next,frame.Plan);
    }
    [Flags] internal enum Change { Parameters=0, Graph=1, Policy=2, Host=4 }
    internal static Change Changes(MixerState a,MixerState b)
    {
        Change flags=Change.Parameters;
        if(a.Buffers.Profile!=b.Buffers.Profile||a.Listen!=b.Listen||a.Buffers.App!=b.Buffers.App||a.Buffers.Mic!=b.Buffers.Mic||
           a.Buffers.Capture!=b.Buffers.Capture||a.Buffers.Recording!=b.Buffers.Recording||
           a.Buffers.Playback!=b.Buffers.Playback||a.Buffers.Monitor!=b.Buffers.Monitor)flags|=Change.Graph;
        if(a.Monitor!=b.Monitor||!a.Priority.SequenceEqual(b.Priority))flags|=Change.Graph|Change.Policy|Change.Host;
        if(a.WindowsInput!=b.WindowsInput||a.WindowsOutput!=b.WindowsOutput||a.DefaultRevision!=b.DefaultRevision||
            a.FastStart!=b.FastStart)flags|=Change.Host;
        if(a.Fallback!=b.Fallback||!a.Rules.SequenceEqual(b.Rules)||a.RuleEdits.Count!=b.RuleEdits.Count||
           a.RuleEdits.Any(p=>!b.RuleEdits.TryGetValue(p.Key,out var v)||v!=p.Value))flags|=Change.Policy;
        for(int i=0;i<8;i++)
        {
            var x=a.Speakers[i];var y=b.Speakers[i];
            if(x.Active!=y.Active||x.Device!=y.Device||x.DeviceName!=y.DeviceName)flags|=Change.Host|Change.Graph|Change.Policy;
            if(x.Sends.Count!=y.Sends.Count||x.Sends.Keys.Any(k=>!y.Sends.ContainsKey(k)))flags|=Change.Graph;
        }
        for(int i=0;i<5;i++)if(a.Mixes[i].Enabled!=b.Mixes[i].Enabled)flags|=Change.Graph|Change.Host;
        return flags;
    }
    public void Update(MixerState next)
    {
        var change=Changes(frame.State,next);
        if((change&(Change.Graph|Change.Policy))==0)
        {
            UpdateParameters(next);
            if(change.HasFlag(Change.Host))hub.Update(next);
            return;
        }
        lock(publish)
        {
            var old=frame.State;
            state=next;
            if(!change.HasFlag(Change.Graph))
            {
                Publish(next,frame.Plan);
                if(change.HasFlag(Change.Host))hub.Update(next);
                wake.Set();
                return;
            }
            // Remove obsolete connections immediately, never attach a new source to an old port.
            bool live(int i)=>next.Speakers[i].Active&&old.Speakers[i].Device==next.Speakers[i].Device;
            var feeds=frame.Plan.Feeds.Where(f=>live(f.Row)&&(f.Row>=6||
                next.Mixes.Any(m=>m.Enabled&&next.Speakers[f.Row].Sends.ContainsKey(m.Id)))).ToArray();
            var outputs=frame.Plan.Outputs.Where(d=>d.Bus>=5?live(d.Bus+1):
                next.Mixes[d.Bus].Enabled&&feeds.Any(f=>next.Speakers[f.Row].Sends.ContainsKey(next.Mixes[d.Bus].Id))&&(!d.IsMonitor||
                (next.Listen==old.Listen&&next.Monitor==old.Monitor&&next.Priority.SequenceEqual(old.Priority)))).ToArray();
            Publish(next,new(feeds,outputs,errors));
        }
        if(change.HasFlag(Change.Host))hub.Update(next);
        wake.Set();
    }
    [DllImport("winmm")] static extern uint timeBeginPeriod(uint ms);
    [DllImport("winmm")] static extern uint timeEndPeriod(uint ms);
    [DllImport("avrt.dll",CharSet=CharSet.Unicode)] static extern IntPtr AvSetMmThreadCharacteristics(string task,ref uint index);
    [DllImport("avrt.dll")] static extern bool AvRevertMmThreadCharacteristics(IntPtr handle);
    [DllImport("kernel32.dll",EntryPoint="CreateWaitableTimerExW")]static extern IntPtr CreateTimer(IntPtr sa,IntPtr name,uint flags,uint access);
    [DllImport("kernel32.dll")]static extern bool SetWaitableTimer(IntPtr timer,ref long due,int period,IntPtr fn,IntPtr arg,bool wake);
    int delayedTicks;
    long peakWake,peakWork;
    static void Peak(ref long counter,long ticks){
        long old=Volatile.Read(ref counter);
        if(ticks>old)Interlocked.Exchange(ref counter,ticks);
    }
    void Render()
    {
        mixer.WarmRender();
        long step=Stopwatch.Frequency/100, next=Stopwatch.GetTimestamp();
        uint taskIndex=0;
        var task=AvSetMmThreadCharacteristics("Pro Audio",ref taskIndex);
        if(task==0)task=AvSetMmThreadCharacteristics("Audio",ref taskIndex);
        if(task==0)FlowLog.Core.Write("audio","mmcss-unavailable");
        timeBeginPeriod(1);
        Frame? prepared=null;
        using var alarm=new AutoResetEvent(false);
        var timer=CreateTimer(0,0,2,0x100002);
        if(timer!=0)alarm.SafeWaitHandle=new Microsoft.Win32.SafeHandles.SafeWaitHandle(timer,true);
        void WaitUntil(long due){
            long left=due-Stopwatch.GetTimestamp();
            if(left<=0)return;
            long interval=-Math.Clamp(left*10000000/Stopwatch.Frequency,1,100000);
            if(timer!=0&&SetWaitableTimer(timer,ref interval,0,0,0,false))alarm.WaitOne();
            else Thread.Sleep(Math.Max(1,(int)(-interval/10000)));
        }
        int catchup=0;
        try
        {
            while(!stopAudio)
            {
                long now=Stopwatch.GetTimestamp();
                var current=prepared??frame;
                var snapshot=current.State;
                var plan=current.Plan;
                if(prepared==null && Mixer.HasNeural(snapshot,plan))
                {
                    long lead=next-step/2;
                    if(now<lead){WaitUntil(lead);continue;}
                    mixer.Transition(plan);
                    mixer.PrepareNeural(snapshot,plan);
                    prepared=current;
                    now=Stopwatch.GetTimestamp();
                }
                if(now<next) {WaitUntil(next); continue;}
                if(now-next>=step)Interlocked.Increment(ref delayedTicks);
                Peak(ref peakWake,now-next);
                AudioTiming.Wake.Add(now-next);
                // Bounded catch-up only with queued source data, output headroom
                // and no outstanding neural work. Never replay a prior frame.
                if(now-next>=step){
                    bool enough=false,room=true;
                    foreach(var f in plan.Feeds)enough|=f.Buffer.BufferedMs>=30;
                    foreach(var d in plan.Outputs)if(d.IsMonitor&&d.Buffer.BufferedMs>=40)room=false;
                    if(catchup<2&&now-next<4*step&&enough&&room&&!Mixer.HasNeural(snapshot,plan)){
                        next+=step;catchup++;
                    }else{next=now+step;catchup=0;}
                }else{next+=step;catchup=0;}
                prepared=null;
                mixer.Transition(plan);
                mixer.Tick(snapshot,plan);
                Peak(ref peakWork,Stopwatch.GetTimestamp()-now);
                Interlocked.Exchange(ref rendered,current.Version);
            }
        }
        finally {
            if(task!=IntPtr.Zero)AvRevertMmThreadCharacteristics(task);
            timeEndPeriod(1);
            mixer.Dispose();
        }
    }
    // Control thread only. Reading counters must never hold a FIFO lock during I/O.
    void Health(){
        long wakeUs=Interlocked.Exchange(ref peakWake,0)*1000000/Stopwatch.Frequency;
        long workUs=Interlocked.Exchange(ref peakWork,0)*1000000/Stopwatch.Frequency;
        if(wakeUs>=5000||workUs>=5000)FlowLog.Core.Write("audio","dsp",$"wakeUs={wakeUs} workUs={workUs}");
        for(int j=0;j<hub.Rings.Length;j++){
            var message=hub.Rings[j].PollHealth();
            if(message!=null)FlowLog.Core.Write("audio","transport",message,EndpointHub.Key(j));
        }
        foreach(var d in frame.Plan.Outputs){
            if(!d.IsMonitor||d.Buffer is not AudioRing r)continue;
            long late=Interlocked.Exchange(ref r.CallbackLate,0),missing=Interlocked.Exchange(ref r.MissingSamples,0);
            long gap=Interlocked.Exchange(ref r.CallbackGapMs,0);
            if(late+missing!=0)FlowLog.Core.Write("audio","monitor",$"late={late} missingSamples={missing} queuedMs={r.BufferedMs} reserveMs={r.ReserveMs} playbackMs={r.PlaybackMs} droppedTotal={r.DroppedSamples} callbackGapMs={gap} paddingSamples={r.PaddingSamples}");
        }
    }
    void Manage()
    {
        long rescan=0,nextCards=0,watchdog=0,report=Environment.TickCount64+1000;
        PortStatus[]? synced=null;
        using var sampler=new SessionSampler(onlyPid);
        MixerState? previous=null;
        MixerState current=state;
        try
        {
            while(!stopping)
            {
                try
                {
                    if(Environment.TickCount64>=report){
                        report=Environment.TickCount64+1000;
                        Health();
                        int missed=Interlocked.Exchange(ref delayedTicks,0);
                        if(missed>0)FlowLog.Core.Write("render","late","ticks="+missed);
                    }
                    Collect();
                    var s=state;
                    long now=Environment.TickCount64;
                    var change=previous==null?Change.Graph|Change.Policy:previous!=s?Changes(previous,s):Change.Parameters;
                    bool route=change.HasFlag(Change.Policy)||synced!=Endpoints||now>=rescan;
                    bool update=Interlocked.Exchange(ref portReady,0)!=0||change.HasFlag(Change.Graph);
                    if(previous!=s||synced!=Endpoints)
                    {
                        if(synced!=Endpoints){rescan=0;update=true;}
                        synced=Endpoints;
                        current=EndpointHub.Effective(s,synced);
                    }
                    if(now>=rescan||sampler.Dirty)
                    {
                        route=true;
                        var latest=sampler.Refresh();
                        update|=!Snapshot.Devices.SequenceEqual(latest.Devices);
                        Snapshot=latest;
                        rescan=now+sampler.Interval;
                    }
                    if(now>=watchdog)
                    {
                        watchdog=now+400;
                        update|=opening.Count>0||ports.Values.Any(p=>p.Stopped||p.RequestedRestart!=0)||graphErrors.Length>0;
                        route|=routingErrors.Length!=0||initialRouteDeadline>now-400;
                    }
                    sampler.Sample();
                    if(update || route || now>=nextCards)
                    {
                        var apps=sampler.Applications();
                        if(!Snapshot.Apps.SequenceEqual(apps)){
                            Snapshot=Snapshot with {Apps=apps};
                            route=true;
                        }
                        var visible=sampler.History.Visible(current,now,policy);
                        if(!Cards.SequenceEqual(visible))Cards=visible;
                        nextCards=now+75;
                    }
                    if(route)Reconcile(current,Snapshot);
                    if(update)Wire(current,Snapshot,s);
                    if(route||update)
                    {
                        var err=hub.DefaultError;
                        var hadErrors=errors.Length!=0;
                        errors=[..graphErrors,..routingErrors,..(err.Length==0?Array.Empty<string>():new[]{err})];
                        if(errors.Length!=0)FlowLog.Core.Write("routing","failed",string.Join(" / ",errors));
                        else if(hadErrors)FlowLog.Core.Write("routing","recovered");
                    }
                    previous=s;
                }
                catch(Exception e){errors=[e.GetBaseException().Message];}
                wake.WaitOne(32);
            }
        }
        finally {
            try
            {
                policy.Restore(shutdownErrors);
                if(shutdownErrors.Count!=0)
                {
                    shutdownErrors.Clear();
                    policy.Restore(shutdownErrors);
                }
            }
            catch(Exception e){shutdownErrors.Add("恢复应用输出 · "+e.Message);}
            stopAudio=true;
            policy.Dispose();
            foreach(var item in opening.Values) _=ReleaseWhenReady(item.Task);
        }
    }
    // A device can remain enumerated while its driver blocks inside GetMixFormat.
    // Never wait for a driver on the session sampler thread or queue repeated opens for it.
    async Task<AudioPort> OpenAsync(string key,int target,bool retryLow,int mode)
    {
        try
        {
            return await Task.Run(()=>{
                AudioPort port;
                try
                {
                    port=openPort!=null ? openPort(key) :
                        AudioPort.Open(key,target!=0?target:Math.Abs(mode),retryLow,mode<0);
                }
                catch(Exception ex) when(openPort==null&&key[0]=='p'&&mode<0&&(target==5||target==0)&&
                    ex is COMException or ArgumentException or InvalidOperationException)
                {
                    // A rejected low-latency request must not strand the monitor.
                    // Standard shared mode keeps the device floor until reconnect.
                    port=AudioPort.Open(key,10,false,true);
                }
                port.RequestMode=mode;
                return port;
            }).ConfigureAwait(false);
        }
        finally { Interlocked.Exchange(ref portReady,1); }
    }
    static async Task ReleaseWhenReady(Task<AudioPort> pending)
    {
        try { (await pending.ConfigureAwait(false)).Dispose(); }
        catch(Exception ex) { Debug.WriteLine(ex); }
    }
    long initialRouteDeadline;
    string[] routingErrors=[],graphErrors=[];
    void Reconcile(MixerState s,Snapshot scan)
    {
        List<string> issues=[];
        var portsNow=Endpoints;
        if(initialRouteDeadline==0&&portsNow.Any(x=>x.Enabled))initialRouteDeadline=Environment.TickCount64+700;
        if(initialRouteDeadline!=0&&Environment.TickCount64<initialRouteDeadline&&
            (portsNow.Length!=13||portsNow.Any(x=>x.Busy)))return;
        try {policy.Reconcile(scan,s,issues);}
        catch(Exception ex){issues.Add("应用重定向 · "+ex.Message);}
        routingErrors=issues.ToArray();
    }
    void Wire(MixerState s,Snapshot scan,MixerState requested)
    {
        var buffers=s.Buffers;
        for(int i=0;i<13;i++)
            hub.Rings[i].SetQueue(i<8?buffers.InputMode:buffers.Recording.Mode(20));
        List<Feed> feeds=[];
        List<Destination> sinks=[];
        HashSet<string> needed=[];
        List<string> errors=[];
        errors.AddRange(Endpoints.Where(x=>x.Error!="").Select(x=>x.Name+" · "+x.Error));
        AudioRing? Get(string key,string label)
        {
            if(!needed.Add(key)) {errors.Add(label+" · 端点重复");return null;}
            try
            {
                int mode=key[0] switch {'m'=>buffers.Capture.Mode(10),'p'=>buffers.PlaybackMode,_=>0};
                int target=0;
                bool retryLow=false;
                if(ports.TryGetValue(key,out var old) && (old.Stopped||old.RequestedRestart!=0||old.RequestMode!=mode))
                {
                    if(old.RequestMode==mode && mode<0)
                    {
                        target=old.RequestedRestart;
                        retryLow=old.CanRetryLow;
                    }
                    ports.Remove(key);
                    Retire(old);
                }
                if(!ports.TryGetValue(key,out var p))
                {
                    if(!opening.TryGetValue(key,out var pending))
                    {
                        opening[key]=(OpenAsync(key,target,retryLow,mode),Environment.TickCount64);
                        return null;
                    }
                    if(!pending.Task.IsCompleted)
                    {
                        if(Environment.TickCount64-pending.Start>=3000)
                            errors.Add(label+" · 音频设备未响应，请检查连接或切换设备");
                        return null;
                    }
                    opening.Remove(key);
                    ports[key]=p=pending.Task.GetAwaiter().GetResult();
                }
                if(p.RequestMode!=mode)
                {
                    // A device was still opening when its setting changed.
                    ports.Remove(key);
                    p.Dispose();
                    Interlocked.Exchange(ref portReady,1);
                    return null;
                }
                p.Buffer.SetQueue(key[0] switch {
                    'm'=>buffers.Mic.Mode(10),'p'=>buffers.MonitorMode,_=>buffers.Recording.Mode(20)
                });
                return p.Buffer;
            }
            catch(Exception e) { errors.Add(label+" · "+e.GetBaseException().Message);return null; }
        }
        bool Online(string id,bool input)=>scan.Devices.Any(d=>d.Id==id && d.Input==input && d.Virtual!=input);
        bool[] live=new bool[5];
        for(int i=0;i<8;i++)
        {
            var speaker=s.Speakers[i];
            if(!speaker.Active) continue;
            bool wanted=false;
            for(int j=0;j<5;j++)
                if(s.Mixes[j].Enabled && speaker.Sends.ContainsKey(s.Mixes[j].Id)) live[j]=wanted=true;
            if(!wanted && !(speaker.Mic && speaker.Endpoint!="")) continue;

            if(speaker.Mic)
            {
                if(Online(speaker.Device,true))
                {
                    if(Get("m:"+speaker.Device,speaker.DeviceName) is {} mic) feeds.Add(new(i,mic));
                }
                else errors.Add(speaker.DeviceName+" · 已断开");
                if(speaker.Endpoint!="" && Online(speaker.Endpoint,false) && Get("o:"+speaker.Endpoint,speaker.Id) is {} mirror)
                    sinks.Add(new(i-1,mirror));
            }
            else
            {
                if(speaker.Endpoint!="")
                {
                    if(!Online(speaker.Endpoint,false)) errors.Add(speaker.Id+" · 虚拟扬声器已断开");
                    else feeds.Add(new(i,hub.Rings[i]));
                }
            }
        }
        var device=s.Output(scan.Devices);
        for(int j=0;j<5;j++)
        {
            var mix=s.Mixes[j];
            if(!live[j]) continue;
            if(mix.Endpoint!="")
            {
                if(!scan.Devices.Any(d=>d.Id==mix.Endpoint&&d.Input&&d.Virtual)) errors.Add(mix.Id+" · 虚拟输出已断开");
                else sinks.Add(new(j,hub.Rings[j+8]));
            }
            if(s.Listen!=mix.Id) continue;
            if(device==null) errors.Add("监听设备已断开");
            else if(Get("p:"+device.Id,device.Name) is {} monitor) sinks.Add(new(j,monitor,true));
        }

        foreach(string key in opening.Keys.Where(k=>!needed.Contains(k)).ToArray())
        {
            var pending=opening[key];opening.Remove(key);
            _=ReleaseWhenReady(pending.Task);
        }
        foreach(string key in ports.Keys.Where(k=>!needed.Contains(k)).ToArray())
        {
            var p=ports[key];ports.Remove(key);Retire(p);
        }
        lock(publish)
        {
            if(state!=requested||stopping)return;
            graphErrors=errors.ToArray();
            Publish(frame.State,new(feeds.ToArray(),sinks.ToArray(),graphErrors));
            for(int i=0;i<retired.Count;i++)
                if(retired[i].After==long.MaxValue)retired[i]=(retired[i].Port,frame.Version);
        }
    }
    public Task StopAsync()
    {
        lock(publish)return shutdown??=Task.Run(FinishAsync);
    }
    public void Dispose()=>StopAsync().WaitAsync(TimeSpan.FromSeconds(25)).GetAwaiter().GetResult();

    async Task FinishAsync()
    {
        stopping=true;
        wake.Set();
        try {await controlDone.Task;}
        catch(Exception ex){shutdownErrors.Add("控制线程 · "+ex.Message);}
        finally {stopAudio=true;}
        try {await audioDone.Task;}
        catch(Exception ex){shutdownErrors.Add("混音线程 · "+ex.Message);}
        wake.Dispose();
        // No live audio reader may reference a port after this point.
        foreach(var port in ports.Values.Concat(retired.Select(x=>x.Port)))
            try {port.Dispose();}catch(Exception ex){shutdownErrors.Add("关闭音频端口 · "+ex.Message);}
        await hub.StopAsync();
        shutdownErrors.AddRange(hub.ShutdownErrors);
        if(shutdownErrors.Count!=0)FlowLog.Core.Write("restore","failed",string.Join(" / ",shutdownErrors));
    }
}
