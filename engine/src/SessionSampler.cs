using NAudio.CoreAudioApi;
using NAudio.CoreAudioApi.Interfaces;
using System.Diagnostics;
using System.Collections.Concurrent;

namespace FDMixer;

internal sealed class SessionSampler(uint? onlyPid) : IDisposable
{
    // A stalled endpoint must not delay other endpoints, card expiry, or the control thread.
    readonly Dictionary<string,Reader> readers=[];
    MMDeviceEnumerator? enumerator;
    MMDeviceNotificationClient? notifications;
    int changed=1;
    long propertyRefresh;
    void PropertyChanged(object? sender,EventArgs e)=>
        Interlocked.CompareExchange(ref propertyRefresh,Environment.TickCount64+100,0);
    public bool Dirty {
        get {
            long at=Volatile.Read(ref propertyRefresh);
            return Volatile.Read(ref changed)!=0 || (at!=0 && Environment.TickCount64>=at);
        }
    }
    public int Interval=>notifications==null?400:3000;
    void Changed(object? sender,EventArgs e)=>Interlocked.Exchange(ref changed,1);
    internal static long Discoveries,Faults;
    internal static readonly bool Legacy=Environment.GetEnvironmentVariable("FDR_SESSION_POLL")=="1";
    readonly Dictionary<(uint Pid,string Device),long> lastSignal=[];
    public PlaybackHistory History {get;}=new();
    public void Dispose()
    {
        notifications?.Dispose();
        enumerator?.Dispose();
        foreach(var reader in readers.Values)reader.Cancel();
        Task.WaitAll(readers.Values.Select(r=>r.Done).ToArray(),750);
        readers.Clear();
    }

