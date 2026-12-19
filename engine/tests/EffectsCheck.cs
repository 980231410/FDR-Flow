using System.Text.Json;
using FDMixer;

internal static class EffectsCheck
{
    public static void Run(Action<bool,string> check)
    {
        using var processor=new Processor();
        var speaker=new Speaker{Id="game",Fx=true,Eq=true};
        speaker.Bands[4]=new Band(500,12,1.15);
        float[] block=new float[960], reference=new float[960];
        block[^2]=1;
        processor.Process(block,reference,speaker);
        speaker.Eq=false;
        for(int i=0;i<100;i++){Array.Clear(block);processor.Process(block,reference,speaker);}
        speaker.Eq=true;
        processor.Process(block,reference,speaker);
        check(block.All(v=>Math.Abs(v)<1e-6),"EQ history cleared on re-enable with silent input");
        speaker.Eq=false;
        processor.Process(block,reference,speaker);
        Array.Fill(block,.25f);
        check(processor.Process(block,reference,speaker)==default&&block.All(v=>v==.25f),"all sub-effects off is exact passthrough");
        speaker.Ai=speaker.Echo=speaker.Gate=true;
        check(processor.Process(block,reference,speaker)==default&&block.All(v=>v==.25f),"forced app speech effects ignored");
        speaker=new Speaker{Id="mic1",Device="test",Ai=true,Strength=0};
        long prior=DeepFilter.Inferences;
        var times=processor.Process(block,reference,speaker);
        check(times.Web>0&&times.Denoise==0&&DeepFilter.Inferences==prior&&processor.DelayMs==0,"zero strength preserves high pass without inference");

        var beforeRename=new MixerState();
        var named=new MixerState();
        named.Speakers[6].Alias=" 桌面麦 ";
        named.Mixes[0].Alias="耳机";
        named.Normalize();
        check(Engine.Changes(beforeRename,named)==Engine.Change.Host,"rename only changes host layout");
        check(EndpointHub.Name(6,named)=="桌面麦"&&EndpointHub.Name(8,named)=="耳机","mirror and mix track channel labels");
        named.Speakers[6].Alias=named.Mixes[0].Alias="";
        named.Speakers[6].Mirror=true;
        check(Engine.Changes(beforeRename,named)==Engine.Change.Graph,"mirror toggle preserves endpoint layout");
        named.Speakers[6].DeviceName="Headset";
        check(EndpointHub.Name(6,named)=="Headset","unrenamed mirror follows physical name");
        var state=new MixerState();
        var s=state.Speakers[6];
        s.Device="test";s.DenoiseMode="quality";s.Sends["personal"]=new();
        s.Ai=s.Fx=true;
        s.Sends["stream"]=new();
        var input=new AudioRing();
        var personal=new AudioRing();
        var stream=new AudioRing();
        Wiring graph=new([new(6,input)],[new(0,personal,true),new(1,stream)],[]);
        using var mix=new Mixer();
        var signal=Enumerable.Range(0,960).Select(i=>(float)Math.Sin(.021*(i/2))*.2f).ToArray();
        void Frames(int n)
        {
            for(int i=0;i<n;i++)
            {
                input.Write(signal);mix.Tick(state,graph);
                personal.Clear();stream.Clear();
            }
        }
        Frames(15);
        check(DeepFilter.Inferences>prior,"enabled AI executes actual inference");
        s.Mute=true;
        prior=DeepFilter.Inferences;Frames(50);
        check(DeepFilter.Inferences==prior&&input.BufferedMs==0&&!Mixer.HasNeural(state,graph),"muted AI drains input without model work");
        s.Mute=false;s.Sends["personal"].Mute=true;
        Frames(15);
        check(DeepFilter.Inferences>prior&&Mixer.HasNeural(state,graph),"stream remains active when monitor send muted");
        s.Sends["stream"].Left=s.Sends["stream"].Right=0;
        prior=DeepFilter.Inferences;Frames(50);
        check(DeepFilter.Inferences==prior&&!Mixer.HasNeural(state,graph),"no audible sends suspends processing");
        var mic=state.Speakers[6];mic.Device="fake";mic.Fx=mic.Echo=true;
        Wiring mirror=new([new(6,input)],[new(5,stream)],[]);
        check(!mic.Mirror&&!Mixer.HasNeural(state,mirror),"mirror defaults off");
        mic.Mirror=true;
        check(Mixer.HasNeural(state,mirror),"physical mic mirror keeps independent echo processing");
        mic.Mute=true;
        check(!Mixer.HasNeural(state,mirror),"muted mirror no longer schedules work");

        using(var live=new Mixer(realtime:true,stagedWorkers:true))
        {
            var liveState=new MixerState();
            var channel=liveState.Speakers[6];
            channel.Device="test";channel.DenoiseMode="quality";channel.Sends["personal"]=new();
            channel.Fx=channel.Ai=true;
            var silence=new float[960];
            var output=new float[960];
            input.Clear();
            bool Render(float[] samples)
            {
                input.Write(samples);
                live.SupplyLanes(liveState,graph);
                live.PrepareNeural(liveState,graph);
                Thread.Sleep(10);
                live.Tick(liveState,graph);
                Array.Clear(output);
                personal.AddTo(output);
                stream.Clear();
                return output.Any(v=>Math.Abs(v)>1e-6);
            }
            long missed=NeuralLane.Missed;
            int UntilSound()
            {
                for(int i=1;i<=150;i++)if(Render(signal))return i;
                return -1;
            }
            int first=UntilSound();
            check(first>0,"realtime AI produces audio");
            long prepared=NeuralLane.Prepared;
            foreach(int frames in new[]{1,5,19}){
                channel.Mute=true;
                for(int j=0;j<frames;j++)if(Render(signal))throw new Exception("short mute leaked audio");
                channel.Mute=false;
                for(int j=0;j<6;j++)if(Render(silence))throw new Exception("old voice after resume");
                check(UntilSound()>0&&NeuralLane.Prepared==prepared,"short mute reuses clean worker "+frames);
            }
            channel.Mute=true;
            long submitted=NeuralLane.Submitted;
            bool leaked=false;
            for(int i=0;i<25;i++)leaked|=Render(signal);
            prior=DeepFilter.Inferences;
            for(int i=0;i<25;i++)leaked|=Render(signal);
            check(!leaked&&NeuralLane.Submitted==submitted&&DeepFilter.Inferences==prior&&input.BufferedMs==0,
                "realtime mute drains without output, submission or continued inference");
            channel.Mute=false;
            for(int i=0;i<25;i++)leaked|=Render(silence);
            int resumed=UntilSound();
            check(!leaked&&resumed>0,"realtime resume drops old samples and accepts fresh audio");
            Console.WriteLine($"AI synthetic ticks: first={first}, resumed after silence={resumed}, missed={NeuralLane.Missed-missed}");
        }

        using var edits=JsonDocument.Parse("""
            [["game","personal","left",22],["game","personal","right",76],
             ["game","personal","volume",51],["game","","mute",true],
             ["game","","band",[2,{"freq":126,"gain":3,"q":1.2}]]]
            """);
        var changed=ParameterPatch.Apply(state,edits.RootElement);
        check(changed.Speakers[0].Sends["personal"] is {Left:22,Right:76,Volume:51}&&
            changed.Speakers[0].Bands[2].Gain==3&&changed.Speakers[0].Mute&&
            state.Speakers[0].Sends["personal"].Left==100&&!state.Speakers[0].Mute&&state.Speakers[0].Bands[2].Gain==0,"transactional stereo and band patches");
        check(Engine.Changes(state,changed)==Engine.Change.Parameters,"gain and EQ skip topology and policy");
        changed.Speakers[0].Sends.Remove("personal");
        bool rejected=false;
        try {ParameterPatch.Apply(changed,edits.RootElement);}catch(InvalidDataException){rejected=true;}
        check(rejected&&Engine.Changes(state,changed)==Engine.Change.Graph,"stale patch cannot recreate a deleted send");
        var cfg=new MixerState();
        var rule=new MixerState{RuleEdits={{"player.exe","media"}}};
        check(Engine.Changes(cfg,rule)==Engine.Change.Policy,"application rule only invalidates routing");
        rule.Monitor="device";
        check(Engine.Changes(cfg,rule).HasFlag(Engine.Change.Host|Engine.Change.Graph|Engine.Change.Policy),"monitor change propagates to routing, device and graph");
        foreach(int count in new[]{0,500,2000})
        {
            for(int i=0;i<count;i++){state.RuleEdits[$"app{i}.exe"]="media";state.AssignedAt[$"app{i}.exe"]=i;}
            var next=state;
            const string line="""{"cmd":"patch","seq":600,"base":599,"edits":[["game","","volume",17]]}""";
            for(int k=0;k<40;k++){using var data=JsonDocument.Parse(line);next=ParameterPatch.Apply(next,data.RootElement.GetProperty("edits"));}
            long start=GC.GetAllocatedBytesForCurrentThread();
            for(int k=0;k<600;k++)
            {
                using var data=JsonDocument.Parse(line);
                next=ParameterPatch.Apply(next,data.RootElement.GetProperty("edits"));
            }
            long size=(GC.GetAllocatedBytesForCurrentThread()-start)/600;
            Console.WriteLine($"patch {count} rules: {line.Length} ASCII bytes, {size} B/op");
            check(size<8192&&next.Speakers[0].Volume==17&&next.RuleEdits==state.RuleEdits,"bounded fader allocations with "+count+" rules");
        }
        if(Environment.GetEnvironmentVariable("FDR_PATCH_BENCH")=="1") Drag(check);
    }

