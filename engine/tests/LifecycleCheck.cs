using FDMixer;
using NAudio.CoreAudioApi;

internal static class LifecycleCheck
{
    public static void Run(Action<bool,string> check)
    {
        var folder=Path.Combine(StateStore.Folder,"mock-defaults");
        var settings=new WindowsDefaults(DataFlow.Render,folder);
        Device[] online=new[]{"A","B","C","D"}.Select(id=>new Device(id,id,false,false,false)).ToArray();
        var current=new Dictionary<Role,string>{
            [Role.Console]="A",[Role.Multimedia]="D",[Role.Communications]="C"};
        int reads=0;
        Dictionary<Role,string> Read()=>++reads==2?new():new(current);
        List<string> errors=[];
        void Sync(string? target,Device[]? devices=null)
        {
            errors.Clear();
            settings.Reconcile(devices??online,target,Read,(id,r)=>current[r]=id,errors);
        }
        Sync("B");
        check(errors.Count==1&&current[Role.Console]=="B","default change acknowledged late");
        Sync("B");Sync("C");
        settings=new WindowsDefaults(DataFlow.Render,folder);
        Sync(null,online[1..]);
        check(errors.Count==1&&current[Role.Console]=="C"&&current[Role.Multimedia]=="D","offline default retained independently");
        settings=new WindowsDefaults(DataFlow.Render,folder);
        Sync(null);
        check(!settings.Active&&current[Role.Console]=="A"&&current[Role.Communications]=="C","persisted original restored after reconnection");
        Sync("B");current[Role.Console]="D";Sync(null);
        check(current[Role.Console]=="D"&&current[Role.Multimedia]=="D","manual default respected on shutdown");

        void Finish(string output)
        {
            errors.Clear();
            settings.FinishOutput(online,new DefaultRequest(output,"",["missing","B"]),Read,(id,r)=>current[r]=id,errors);
        }
        Finish("smart");
        check(errors.Count==0&&!settings.Active&&current[Role.Console]=="B"&&current[Role.Multimedia]=="B"
            &&current[Role.Communications]=="C","exit follows smart priority even after a manual override");
        Sync("D");Finish("A");
        settings=new WindowsDefaults(DataFlow.Render,folder);
        Sync(null);
        check(current[Role.Console]=="A"&&current[Role.Multimedia]=="A","exit monitor persists across reopen");
        Sync("B");Finish("offline");
        check(current[Role.Console]=="A"&&current[Role.Multimedia]=="A","offline monitor restores prior defaults");

        check(PlaybackPolicy.Key("helper","pkg!app")==PlaybackPolicy.Key("main","pkg!app")&&
              PlaybackPolicy.Key("helper",null)!=PlaybackPolicy.Key("main",null),"package helpers share a single playback policy");
        check(AudioPolicy.IsOverride("Game",PlaybackPolicy.Prefix+"Game"+PlaybackPolicy.Suffix)&&
              !AudioPolicy.IsOverride("Game","")&&!AudioPolicy.IsOverride("Game",PlaybackPolicy.Prefix+"Game2"+PlaybackPolicy.Suffix),
              "per-process playback preferences excluded from system defaults");
        using var gate=new ManualResetEventSlim();
        using var started=new ManualResetEventSlim();
        using var abort=new CancellationTokenSource(TimeSpan.FromSeconds(4));
        var jobs=new EndpointSwitch(2);
        var slow=jobs.Schedule("slow",token=>{started.Set();gate.Wait(token);},abort.Token);
        check(started.Wait(2000),"slow device started");
        try
        {
            var fast=jobs.Schedule("fast",_=>{},abort.Token);
            check(fast.Wait(2000)&&!slow.IsCompleted,"slow endpoint does not block peer");
        }
        finally {gate.Set();}
        check(slow.Wait(2000),"late confirmation completes");
        int requests=0;
        EndpointSwitch.Confirm(()=>true,()=>requests++,abort.Token);
        check(requests==0,"ready endpoint reused without toggling");
        bool timedOut=false;
        try {EndpointSwitch.Confirm(()=>false,()=>requests++,abort.Token,0);}
        catch(IOException){timedOut=true;}
        check(timedOut&&requests==1,"timeout never issues duplicate enable");
        using var mixer=new Mixer();
        using var core=new AudioBridge();
        using var host=new AudioBridge(core.Name);
        var source=core.Rings[0];
        var writer=host.Rings[0];
        var monitor=new AudioRing();
        var stream=new AudioRing();
        var frame=Enumerable.Repeat(.25f,960).ToArray();
        var read=new float[960];
        Wiring both=new([new(0,source)],[new(0,monitor,true),new(1,stream)],[]);
        Wiring one=new([new(0,source)],[new(1,stream)],[]);
        mixer.Transition(both);
        writer.Write(frame);writer.Write(frame);source.AddTo(read);
        stream.Write(frame);monitor.Write(frame);
        mixer.Transition(one);
        check(source.BufferedMs==10&&stream.BufferedMs==10&&monitor.BufferedMs==0,"detaching monitor preserves shared source and stream");
        mixer.Transition(new([],[],[]));
        writer.Write(frame);
        mixer.Transition(both);
        Array.Fill(frame,-.25f);writer.Write(frame);Array.Clear(read);source.AddTo(read);
        check(read.All(v=>v==0),"reconnect starts with clean prefill");
        writer.Write(frame);source.AddTo(read);
        check(read.SequenceEqual(frame),"no audio from previous connection");
        monitor.Write(frame);
        mixer.Transition(new([new(0,source)],[new(1,monitor,true)],[]));
        check(monitor.BufferedMs==0,"switching monitor bus clears old padding");

        // Keep producing while no consumer is attached. The first read must discard
        // the backlog even when the ring filled before reconnection.
        var empty=new Wiring([],[],[]);
        mixer.Transition(empty);
        Array.Fill(frame,.75f);
        for(int i=0;i<25;i++)writer.Write(frame);
        mixer.Transition(both);
        Array.Clear(read);
        source.AddTo(read);
        check(read.All(x=>x==0),"overflow while detached cannot replay old data");
        Array.Fill(frame,-.15f);
        writer.Write(frame);writer.Write(frame);
        source.AddTo(read);
        check(read.SequenceEqual(frame),"producer resumes after dropping a full disconnected queue");

        using var switcher=new Mixer();
        var input=new AudioRing();
        var output=new AudioRing();
        var first=new MixerState();
        var second=new MixerState{Listen="stream"};
        second.Speakers[0].Sends["stream"]=new SendLevel{Volume=20};
        var a=new Engine.Frame(1,first,new([new(0,input)],[new(0,output,true)],[]));
        var b=new Engine.Frame(2,second,new([new(0,input)],[new(1,output,true)],[]));
        Array.Fill(frame,.25f);
        for(int k=0;k<40;k++)
        {
            var selected=k%2==0?a:b;
            switcher.Transition(selected.Plan);
            input.Write(frame);
            switcher.Tick(selected.State,selected.Plan);
            Array.Clear(read);
            output.Drain(read);
            if(Math.Abs(read[^1]-(k%2==0?.25f:.05f))>.00001f)
                throw new Exception("Wrong monitor frame");
        }
        check(true,"alternating frame snapshots use only the selected monitor gain");
    }
}