    static Session Describe(Process process,uint pid,string device)
    {
        var exe=process.ProcessName+".exe";
        var path=PlaybackPolicy.ProcessImage(pid);
        var known=AppRouting.Predict(exe,path);
        string label=known.Label, hint=known.Category;
        if(hint=="" || hint=="game" && label.Equals(process.ProcessName,StringComparison.OrdinalIgnoreCase))
        {
            try
            {
                path??="";
                var product=path==""?null:FileVersionInfo.GetVersionInfo(path).ProductName?.Trim();
                if(product?.Length is >0 and <=65 && !product.Contains("Microsoft® Windows") && !product.Contains("Electron") && !product.Contains("Unity Player"))
                    label=product;
                if(exe.Equals("Client-Win64-Shipping.exe",StringComparison.OrdinalIgnoreCase)&&
                    (path.Contains("Wuthering Waves",StringComparison.OrdinalIgnoreCase)||path.Contains("WutheringWaves",StringComparison.OrdinalIgnoreCase)))label="鸣潮";
                if(path.Contains(@"\steamapps\common\",StringComparison.OrdinalIgnoreCase) &&
                    !path.Contains("wallpaper_engine",StringComparison.OrdinalIgnoreCase)) hint="game";
                if(exe.Equals("javaw.exe",StringComparison.OrdinalIgnoreCase) && path.Contains("minecraft",StringComparison.OrdinalIgnoreCase))
                    (label,hint)=("Minecraft","game");
                if(exe.Equals("browser.exe",StringComparison.OrdinalIgnoreCase) && path.Contains("Yandex",StringComparison.OrdinalIgnoreCase))
                    (label,hint)=("Yandex","browser");
            }
            catch(Exception e) when(e is System.ComponentModel.Win32Exception or InvalidOperationException or IOException or UnauthorizedAccessException){ }
        }
        return new(pid,exe,device,label,hint,SessionPath:string.IsNullOrEmpty(path)?null:path,ApplicationId:PlaybackPolicy.Identity(pid));
    }

    sealed class Reader(string id,uint? onlyPid)
    {
        public volatile Session[] Apps=[];
        public long Updated;
        public readonly ConcurrentDictionary<uint,(Session Info,long When)> Hits=new();
        readonly AutoResetEvent wake=new(false);
        volatile bool stop;
        int dirty=1;
        public Task Done {get;private set;}=Task.CompletedTask;
        public void Start()=>Done=Task.Factory.StartNew(Poll,TaskCreationOptions.LongRunning);
        public void Cancel(){stop=true;Notify();}
        public void Notify()
        {
            Interlocked.Exchange(ref dirty,1);
            try{wake.Set();}catch(ObjectDisposedException){}
        }
        readonly ConcurrentQueue<AudioSessionControl> created=new();
        void Created(object sender,AudioSessionControl session)
        {
            created.Enqueue(session);
            Notify();
        }
        void Drain(){while(created.TryDequeue(out var c))c.Dispose();}
        readonly Dictionary<string,(AudioSessionControl Control,Session Info)> meters=[];
        readonly Dictionary<uint,(long Start,Session Info)> cache=[];
        void Discover(AudioSessionManager manager)
        {
            Interlocked.Increment(ref Discoveries);
            manager.RefreshSessions();
            var list=manager.Sessions;
            var seen=new HashSet<string>();
            for(int i=0;i<list.Count&&!stop;i++)
            {
                AudioSessionControl? ctl=null;
                try
                {
                    ctl=list[i];
                    uint pid=ctl.GetProcessID;
                    if(onlyPid.HasValue&&pid!=onlyPid||pid==0||pid==Environment.ProcessId||
                        ctl.State==AudioSessionState.AudioSessionStateExpired)continue;
                    string key=ctl.GetSessionInstanceIdentifier;
                    if(!seen.Add(key)||meters.ContainsKey(key))continue;
                    using var p=Process.GetProcessById((int)pid);
                    long start=0;
                    try{start=p.StartTime.Ticks;}catch(System.ComponentModel.Win32Exception){}
                    if(start==0||!cache.TryGetValue(pid,out var cached)||cached.Start!=start)
                    {
                        if(p.ProcessName is "audiodg" or "SteelSeriesSonar" or "FD Mixer" or "FDR Flow" or "FlowUI")continue;
                        var info=Describe(p,pid,id);
                        try{if(info.SessionPath==null)info=info with {SessionPath=PlaybackPolicy.SessionImage(ctl.GetSessionIdentifier,info.Name)};}
                        catch(Exception e) when(e is not OutOfMemoryException){}
                        cached=cache[pid]=(start,info);
                    }
                    meters.Add(key,(ctl,cached.Info));ctl=null;
                }
                catch(Exception e) when(e is not OutOfMemoryException){}
                finally{ctl?.Dispose();}
            }
            foreach(var key in meters.Keys.Where(k=>!seen.Contains(k)).ToArray())
            {
                meters[key].Control.Dispose();meters.Remove(key);
            }
            foreach(var key in cache.Keys.Where(pid=>!meters.Values.Any(m=>m.Info.Pid==pid)).ToArray())cache.Remove(key);
        }
        void Poll()
        {
            var active=new List<Session>();
            try
            {
                while(!stop)
                {
                    try
                    {
                        using var e=new MMDeviceEnumerator();
                        using var device=e.GetDevice(id);
                        var manager=device.AudioSessionManager;
                        bool subscribed=false;
                        try
                        {
                            if(!Legacy)try{manager.OnSessionCreated+=Created;subscribed=true;}
                            catch(Exception error) when(error is not OutOfMemoryException){}
                            long next=0;
                            int delay=32;
                            while(!stop)
                            {
                                long now=Environment.TickCount64;
                                if(Interlocked.Exchange(ref dirty,0)!=0||now>=next)
                                {
                                    Drain();
                                    Discover(manager);
                                    next=now+(subscribed?2000:130);
                                }
                                active.Clear();
                                foreach(var (ctl,info) in meters.Values)
                                {
                                    if(ctl.State!=AudioSessionState.AudioSessionStateActive)continue;
                                    if(!active.Contains(info))active.Add(info);
                                    if(ctl.AudioMeterInformation.MasterPeakValue>.00001f)
                                        Hits[info.Pid]=(info,Environment.TickCount64);
                                }
                                if(!active.SequenceEqual(Apps))Apps=active.ToArray();
                                Interlocked.Exchange(ref Updated,Environment.TickCount64);
                                delay=active.Count>0?32:Math.Min(130,delay+32);
                                if(!stop)wake.WaitOne(delay);
                            }
                        }
                        finally
                        {
                            if(subscribed)manager.OnSessionCreated-=Created;
                            Drain();
                            foreach(var m in meters.Values)m.Control.Dispose();
                            meters.Clear();cache.Clear();
                        }
                    }
                    catch(Exception error) when(error is not OutOfMemoryException)
                    {
                        Interlocked.Increment(ref Faults);
                        Apps=[];
                        if(!stop)wake.WaitOne(250);
                    }
                }
            }
            finally{wake.Dispose();}
        }
    }

    public Snapshot Refresh()
    {
        if(enumerator==null&&!Legacy)
        {
            try
            {
                enumerator=new();
                notifications=enumerator.CreateNotificationClient(false);
                notifications.DeviceStateChanged+=Changed;
                notifications.DeviceAdded+=Changed;
                notifications.DeviceRemoved+=Changed;
                notifications.DefaultDeviceChanged+=Changed;
                notifications.PropertyValueChanged+=PropertyChanged;
            }
            catch(Exception e) when(e is not OutOfMemoryException){notifications?.Dispose();notifications=null;}
        }
        bool refresh=Interlocked.Exchange(ref changed,0)!=0;
        refresh|=Interlocked.Exchange(ref propertyRefresh,0)!=0;
        var devices=Snapshot.Scan().Devices;
        var ids=devices.Where(x=>!x.Input).Select(x=>x.Id).ToHashSet();
        foreach(var key in readers.Keys.Where(k=>!ids.Contains(k)).ToArray())
        {
            readers[key].Cancel();
            foreach(var k in lastSignal.Keys.Where(k=>k.Device==key).ToArray())lastSignal.Remove(k);
            readers.Remove(key);
        }
        foreach(string id in ids)
        {
            if(readers.TryGetValue(id,out var existing)){if(refresh)existing.Notify();continue;}
            var reader=readers[id]=new Reader(id,onlyPid);
            reader.Start();
        }
        return new(devices,Applications());
    }
    public Session[] Applications(int freshnessMs=2000)
    {
        long now=Environment.TickCount64;
        if(lastSignal.Count>0)
            foreach(var hit in lastSignal)
                if(now-hit.Value>=350)lastSignal.Remove(hit.Key);
        // One process can keep an old session open alongside the new one.
        // Collapse duplicates only within an endpoint, never across readers.
        return readers.Values.Where(r=>now-Interlocked.Read(ref r.Updated)<freshnessMs)
            .SelectMany(r=>r.Apps)
            .Select(x=>lastSignal.ContainsKey((x.Pid,x.Device)) ? x with {Audible=true} : x).ToArray();
    }
    public void Sample()
    {
        foreach(var reader in readers.Values)
        if(!reader.Hits.IsEmpty)
        foreach(var entry in reader.Hits)
        if(reader.Hits.TryRemove(entry.Key,out var hit))
        {
            lastSignal[(hit.Info.Pid,hit.Info.Device)]=hit.When;
            History.Observe(hit.Info,hit.When);
        }
    }
}