    static void Drag(Action<bool,string> check)
    {
        int[] counts=[0,500,2000];
        var states=counts.Select(n=>{
            var state=new MixerState();
            for(int i=0;i<n;i++)state.RuleEdits[$"app{i}.exe"]="media";
            return state;
        }).ToArray();
        var messages=Enumerable.Range(1,600).Select(k=>
            $$"""{"cmd":"patch","seq":{{k}},"base":{{k-1}},"edits":[["game","","volume",{{k%101}}]]}""").ToArray();
        long[] bytes=new long[states.Length];
        var watch=System.Diagnostics.Stopwatch.StartNew();
        for(int k=0;k<messages.Length;k++)
        {
            int wait=(int)((k+1)*1000d/60-watch.Elapsed.TotalMilliseconds);
            if(wait>0)Thread.Sleep(wait);
            for(int i=0;i<states.Length;i++)
            {
                long start=GC.GetAllocatedBytesForCurrentThread();
                using(var json=JsonDocument.Parse(messages[k]))
                    states[i]=ParameterPatch.Apply(states[i],json.RootElement.GetProperty("edits"));
                bytes[i]+=GC.GetAllocatedBytesForCurrentThread()-start;
            }
        }
        watch.Stop();
        for(int i=0;i<states.Length;i++)
        {
            int last=states[i].Speakers[0].Volume;
            Console.WriteLine($"drag {counts[i]} rules: {watch.Elapsed.TotalSeconds:F2}s, {messages.Sum(m=>m.Length)} ASCII bytes, {bytes[i]/watch.Elapsed.TotalSeconds:F0} B/s, tail={last}");
            check(last==600%101&&states[i].RuleEdits.Count==counts[i],"drag tail and rules "+counts[i]);
        }
    }
}
