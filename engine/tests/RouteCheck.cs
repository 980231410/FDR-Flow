using FDMixer;
using System.Diagnostics;
using NAudio.CoreAudioApi;
internal static class RouteCheck
{
    // Read-only check. Never starts the mixer, changes roles or touches the recovery file.
    public static void Inspect(string name)
    {
        using var policy=new PlaybackPolicy();
        using var e=new MMDeviceEnumerator();
        var pids=new HashSet<uint>();
        foreach(var p in Process.GetProcessesByName(Path.GetFileNameWithoutExtension(name)))
        using(p)
        {
            uint pid=(uint)p.Id;
            pids.Add(pid);
            var path=PlaybackPolicy.ProcessImage(pid);
            var id=PlaybackPolicy.Identity(pid);
            Console.Write($"{pid} path={path!=null} appId={id??"-"}");
            for(int role=0;role<2;role++)
            {
                try {Console.Write($" r{role}=[{policy.Read(pid,role)}]");}
                catch(Exception ex){Console.Write($" r{role}=0x{ex.HResult:X8}");}
            }
            Console.WriteLine();
        }
        foreach(var dev in e.EnumerateAudioEndPoints(DataFlow.Render,DeviceState.Active))
        using(dev)
        {
            var list=dev.AudioSessionManager.Sessions;
            for(int i=0;i<list.Count;i++)
            {
                using var ctl=list[i];
                uint pid=ctl.GetProcessID;
                if(!pids.Contains(pid))continue;
                Console.WriteLine($"{dev.FriendlyName} pid={pid} {ctl.State} meter={ctl.AudioMeterInformation.MasterPeakValue:F5} fallback={PlaybackPolicy.SessionImage(ctl.GetSessionIdentifier,name)!=null}");
            }
        }
    }
    // Explicit opt-in only. One named, currently audible desktop client on its
    // system default output. Do not take over other sessions or change defaults.
    public static void LiveMedia(uint pid,string name)
    {
        using var policy=new PlaybackPolicy();
        using var e=new MMDeviceEnumerator();
        var path=PlaybackPolicy.ProcessImage(pid);
        if(path==null||!string.Equals(Path.GetFileName(path),name,StringComparison.OrdinalIgnoreCase)||
           PlaybackPolicy.Identity(pid)!=null)throw new Exception("Process identity mismatch");
        var before=policy.ReadPair([pid]);
        if(before.Console!=""||before.Multimedia!=""||
           Enumerable.Range(0,2).Any(i=>PlaybackPolicy.Stored(path,i)?.Device!=null))
            throw new Exception("Client already has a pinned output");
        var outputs=AudioPolicy.Defaults(e,DataFlow.Render);
        var inputs=AudioPolicy.Defaults(e,DataFlow.Capture);
        string physical=outputs[Role.Multimedia];
        if(!Snapshot.Scan().Devices.Any(x=>x.Id==physical&&!x.Input&&!x.Virtual))throw new Exception("Not on physical output");
        using var device=e.GetDevice(physical);
        var sessions=device.AudioSessionManager.Sessions;
        using var original=Enumerable.Range(0,sessions.Count).Select(i=>sessions[i]).First(c=>c.GetProcessID==pid);
        if(!SpinWait.SpinUntil(()=>original.AudioMeterInformation.MasterPeakValue>.00001,2500))
            throw new Exception("Client is silent, no changes made");
        var volume=original.SimpleAudioVolume.Volume;
        bool muted=original.SimpleAudioVolume.Mute;
        var state=new MixerState{WindowsOutput="",WindowsInput="",Monitor=physical,Listen="personal",
            RuleEdits={{name.ToLowerInvariant(),"media"}}};
        foreach(var channel in state.Speakers)channel.Enabled=channel.Id=="media";
        foreach(var mix in state.Mixes)mix.Enabled=mix.Id=="personal";
        bool received=false;
        using(var engine=new Engine(state,onlyPid:pid))
        {
            var clock=Stopwatch.StartNew();
            while(clock.ElapsedMilliseconds<10000)
            {
                Thread.Sleep(60);
                var id=engine.Endpoints.FirstOrDefault(x=>x.Key=="speaker:media"&&x.Enabled)?.Id;
                if(string.IsNullOrEmpty(id))continue;
                var levels=engine.Levels();
                if(!engine.Snapshot.Apps.Any(a=>a.Pid==pid&&a.Device==id&&a.Audible)||
                   levels.Peaks[2]<=.00001||levels.Peaks[8]<=.00001||levels.LatencyMs[13]<0)continue;
                var actual=policy.ReadPair([pid]);
                if(!actual.Console.Contains(id)||!actual.Multimedia.Contains(id))continue;
                received=true;
                Console.WriteLine($"Media + Personal + monitor reached after {clock.ElapsedMilliseconds} ms, peak={levels.Peaks[2]:F4}, monitor path active");
                Thread.Sleep(2600);
                Console.WriteLine("Actual sessions: "+string.Join(", ",engine.Snapshot.Apps.Select(a=>(a.Device==id?"Media":"other")+" audible="+a.Audible)));
                Console.WriteLine($"Old output meter={original.AudioMeterInformation.MasterPeakValue:F6}, errors={string.Join("/",engine.Errors)}");
                received &= original.AudioMeterInformation.MasterPeakValue<.00001 && !engine.Errors.Any(x=>x.Contains(name,StringComparison.OrdinalIgnoreCase));
                break;
            }
            if(!received)Console.WriteLine("Routing incomplete: "+string.Join("/",engine.Errors));
        }
        var after=policy.ReadPair([pid]);
        if(after!=before)throw new Exception("Playback roles not restored");
        if(!outputs.SequenceEqual(AudioPolicy.Defaults(e,DataFlow.Render))||
           !inputs.SequenceEqual(AudioPolicy.Defaults(e,DataFlow.Capture)))throw new Exception("Default changed");
        Console.WriteLine("Original roles restored, default playback and recording devices unchanged.");
        using var again=e.GetDevice(physical);
        bool audible=SpinWait.SpinUntil(()=>{
            var list=again.AudioSessionManager.Sessions;
            for(int i=0;i<list.Count;i++)
            {
                using var ctl=list[i];
                if(ctl.GetProcessID!=pid||ctl.AudioMeterInformation.MasterPeakValue<=.00001)continue;
                if(ctl.SimpleAudioVolume.Volume!=volume||ctl.SimpleAudioVolume.Mute!=muted)throw new Exception("Volume mismatch");
                return true;
            }
            return false;
        },4000);
        Console.WriteLine("Original endpoint audible again at original gain: "+audible);
        if(!received||!audible)throw new Exception("No end-to-end confirmation");
    }
    const string SoundApp="FD.TestSignal.exe";
    public static Process Spawn(string mode,string name=SoundApp)
    {
        var target=Path.Combine(AppContext.BaseDirectory,name);
        if(!File.Exists(target))File.Copy(Environment.ProcessPath!,target);
        // A packaged test runner can pass its app identity to its children.
        // Desktop activation lets Windows assign a distinct identity to this test player.
        if(PlaybackPolicy.Identity((uint)Environment.ProcessId)==null)
            return Process.Start(new ProcessStartInfo(target,mode){UseShellExecute=false,CreateNoWindow=true})!;
        if(!File.Exists(Path.Combine(AppContext.BaseDirectory,"coreclr.dll")))
            throw new InvalidOperationException("Run a self-contained test build when the test runner has a package identity.");
        var existing=Process.GetProcessesByName(Path.GetFileNameWithoutExtension(name)).Select(x=>x.Id).ToHashSet();
        dynamic shell=Activator.CreateInstance(Type.GetTypeFromProgID("Shell.Application")!)!;
        dynamic desktop=shell.Windows().FindWindowSW(0,0,8,out int handle,1);
        desktop.Document.Application.ShellExecute(target,mode,AppContext.BaseDirectory,"open",0);
        Process? signal=null;
        if(!SpinWait.SpinUntil(()=>{
            signal=Process.GetProcessesByName(Path.GetFileNameWithoutExtension(name))
                .FirstOrDefault(x=>!existing.Contains(x.Id)&&x.MainModule?.FileName==target);
            return signal!=null;
        },8000))throw new Exception("Test player unavailable");
        return signal!;
    }
    public static void Play()
    {
        string id="";
        AudioPort? sink=null;
        var clock=Stopwatch.StartNew();
        var signal=Enumerable.Range(0,960).Select(i=>(float)(.00008*Math.Sin(i/2*Math.PI/240))).ToArray();
        using var e=new MMDeviceEnumerator();
        try{
            while(clock.Elapsed.TotalSeconds<490)
            {
                using var device=e.GetDefaultAudioEndpoint(DataFlow.Render,Role.Multimedia);
                if(id!=device.ID||sink?.Stopped==true)
                {
                    // Follow endpoint changes in the same way as a shared-mode multimedia client.
                    id=device.ID;sink?.Dispose();sink=AudioPort.Open("o:"+id);
                }
                for(int j=0;j<10;j++){sink!.Buffer.Write(signal);Thread.Sleep(10);}
            }
        }
        finally{sink?.Dispose();}
    }
    public static void Probe(bool gameOnly=false)
    {
        using var e=new MMDeviceEnumerator();
        var defaults=AudioPolicy.Defaults(e,DataFlow.Render);
        var captureDefaults=AudioPolicy.Defaults(e,DataFlow.Capture);
        using var policy=new PlaybackPolicy();
        using var child=Spawn("--route-sound");
        uint pid=(uint)child.Id;
        Console.WriteLine("Distinct application identities: "+(PlaybackPolicy.Identity(pid)==null));
        if(PlaybackPolicy.Identity(pid)!=null){child.Kill();throw new Exception("Test player inherited a package identity");}
        Thread.Sleep(850);
        var before=Enumerable.Range(0,2).Select(i=>policy.Read(pid,i)).ToArray();

        string path=Path.Combine(AppContext.BaseDirectory,SoundApp);
        try
        {
            using var physical=e.GetDevice(defaults[Role.Multimedia]);
            var sessions=physical.AudioSessionManager.Sessions;
            using var ctl=Enumerable.Range(0,sessions.Count).Select(i=>sessions[i]).First(c=>c.GetProcessID==pid);
            var vol=ctl.SimpleAudioVolume;
            float gain=vol.Volume;
            bool mute=vol.Mute;
            void Verify()
            {
                if(!AudioPolicy.Defaults(e,DataFlow.Capture).SequenceEqual(captureDefaults))throw new Exception("Default input changed");
                if(vol.Volume!=gain||vol.Mute!=mute)throw new Exception("Volume changed");
                if(!AudioPolicy.Defaults(e,DataFlow.Render).SequenceEqual(defaults))throw new Exception("Default changed "+string.Join(",",defaults)+" to "+string.Join(",",AudioPolicy.Defaults(e,DataFlow.Render)));
            }
            MixerState Target(string channel)=>new(){Listen="off",WindowsOutput="",Fallback="media",RuleEdits={{Path.GetFileName(path).ToLowerInvariant(),channel}}};
            var engine=new Engine(Target("game"),onlyPid:pid);
            using(engine)
            {
                void Arrives(int i)
                {
                    var watch=Stopwatch.StartNew();long next=0,readyAt=0;
                    if(!SpinWait.SpinUntil(()=>{
                        if(watch.ElapsedMilliseconds>=next){
                            next+=3000;
                            Console.WriteLine("Policy: "+policy.Read(pid,0)+" / "+policy.Read(pid,1)+" · Actual: "+string.Join(",",engine.Snapshot.Apps.Select(x=>x.Device)));
                            Console.WriteLine(string.Join(" ",engine.Endpoints.Select(x=>x.Name+"="+(x.Busy?"...":x.Error!=""?x.Error:x.Enabled.ToString())))+" · "+string.Join(",",engine.Snapshot.Apps.Select(x=>x.Name))+" · "+string.Join("/",engine.Errors));
                        }
                        if(engine.Endpoints.Any(x=>x.Enabled&&x.Key==EndpointHub.Key(i))){
                            if(readyAt==0)readyAt=watch.ElapsedMilliseconds+1;
                            if(watch.ElapsedMilliseconds-readyAt>15000)throw new Exception("Timed out after destination became available");
                        }
                        return engine.Levels().Peaks[i]>.000005&&engine.Levels().Peaks[8]>.000005;
                    },330000))
                        throw new Exception($"No signal on {i} · {string.Join(" / ",engine.Errors)} "+string.Join(",",engine.Endpoints.Select(a=>a.Name)));
                    var port=engine.Endpoints.Single(x=>x.Key==EndpointHub.Key(i));
                    Console.WriteLine($"Destination {port.Id}");
                    // First PCM can arrive between the two Windows role updates.
                    if(!SpinWait.SpinUntil(()=>Enumerable.Range(0,2).All(r=>policy.Read(pid,r).Contains(port.Id))&&
                            engine.Snapshot.Apps.Any(a=>a.Pid==pid&&a.Device==port.Id),5000))
                        throw new Exception("Role mismatch "+policy.Read(pid,0)+" / "+policy.Read(pid,1)+" "+string.Join(",",engine.Snapshot.Apps.Select(a=>a.Device))+" "+string.Join("/",engine.Errors));
                    Thread.Sleep(1150);
                    if(ctl.AudioMeterInformation.MasterPeakValue>0)throw new Exception("Physical leak");
                    Verify();
                    Console.WriteLine($"pass · {port.Name} -> Personal, original meter zero, unchanged volume {gain}, mute {mute} and defaults");
                }
                if(!SpinWait.SpinUntil(()=>engine.Endpoints.Any(x=>x.Key=="speaker:game"&&x.Enabled),330000))throw new Exception("No Game endpoint");
                Arrives(0);
                if(gameOnly)
                {
                    var observed=engine.Snapshot.Apps.First(x=>x.Pid==pid);
                    if(!string.Equals(PlaybackPolicy.RouteImage(observed,[observed],null),path,StringComparison.OrdinalIgnoreCase))throw new Exception("No fallback identity");
                    Console.WriteLine("pass · session identity works without process path access");
                    var muted=Target("game");
                    muted.Speakers[0].Mute=true;
                    engine.Update(muted);
                    Thread.Sleep(1400);
                    if(engine.Levels().Peaks[8]>.000005 || ctl.AudioMeterInformation.MasterPeakValue>0)
                        throw new Exception("Game mute failed");
                    Console.WriteLine("pass · Game mute leaves original endpoint and Personal silent");
                    Verify();
                    engine.Update(Target("media"));
                    Arrives(2);
                }
                else
                {
                var direct=Target("smart");direct.Priority=[physical.ID];
                engine.Update(direct);
                if(!SpinWait.SpinUntil(()=>Enumerable.Range(0,2).All(r=>policy.Read(pid,r).Contains(physical.ID))&&
                    engine.Snapshot.Apps.Any(a=>a.Pid==pid&&a.Device==physical.ID&&a.Audible),7000))
                    throw new Exception("Direct route not audible on physical device");
                Thread.Sleep(1100);
                if(engine.Levels().Peaks[8]>.000005||engine.Levels().Peaks[0]>.000005)throw new Exception("Direct audio still in mix");
                Verify();
                Console.WriteLine("pass · unassigned app bypasses Personal and plays directly on physical device");
                if(engine.Snapshot.Devices.FirstOrDefault(d=>!d.Input&&!d.Virtual&&d.Id!=physical.ID) is {} alternate)
                {
                    engine.Update(new MixerState{Listen="off",Monitor=physical.ID,Fallback="smart",Priority=[alternate.Id,physical.ID]});
                    if(!SpinWait.SpinUntil(()=>Enumerable.Range(0,2).All(r=>policy.Read(pid,r).Contains(alternate.Id))&&
                        engine.Snapshot.Apps.Any(a=>a.Pid==pid&&a.Device==alternate.Id&&a.Audible),8000))
                        throw new Exception("Direct route failed to follow priority");
                    Verify();
                    Console.WriteLine("pass · direct output follows priority independently of Windows and monitor defaults");
                }
                engine.Update(Target("chat"));Arrives(1);
                engine.Update(Target("aux1"));Arrives(2);
                if(!SpinWait.SpinUntil(()=>engine.Endpoints.Count(p=>p.Id!="")==13,120000))throw new Exception("Not all devices created");
                if(engine.Endpoints.Count(p=>p.Enabled)!=6)throw new Exception("Default layout count");
                Console.WriteLine("pass · 13 devices, 6 active");
                var ids=engine.Endpoints.Select(p=>p.Id).ToArray();
                var all=Target("media");
                foreach(var x in all.Speakers){x.Enabled=true;if(x.Mic)x.Device="test-"+x.Id;}
                foreach(var x in all.Mixes)x.Enabled=true;
                engine.Update(all);
                if(!SpinWait.SpinUntil(()=>engine.Endpoints.Count(p=>p.Enabled)==13,12000))throw new Exception("Not all devices activated");
                var actual=Snapshot.Scan().Devices.Where(x=>ids.Contains(x.Id)).ToArray();
                if(actual.Count(x=>x.Input)!=5||actual.Count(x=>!x.Input)!=8)throw new Exception("Wrong topology");
                Verify();
                using(var mic=AudioPort.Open("m:"+ids[8]))
                {
                    var pcm=new float[960];
                    if(!SpinWait.SpinUntil(()=>{mic.Buffer.AddTo(pcm);return pcm.Max()>.000005;},4000))throw new Exception("No signal on Windows recording endpoint");
                    if(!SpinWait.SpinUntil(()=>engine.Levels().LatencyMs[8]>=0,3000))throw new Exception("No latency on Personal");
                    var latencies=engine.Levels().LatencyMs;
                    if(latencies[2]<=0||latencies[13]!=-1||latencies[9]!=-1)throw new Exception("Unexpected latency path");
                    Console.WriteLine($"pass · Media {latencies[2]} ms plus Personal {latencies[8]} ms, no monitor or unused Stream");
                }
                engine.Update(Target("media"));
                if(!SpinWait.SpinUntil(()=>engine.Endpoints.Count(p=>p.Enabled)==6&&engine.Endpoints.Select(p=>p.Id).SequenceEqual(ids),12000))
                    throw new Exception("Unstable IDs");
                Verify();
                Console.WriteLine("pass · 8 playback + 5 recording, live PCM on Personal Mix, stable IDs through 6/13/6 state changes");
                ClosedApplication(engine.Endpoints[0].Id,physical.ID);
                }
            }
            if(!Enumerable.Range(0,2).All(i=>policy.Read(pid,i)==before[i]))throw new Exception("Restore failed");
            Verify();
            if(engine.DisabledOnExit!=13)throw new Exception("Disabled only "+engine.DisabledOnExit);
            Console.WriteLine("pass · 13 endpoints verified disabled before mixer exit");
            if(Snapshot.Scan().Devices.Any(d=>d.Name.Contains("(FD Mixer ")))throw new Exception("Endpoint still enabled");
            Console.WriteLine("pass · restored both live playback roles, disabled endpoints and preserved defaults");
        }
        finally
        {
            try { if(!child.HasExited)for(int i=0;i<2;i++)policy.Write(pid,i,before[i]); }
            finally{if(!child.HasExited)child.Kill();}
        }
    }
    static void ClosedApplication(string id,string physical)
    {
        const string name="FD.PinnedSignal.exe";
        var path=Path.Combine(AppContext.BaseDirectory,name);
        var previous=StateStore.Folder;
        StateStore.Folder=Path.Combine(previous,"pinned");
        using var policy=new PlaybackPolicy();
        using var child=Spawn("--route-sound",name);
        Process? again=null;
        uint pid=(uint)child.Id;
        Thread.Sleep(500);
        // The pinned test executable is reserved exclusively for this test.
        string[] before=["",""];
        try
        {
            if(PlaybackPolicy.Identity(pid)!=null)throw new Exception("Pinned player inherited a package identity");
            for(int i=0;i<2;i++)policy.Write(pid,i,"");
            var target=new MixerState{RuleEdits={{name.ToLowerInvariant(),"game"}}};
            var state=EndpointHub.Effective(target,[new("speaker:game",id,"Game",Enabled:true)]);
            var scan=Snapshot.Scan() with {Apps=[new Session(pid,name,physical)]};
            for(int i=0;i<2;i++)policy.Write(pid,i,physical);
            var saved=Enumerable.Range(0,2).Select(i=>policy.Read(pid,i)).ToArray();
            var persisted=Enumerable.Range(0,2).Select(i=>PlaybackPolicy.Stored(path,i)).ToArray();
            if(persisted.Any(p=>p?.Device==null))throw new Exception("Cannot identify prior endpoint preference");
            policy.Reconcile(scan,state,[]);
            if(!policy.Read(pid,1).Contains(id))throw new Exception("Failed reroute");
            child.Kill();child.WaitForExit();policy.Restore([]);
            if(!policy.Pending)throw new Exception("Missing recovery journal");
            if(!Enumerable.Range(0,2).All(i=>PlaybackPolicy.Stored(path,i)==persisted[i]))throw new Exception("Stored preference was not restored");
            again=Spawn("--route-sound",name);pid=(uint)again.Id;
            Thread.Sleep(400);
            using var recovery=new PlaybackPolicy();
            recovery.Restore([]);
            if(!Enumerable.Range(0,2).All(i=>recovery.Read(pid,i)==saved[i]))throw new Exception("Delayed restore failed");
            Console.WriteLine("pass · restored closed app preferences and rechecked cached route on next startup");
        }
        finally
        {
            StateStore.Folder=previous;
            if(child.HasExited&&again==null){again=Spawn("--route-sound",name);pid=(uint)again.Id;Thread.Sleep(400);}
            try{
                if(PlaybackPolicy.Identity(pid)!=null)throw new Exception("Unexpected test player identity");
                for(int i=0;i<2;i++)policy.Write(pid,i,before[i]);
                Thread.Sleep(300);
                if(!Enumerable.Range(0,2).All(i=>policy.Read(pid,i)==before[i]))throw new Exception("Test preference cleanup failed");
            }
            finally{if(!child.HasExited)child.Kill();if(again?.HasExited==false)again.Kill();again?.Dispose();}
        }
    }
}
