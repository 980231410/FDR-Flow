using FDMixer;
using System.Diagnostics;

internal static class Tests
{
    static int count;
    static void Check(bool ok,string name)
    {
        if(!ok) throw new Exception("FAIL "+name);
        Console.WriteLine("pass · "+name);count++;
    }
    [STAThread]
    static void Main(string[] args)
    {
        if(args.SequenceEqual(["--host"])){IpcCheck.Ui();return;}
        if(args.SequenceEqual(["--modes"])){VoiceModesCheck.Bench();return;}
        if(args.Length==2&&args[0]=="--fault-mode"){VoiceModesCheck.Fault(args[1]);return;}
        if(args.Length==0 || args.Contains("--ipc")) {
            const string listing="""
                Imported USB devices
                ====================
                Port 16: device in use
                  unknown vendor : unknown product (ffff:fd0d)
                    -> usbip://127.0.0.1:53001/7-AABBCCDDEEFF00112233
                Port 01: device in use
                  unknown vendor : unknown product (ffff:fd01)
                    -> usbip://192.168.0.1:53001/7-AABBCCDDEEFF00112233
                """;
            var imports=UsbImports.Parse(listing);
            Check(imports.Count==1&&imports[16]==new UsbImports.Lease(13,53001,"7-AABBCCDDEEFF00112233"),"USB/IP controller slot independent of logical device");
            Check(UsbImports.Parse(listing.Replace("fd0d","fd0e")).Count==0 &&
                  UsbImports.Parse(listing.Replace("7-AABB","7-BB")).Count==0,"USB/IP reject wrong product or incomplete identity");
            Check(imports[16]!=imports[16] with {Tcp=53002} && imports[16]!=imports[16] with {Bus="7-00112233445566778899"},"USB/IP reused slot does not match previous lease");
            Check(UsbImports.StopArgs(imports[16])=="-d -t 53001 attach -r 127.0.0.1 -b 7-AABBCCDDEEFF00112233 --stop","cancel only matching USB/IP retry");
            Check(!UsbImports.Valid(imports[16] with {Bus="--stop-all"})&&!UsbImports.Valid(imports[16] with {Tcp=0}),"reject malformed saved import");
            Check(UsbImports.StoppedCount("debug: 1 request(s) stopped")==1&&UsbImports.StoppedCount("debug: 0 request(s) stopped")==0&&UsbImports.StoppedCount("")==-1,"missing cancellation evidence preserves lease");
            int attempts=0;
            Check(UsbipProbe.WaitReady(()=>++attempts==2)&&attempts==2 && !UsbipProbe.WaitReady(()=>false,0),"USB/IP delayed availability and timeout");
            IpcCheck.Run();
            Check(true,"Slint IPC and legacy profile migration");
            if(args.Contains("--ipc"))return;
        }
        // Match the engine's MTA worker for Core Audio.
        Task.Run(()=>RunAudioChecks(args)).WaitAsync(TimeSpan.FromSeconds(740)).GetAwaiter().GetResult();
    }
    static Mutex? AcquireDeviceTestLock(string[] args)
    {
        if(!args.Any(a=>a is "--live-media-probe" or "--game-probe" or "--route-probe" or "--playback" or "--isolation" or "--windows-defaults"
             or "--reopen" or "--fast-start" or "--all-ports" or "--usb" or "--wasapi" or "--monitor-silence" or "--native-silence" or "--native-reopen"))return null;
        var gate=new Mutex(true,@"Local\"+Program.Identity,out bool first);
        if(first)return gate;
        gate.Dispose();
        throw new InvalidOperationException("请先从托盘退出 FD Mixer 和 FDR Flow，再测试真实设备。");
    }
    static void RunAudioChecks(string[] args)
    {
        // Keep manual hardware tests from commandeering another mixer's host.
        // The child signal generator does not own a host connection.
        using var gate=AcquireDeviceTestLock(args);
        StateStore.Folder=Path.Combine(AppContext.BaseDirectory,"FD-test-"+Guid.NewGuid().ToString("N"));
        if(args.Length is 2 or 3&&args[0]=="--voice"){VoiceCheck.Run(args[1],args.Length==3?args[2]:"quality");return;}
        if(args.Length==2&&args[0]=="--inspect-route"){RouteCheck.Inspect(args[1]);return;}
        if(args.Contains("--route-sound")){RouteCheck.Play();return;}
        if(args.Length==3&&args[0]=="--live-media-probe"){RouteCheck.LiveMedia(uint.Parse(args[1]),args[2]);return;}
        if(args.Contains("--game-probe")){RouteCheck.Probe(true);return;}
        if(args.Contains("--route-probe")||args.Contains("--playback")||args.Contains("--isolation")){RouteCheck.Probe();return;}
        if(args.Contains("--windows-defaults")){DefaultCheck.Run();return;}
        if(args.Contains("--reopen")){HostCheck.Reopen();return;}
        if(args.Contains("--fast-start")){HostCheck.FastStart();return;}
        if(args.Length==3&&args[0]=="--pcm-child"){BridgeInteropCheck.Child(args[1],args[2]);return;}
        if(args.Contains("--pcm-offline")){BridgeInteropCheck.Run();return;}
        if(args.Contains("--usb-offline")){UsbTransportCheck.Run(1000).GetAwaiter().GetResult();return;}
        if(args.Contains("--usb-fallback")){Check(!new UsbPortFactory("rust").Native,"managed fallback");return;}
        if(args.Contains("--perf")){PerformanceCheck.Run(Check);return;}
        if(args.Contains("--session-perf")){PerformanceCheck.Sessions();return;}
        if(args.Contains("--all-ports")){UsbCheck.All();return;}
        if(args.Contains("--usb")){UsbCheck.Run();return;}
        if(args.Contains("--native-reopen")){MonitorOutputCheck.Reopen();return;}
        if(args.Contains("--native-silence")){MonitorOutputCheck.Silence();return;}
        if(args.Contains("--monitor-silence")){AdaptiveCheck.Monitor();return;}
        if(args.Contains("--inventory")){Console.WriteLine($"Inventory · {AppInventory.Scan().Length} applications");return;}
        using(var main=new AudioBridge())
        using(var remote=new AudioBridge(main.Name))
        {
            const string prefix=@"Local\FD.PCM.";
            Check(main.Name.StartsWith(prefix,StringComparison.Ordinal)&&Guid.TryParseExact(main.Name[prefix.Length..],"N",out _),"host accepts bridge name across versions");
            main.Rings[8].SetQueue(30);
            float[] packet=new float[960];Array.Fill(packet,.33f);
            float[] capture=new float[960];
            for(int j=0;j<3;j++){main.Rings[8].Write(packet);remote.Rings[8].AddTo(capture);}
            Check(capture.All(v=>v==0)&&main.Rings[8].BufferedMs==30,"recording queue primes to 30 ms");
            main.Rings[8].Write(packet);remote.Rings[8].AddTo(capture);
            Check(capture.SequenceEqual(packet),"shared mic transport");
            Check(main.Rings[8].ReadPosition==960&&main.Rings[8].BufferedMs==30,"shared reader retains 30 ms");
            main.Rings[8].Write(packet);
            Check(main.Rings[8].BufferedMs==40,"shared queue reports reserve plus next frame");
            main.Rings[8].Clear();
            Check(main.Rings[8].BufferedMs==0,"discarded audio not counted in latency");
            Array.Clear(capture);
            remote.Rings[0].Write(packet);main.Rings[1].AddTo(capture);
            Check(capture.All(x=>x==0),"separate USB queues");
            for(int j=0;j<30;j++)remote.Rings[0].Write(packet);
            Check(main.Rings[0].BufferedMs==250,"shared queue bounded at 250 ms");
            main.Rings[0].AddTo(capture);
            Check(capture.SequenceEqual(packet)&&main.Rings[0].BufferedMs==10,"overflow preserves continuous audio and trims excess");
            Array.Clear(capture);
            for(int j=0;j<4;j++)remote.Rings[0].Write(packet);
            main.Rings[0].AddTo(capture);
            Check(capture.SequenceEqual(packet),"transport recovers without stale audio");
        }
        SchedulingCheck.Run(Check);
        LifecycleCheck.Run(Check);
        ContinuityCheck.Run(Check);
        LaneIsolationCheck.Run(Check);
        PlaybackCheck.Run(Check);
        ProfileCheck.Run(Check);
        JournalCheck.Run(Check);
        MonitorOutputCheck.Run(Check);
        AdaptiveCheck.Run(Check);
        PerformanceCheck.Run(Check);
        var s=new MixerState();
        Check(s.CloseToTray&&s.FastStart&&s.WindowsOutput=="monitor"&&s.WindowsInput==""&&s.Monitor=="smart","first run tray, fast start and Smart Switch");
        Check(s.Speakers.All(x=>!x.Fx&&!x.Eq&&!x.Ai&&!x.Echo&&!x.Gate&&!x.Auto&&x.Strength==75&&x.Threshold==-36),"first run voice effects, manual -36 dB, strength 75%");
        Check(s.Mixes.Length==5 && s.Speakers.Length==8 && s.Speakers.Count(x=>x.Active)==4 &&
          s.Mixes.Count(x=>x.Enabled)==2 && s.Speakers.Take(6).All(x=>x.Sends.ContainsKey("personal")),"defaults");
        Check(s.Fallback=="monitor" && s.Route("unknown-app-qwerty.exe")==new Assignment("monitor","fallback"),"unmatched apps default to direct output");
        var follow=new MixerState {Monitor="headphones",Fallback="monitor",Priority=["speaker"],WindowsOutput="monitor"};
        Device[] physicalTest=[new("headphones","耳机",false,false,false),new("speaker","音箱",false,false,true),new("game","Game",false,true,false)];
        Check(follow.DirectOutput(follow.Resolve("unknown-app-qwerty.exe"),physicalTest)=="headphones"&&follow.EffectiveWindowsOutput=="headphones","unmatched and Windows follow monitor");
        follow.Monitor="smart";follow.Fallback="physical:headphones";follow.Normalize();
        Check(follow.DirectOutput(follow.Resolve("unknown-app-qwerty.exe"),physicalTest)=="headphones"&&follow.EffectiveWindowsOutput=="smart","fixed physical independently of monitoring");
        Check(follow.DirectOutput("physical:game",physicalTest)=="speaker"&&follow.DirectOutput("physical:missing",physicalTest)=="speaker","disconnected or virtual direct destination uses smart physical");
        var monitors=new MixerState{Fallback="media"};
        Check(new[]{"OBS64.exe","obs-browser-page.exe","Streamlabs Desktop.exe","LiveHime.exe","PRISMLiveStudio.exe","reaper.exe","vMix64.exe","KwaiLive.exe","Studio One.exe","SteelSeriesSonar.exe","VoicemodDesktop.exe"}.All(name=>
            monitors.Route(name)==new Assignment("smart","builtin")&&AppRouting.IsMonitoringApp(name)),"monitoring presets use physical output independently of fallback");
        monitors.RuleEdits["obs64.exe"]="chat";
        monitors.RuleEdits["spotify.exe"]="smart";
        monitors.Normalize();
        Check(monitors.Resolve("OBS64.exe")=="chat"&&monitors.Resolve("Spotify.exe")=="smart"&&!AppRouting.IsMonitoringApp("Spotify.exe"),"manual routing independent of warning exceptions");
        Check(s.Route("CLOUDMUSIC.exe")==new Assignment("media","builtin")&&s.Resolve("Spotify.exe")=="media" && s.Resolve("QQMusic.exe")=="media","recognized media badge distinct from fallback");
        Check(s.Resolve("Tabbit Browser.exe")=="browser"&&s.Resolve("WebCord.exe")=="chat"&&s.Resolve("Dolphin.exe")=="game"&&s.Resolve("Listen1.exe")=="media","extended catalog");
        Check(s.Resolve("weixin.exe")=="chat"&&s.Resolve("WeMeetApp.exe")=="chat"&&s.Resolve("DiscordCanary.exe")=="chat"&&s.Resolve("ms-teams.exe")=="chat","communication presets");
        Check(s.Resolve("msedge.exe")=="browser"&&s.Resolve("360se.exe")=="browser"&&s.Resolve("Firefox.exe")=="browser","browser presets");
        Check(s.Resolve("cs2.exe")=="game" && s.Resolve("YuanShen.exe")=="game" && s.Resolve("Stardew Valley.exe")=="game"&&s.Resolve("javaw.exe")=="monitor",
            $"{AppRouting.AppNames} executable aliases, {AppRouting.GameNames} game signatures");
        Check(Enumerable.Range(0,13).Count(i=>EndpointHub.Requested(s,i))==6,"six active by default");
        var sys=new MixerState();
        Program.Command(sys,["--endpoint","speaker","game","off"]);
        Check(!EndpointHub.Requested(sys,0),"endpoint follows row");
        Program.Command(sys,["--device","speaker","game","on"]);
        var bound=EndpointHub.Effective(sys,[new("speaker:game","play3","Game",Enabled:true)]);
        Check(bound.Speakers[0].Endpoint=="play3"&&bound.Mixes[1].Endpoint==""&&bound.Mixes[1].Enabled,"only ready channels receive endpoint ids");
        sys.RuleEdits["spotify.exe"]="chat";
        Check(sys.Resolve("Spotify.exe")=="chat","builtin rule edits");
        Check(bound.Route("Spotify.exe","play3").Target=="media","existing endpoint cannot mask rule");
        bound.RuleEdits["spotify.exe"]="browser";
        Check(bound.Route("Spotify.exe","play3").Target=="browser","drag override wins over bound endpoint");
        using(var policy=new PlaybackPolicy())
        {
            Check(PlaybackPolicy.ProcessImage((uint)Environment.ProcessId)==Environment.ProcessPath,"limited query resolves executable");
            const string gameExe="Client-Win64-Shipping.exe";
            Check(PlaybackPolicy.SessionImage(@"{endpoint}|D:\Games\鸣潮\Client-Win64-Shipping.exe%b123",gameExe)==@"D:\Games\鸣潮\Client-Win64-Shipping.exe","Core Audio game session path fallback");
            Check(PlaybackPolicy.SessionImage(@"{endpoint}|D:\Games\Client-Win64-Shipping.exe.old%b123",gameExe)==null,"reject misleading session path");
            var old=new Session(42,"player.exe","physical",Audible:true);
            var target=old with {Device="game"};
            bool Warns(Session[] sessions,string? destination,long time)=>policy.RouteMismatch(42,sessions,destination,time);
            Check(Enumerable.Range(0,8).Any(i=>Warns([old,target with {Audible=false}],"game",400*i)), "silent target cannot hide a bypassing game");
            Check(!Enumerable.Range(0,12).Any(i=>Warns([old with {Name="OBS64.exe"}],"game",400*i)),
                "OBS monitoring can remain on another device without triggering mismatch");
            Check(!Enumerable.Range(0,12).Any(i=>Warns([old,target],"game",400*i)),
                "old session before destination does not trigger a warning");
            Check(!Enumerable.Range(0,12).Any(i=>Warns([target,old],"game",5000+400*i)),
                "destination before old session does not trigger a warning");
            Check(!Enumerable.Range(0,12).Any(i=>Warns([old with {Audible=false}],"game",10000+400*i)),
                "a silent session cannot trigger a route warning");
            Check(!Enumerable.Range(0,6).Any(i=>Warns([old],"game",15000+400*i))&&Warns([old],"game",17400),
                "continuous playback outside target still warns after 2400 ms");
            Check(!Warns([old],"chat",17500)&&!Warns([old],"chat",22000)&&!Warns([old],null,22100),
                "retarget, observation gaps and disabled routes reset the warning");
        }
        var h=new PlaybackHistory();
        h.Observe(new(10,"Discord.exe","a"),100);
        h.Observe(new(12,"discord.exe","b"),200);
        Check(h.Visible(s,5199).Single().Target=="chat"&&h.Visible(s,5200).Length==0,"same executable collapsed and 5000 ms expiry");
        h.Observe(new(1,"other-xx.exe",""),0);h.Observe(new(1,"other-xx.exe",""),4900);
        s.RuleEdits["other-xx.exe"]="game";
        Check(h.Visible(s,5100).Single().Target=="game"&&h.Visible(s,9900).Length==0,"resumed app retains badge and manual assignment");
        s.RuleEdits.Clear();
        Check(s.Speakers[6].Enabled && !s.Speakers[6].Active && !s.Speakers[7].Enabled,"mic needs explicit selection");
        s.Speakers[6].Device="chosen";
        Check(s.Speakers[6].Active,"mic enabled");
        s.Fallback="media";s.Rules=[new("*chrome*.exe","browser"),new("*.exe","chat")];s.RuleEdits["chrome.exe"]="game";
        Check(s.Resolve("chrome.exe")=="game" && s.Resolve("chrome_beta.exe")=="browser" && s.Resolve("x.exe")=="chat" && s.Resolve("x")=="smart","app precedence");
        Program.Command(s,["--device","speaker","game","off"]);
        Program.Command(s,["--device","mix","personal","off"]);
        Check(s.Resolve("chrome.exe")=="smart"&&s.Listen=="stream","device command fallback");
        Device a=new("a","A",false,false,true),b=new("b","B",false,false,false),c=new("c","C",false,true,true);
        s.Priority=["c","b","a"];
        Check(s.Output([a,b,c])==b && s.Output([a,c])==a && s.Output([a,b,c])==b && s.Output([c])==null,"smart switch hotplug and virtual exclusion");
        var direct=new MixerState{Monitor="a",Priority=["c","b","a"],Fallback="smart",WindowsInput="mix:personal",WindowsOutput="smart"};
        direct.Normalize();
        Check(direct.Output([a,b,c])==a&&Snapshot.SmartOutput([a,b,c],direct.Priority)==b&&
            Snapshot.SmartOutput([a,c],direct.Priority)==a&&Snapshot.SmartOutput([c],direct.Priority)==null,"smart output independent from fixed monitoring");
        Check(direct.Route("unknown-qwerty.exe")==new Assignment("smart","fallback")&&direct.Resolve("chrome.exe")=="browser","direct fallback does not override a recognized app");
        direct.RuleEdits["chrome.exe"]="unassigned";
        direct.RuleEdits["unknown-qwerty.exe"]="chat";
        Check(direct.Resolve("chrome.exe")=="smart"&&direct.Resolve("unknown-qwerty.exe")=="chat","manual routing takes precedence");
        var temp=Path.Combine(AppContext.BaseDirectory,Path.GetRandomFileName());
        try
        {
            direct.Speakers[0].Sends["personal"]=new(){Volume=70,Left=38,Right=62,Expanded=true};
            StateStore.Save(direct,temp);
            Check(StateStore.Load(temp).Speakers[0].Sends["personal"] is {Volume:70,Left:38,Right:62,Expanded:true},"stereo send persists");
            Check(StateStore.Load(temp) is {WindowsInput:"mix:personal",WindowsOutput:"smart",Fallback:"smart"},"default choices persist");
            direct.Mixes[0].Enabled=false;
            direct.Normalize();
            Check(direct.WindowsInput==""&&s.WindowsInput==""&&s.WindowsOutput=="monitor","disabled mix releases only default input");
            File.WriteAllText(temp,"{\"fallback\":\"game\",\"assign\":{\"a.exe\":\"chat\"}}");
            var upgraded=StateStore.Load(temp);
            Check(upgraded.FastStart&&!upgraded.CloseToTray&&upgraded.WindowsOutput=="","legacy settings retain previous behaviour");
            upgraded.FastStart=false;upgraded.CloseToTray=true;
            StateStore.Save(upgraded,temp);
            Check(StateStore.Load(temp) is {FastStart:false,CloseToTray:true},"persist fast start independently of tray");
            Check(upgraded.Fallback=="smart"&&upgraded.Resolve("a.exe")=="chat","legacy default migrated, user assignment preserved");
            File.WriteAllText(temp,"""{"schema":3,"assign":{"Spotify.exe":"game"},"ruleEdits":{"spotify.exe":"chat","zoom.exe":"game"},"assignedAt":{"spotify.exe":18},"systemDevices":{"speaker:aux1":{"requested":true}}}""");
            var merged=StateStore.Load(temp);
            StateStore.Save(merged,temp);
            Check(merged.Resolve("Spotify.exe")=="game"&&merged.Resolve("Zoom.exe")=="game"&&merged.AssignedAt["spotify.exe"]==18&&
                !EndpointHub.Requested(merged,4)&&!File.ReadAllText(temp).Contains("systemDevices"),"v3 migration merges channel overrides, discards separate device switches");
            var v3=new MixerState{Schema=3};
            v3.Speakers[0].Sends.Clear();
            v3.Speakers[1].Sends.Clear();
            v3.Speakers[1].Sends["stream"]=new SendLevel{Volume=52};
            StateStore.Save(v3,temp);
            var upgraded3=StateStore.Load(temp);
            Check(upgraded3.Speakers[0].Sends.ContainsKey("personal")&&upgraded3.Speakers[1].Sends.Count==1&&
                upgraded3.Speakers[1].Sends["stream"].Volume==52,"v3 upgrade connects empty application rows once and preserves existing routes");
            var v2=new MixerState{Schema=2};
            v2.Speakers[0].Sends.Clear();v2.Speakers[1].Sends.Clear();
            v2.Speakers[1].Sends["stream"]=new SendLevel{Mute=true,Volume=41};
            
            StateStore.Save(v2,temp);
            var fresh=StateStore.Load(temp);
            Check(fresh.Speakers[0].Sends.ContainsKey("personal") && fresh.Speakers[1].Sends.Count==1 &&
                fresh.Speakers[1].Sends["stream"].Volume==41 && fresh.Speakers[1].Sends["stream"].Mute &&
                fresh.Schema==4, "0.2 migration only fills empty sends");
            fresh.Speakers[0].Sends.Clear();
            StateStore.Save(fresh,temp);
            Check(StateStore.Load(temp).Speakers[0].Sends.Count==0,"explicit disconnect stays disconnected");
            var savedMic=new MixerState();
            savedMic.Speakers[6].Device="existing";savedMic.Speakers[6].Ai=false;savedMic.Speakers[6].Echo=false;
            StateStore.Save(savedMic,temp);
            var micRestored=StateStore.Load(temp).Speakers[6];
            Check(!micRestored.Ai&&!micRestored.Echo&&micRestored.Device=="existing","explicit mic effects retained");
            savedMic.Speakers[6].Echo=true;
            savedMic.Speakers[6].Strength=89;
            savedMic.Speakers[7].Echo=savedMic.Speakers[7].Ai=savedMic.Speakers[7].Gate=true;
            StateStore.Save(savedMic,temp);
            var restored=StateStore.Load(temp).Speakers;
            Check(restored[6].Echo&&!restored[6].Ai&&restored[6].Strength==89&&!restored[7].Echo&&
                !restored[7].Ai&&!restored[7].Gate,"preserve explicit AEC on, reset unused 0.5.1 voice preset");
            StateStore.Save(s,temp);var copy=StateStore.Load(temp);
            Check(copy.Resolve("chrome.exe")=="smart" && copy.Priority.Length==3,"atomic state roundtrip");
        }
        finally {File.Delete(temp);}
        s=new();
        var x=s.Speakers[0];x.Fx=false;x.Volume=50;
        x.Sends["personal"]=new(){Volume=40};x.Sends["stream"]=new(){Volume=90,Mute=true};
        var input=new AudioRing();var left=new AudioRing{PlaybackMs=5};var right=new AudioRing();
        var plan=new Wiring([new(0,input)],[new(0,left,true),new(1,right)],[]);
        using var mixer=new Mixer();
        var block=Enumerable.Repeat(.5f,960).ToArray();
        input.Write(block);mixer.Tick(s,plan);
        var levelsLR=new float[16];
        Check(mixer.ReadPeaks(levelsLR)&&levelsLR[0]==.25f&&levelsLR[1]==.25f&&!mixer.ReadPeaks(levelsLR),"post-fader peak and unchanged frame suppression");
        var firstDelays=mixer.Levels().LatencyMs;
        Check(firstDelays[0]>=5&&firstDelays[13] is >=5 and <30&&firstDelays[9]==-1,"monitor delay separate from Game and muted send");
        Array.Clear(block);left.AddTo(block);
        Check(block.All(v=>Math.Abs(v-.1)<1e-6),"source x send gain");
        Array.Clear(block);right.AddTo(block);
        Check(block.All(v=>v==0),"isolated muted bus");
        var stereoSend=x.Sends["personal"];
        stereoSend.Left=25;stereoSend.Right=0;
        x.Sends["stream"]=new(){Volume=80,Left=0,Right=50,Expanded=true};
        for(int k=0;k<block.Length;k+=2){block[k]=.5f;block[k+1]=.25f;}
        input.Write(block);mixer.Tick(s,plan);
        Array.Clear(block);left.AddTo(block);
        Check(block.Select((v,k)=>Math.Abs(v-(k%2==0?.025:0))<1e-6).All(ok=>ok),"collapsed stereo send multiplies master and left");
        Array.Clear(block);right.AddTo(block);
        Check(block.Select((v,k)=>Math.Abs(v-(k%2==0?0:.05))<1e-6).All(ok=>ok),"independent right gain on stream");
        x.Mute=true;Array.Fill(block,.5f);input.Write(block);mixer.Tick(s,plan);Array.Clear(block);left.AddTo(block);
        Check(block.All(v=>v==0),"global mute");
        Check(mixer.ReadPeaks(levelsLR)&&levelsLR.All(v=>v==0),"mute clears both meter lanes immediately");
        for(int j=0;j<10;j++)mixer.Tick(s,plan);
        Check(mixer.Levels().LatencyMs.All(ms=>ms<0),"muted input clears latency");
        x.Mute=false;
        for(int k=0;k<block.Length;k+=2){block[k]=.5f;block[k+1]=.125f;}
        input.Write(block);mixer.Tick(s,plan);
        Check(mixer.ReadPeaks(levelsLR)&&levelsLR[0]==.25f&&levelsLR[1]==.0625f,"independent stereo peaks");
        for(int j=0;j<100;j++)mixer.Tick(s,plan);
        Check(mixer.ReadPeaks(levelsLR)&&levelsLR.All(v=>v==0),"silent fader settles to zero");
        x.Mute=true;
        var biquad=new Biquad();
        var tone=Enumerable.Range(0,4800).Select(i=>(float)Math.Sin(2*Math.PI*i/48)*.2f).ToArray();
        biquad.Process(tone,new Band(1000,6,1));
        Check(Math.Abs(tone[^480..].Max()-.399)<.002,"biquad 1 kHz +6 dB");
        var expander=new Expander();
        x.Auto=false;x.Gate=true;x.Threshold=-30;
        var l=new float[480];var r=new float[480];
        for(int j=0;j<100;j++){Array.Fill(l,.001f);Array.Fill(r,.001f);expander.Process(l,r,x);}
        Check(l[^1]<.00001 && expander.Threshold==-30,"expander attenuation");
        x.Auto=true;
        for(int j=0;j<100;j++){Array.Fill(l,.001f);Array.Fill(r,.001f);expander.Process(l,r,x);}
        Check(Math.Abs(expander.Threshold+50)<=1,"tracked noise floor");
        EffectsCheck.Run(Check);
        VoiceModesCheck.Run(Check);
        DeepFilter.Warmup.Value.Wait();
        using(var entered=new ManualResetEventSlim())
        using(var release=new ManualResetEventSlim())
        using(var live=new Mixer(true,()=>{entered.Set();release.Wait(2500);}))
        {
            var neural=new AudioRing();
            var dry=new AudioRing();
            var dryOut=new AudioRing();
            var wetOut=new AudioRing();
            var scene=new MixerState();
            var voice=scene.Speakers[6];voice.Device="test";voice.DenoiseMode="quality";
            voice.Ai=voice.Fx=true;
            voice.Sends.Clear();
            voice.Sends["stream"]=new();
            var livePlan=new Wiring([new(0,dry),new(6,neural)],[new(0,dryOut),new(1,wetOut)],[]);
            var signal=Enumerable.Repeat(.1f,960).ToArray();
            var frameSamples=new float[960];
            neural.Write(signal);
            live.PrepareNeural(scene,livePlan);
            Check(entered.Wait(1000),"real-time neural processor receives work");
            try
            {
                var elapsed=Stopwatch.StartNew();
                for(int j=0;j<3;j++)
                {
                    dry.Write(signal);
                    live.PrepareNeural(scene,livePlan);
                    live.Tick(scene,livePlan);
                    Array.Clear(frameSamples);
                    Check(dryOut.Drain(frameSamples)==960 && frameSamples.SequenceEqual(signal),"dry channel continues during delayed AI");
                    Array.Clear(frameSamples);
                    Check(wetOut.Drain(frameSamples)==960 && frameSamples.All(v=>v==0),"never leak an unprocessed frame on a missed deadline");
                }
                Check(elapsed.ElapsedMilliseconds<500,"mix clock is independent of stalled inference");
            }
            finally {release.Set();}
            for(int j=0;j<40;j++)
            {
                neural.Write(signal);
                live.PrepareNeural(scene,livePlan);
                Thread.Sleep(10);
                live.Tick(scene,livePlan);
                wetOut.Clear();
            }
            Check(live.Levels().Details.Inputs[6] is {Model:42,Effects.Denoise:>0},"neural results rejoin the correct channel after overrun");
            voice.Fx=false;
            neural.Clear();
            neural.Write(signal);
            live.Tick(scene,livePlan);
            Array.Clear(frameSamples);
            Check(wetOut.Drain(frameSamples)==960 && frameSamples.SequenceEqual(signal),"bypass retires worker and drops stale AI output");
        }
        using(var checkMixer=new Mixer())
        {
            var source=new AudioRing();
            var monitor=new AudioRing{PlaybackMs=15};
            var signal=Enumerable.Repeat(.1f,960).ToArray();
            var config=new MixerState();
            var route=new Wiring([new(0,source)],[new(0,monitor,true)],[]);
            source.Write(signal);source.Write(signal);monitor.Write(signal);
            checkMixer.Tick(config,route);
            var ms=checkMixer.Levels().LatencyMs;
            Check(ms[0]>=15&&ms[13]>=25,"input and monitor queue latency counted separately");
            var snapshot=checkMixer.Levels().Details;
            Check(snapshot.Inputs[0] is {Queue:10,Frame:5,Capture:0,Model:0} && snapshot.Outputs[5] is {Queue:10,Render:15},
                "per-component queue, frame and WASAPI budgets");
            config.Speakers[6].Device="test";config.Speakers[6].DenoiseMode="quality";
            config.Speakers[6].Sends["personal"]=new();
            route=new Wiring([new(6,source)],[new(0,monitor,true)],[]);
            config.Speakers[6].Fx=true;
            config.Speakers[6].Ai=true;
            config.Speakers[6].Eq=true;
            config.Speakers[6].Gate=true;
            for(int j=0;j<50;j++){
                monitor.Clear();source.Write(signal);checkMixer.Tick(config,route);
            }
            var denoised=checkMixer.Levels().LatencyMs[6];
            var stats=checkMixer.Levels().Details;
            Check(stats.Inputs[6] is {} cost&&cost.Effects is {Web:>0,Denoise:>0,Eq:>0,Gate:>0}&&
                cost.Other>=0&&Math.Abs(cost.Model-DeepFilter.DelaySamples/48.0)<.0001&&Math.Round(cost.Total())==denoised,
                "component timing separates DSP execution from fixed model latency");
            Check(snapshot.Inputs[0]?.Model==0 && snapshot.Revision<stats.Revision,"published timing snapshot remains stable");
            config.Speakers[6].Fx=false;
            for(int j=0;j<70;j++){
                monitor.Clear();source.Write(signal);checkMixer.Tick(config,route);
            }
            Check(checkMixer.Levels().Details.Inputs[6] is {Model:0,Effects:{Web:0,Denoise:0,Eq:0,Gate:0}},
                "bypassed effects clear individual times");
            Check(denoised-checkMixer.Levels().LatencyMs[6]>20,"model delay disappears with effects bypassed");
            for(int j=0;j<10;j++)checkMixer.Tick(config,new Wiring([],[],[]));
            var unplugged=checkMixer.Levels();
            Check(unplugged.LatencyMs.All(ms=>ms<0)&&unplugged.Details.Inputs.All(x=>x==null)&&unplugged.Details.Outputs.All(x=>x==null),"no stale estimate after disconnect");
        }
        using(var channels=new Mixer())
        {
            var game=new AudioRing();var chat=new AudioRing();var personal=new AudioRing();var stream=new AudioRing();
            var config=new MixerState();
            config.Speakers[1].Sends["stream"]=new();
            var signal=Enumerable.Repeat(.1f,960).ToArray();
            game.Write(signal);chat.Write(signal);chat.Write(signal);stream.Write(signal);stream.Write(signal);
            channels.Tick(config,new Wiring([new(0,game),new(1,chat)],[new(0,personal),new(1,stream)],[]));
            var ms=channels.Levels().LatencyMs;
            Check(ms[1]-ms[0]==10&&ms[2]==-1,"each active input reports its own queue");
            Check(ms[8]>=0&&ms[9]-ms[8]==20&&ms[13]==-1,"recording delays exclude channel and monitoring latency");
        }
        using var chain=new Processor();
        x=new Speaker{Id="mic1",Device="test",DenoiseMode="quality",Echo=true,Ai=true,Eq=true,Gate=true,Threshold=-60,Auto=false};
        var reference=new float[960];var watch=Stopwatch.StartNew();float max=0;
        for(int j=0;j<125;j++)
        {
            for(int k=0;k<block.Length;k++){block[k]=.07f*(float)Math.Sin(.035*k);reference[k]=.01f*(float)Math.Sin(k*.07);}
            chain.Process(block,reference,x);
            max=Math.Max(max,block.Max());
        }
        Check(max is >0 and <1 && block.All(float.IsFinite),"WebRTC desktop AEC + HPF + DFN3 + IIR + expander, 125 frames in "+watch.ElapsedMilliseconds+" ms");
        using var df=new DeepFilter();
        float peak=0;int at=0;float[] impulse=new float[480];impulse[0]=1;
        for(int i=0;i<12;i++){
            df.Process(impulse,1);
            for(int j=0;j<impulse.Length;j++)if(Math.Abs(impulse[j])>peak){peak=Math.Abs(impulse[j]);at=i*480+j;}
            Array.Clear(impulse);
        }
        Check(at==2016&&at==DeepFilter.DelaySamples,"DFN3 impulse peak aligned at 2016 samples (42 ms)");
        x=new Speaker{Id="mic1",Device="test",DenoiseMode="quality",Echo=true};
        chain.Process(block,reference,x);
        x.Echo=false;
        Array.Fill(block,.01234f);
        chain.Process(block,reference,x);
        Check(block.All(v=>v==.01234f),"AEC can turn off without AI, no residual processing");
        x=new Speaker{Id="game",Echo=true};
        chain.Process(block,reference,x);
        Check(block.All(v=>v==.01234f),"application audio cannot enter AEC");
        using var clean=new Processor();
        using var monitored=new Processor();
        x=new Speaker{Id="mic1",Device="test",DenoiseMode="quality",Ai=true,Strength=71};
        var zero=new float[960];
        bool same=true;
        for(int j=0;j<15;j++)
        {
            float[] dryBlock=(float[])reference.Clone(), refBlock=(float[])reference.Clone();
            clean.Process(dryBlock,zero,x);monitored.Process(refBlock,reference,x);
            same &= dryBlock.SequenceEqual(refBlock);
        }
        Check(same,"AI with AEC off is independent of playback reference");
        if(args.Contains("--wasapi"))UsbCheck.Run();
        Console.WriteLine(count+" checks passed");
    }
}
