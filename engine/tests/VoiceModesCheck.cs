using FDMixer;
using System.Diagnostics;
internal static class VoiceModesCheck
{
    public static void Fault(string mode)
    {
        var ring=new AudioRing();
        var mic=new Speaker{Id="mic1",Device="fixture",Enabled=true,Ai=true,DenoiseMode=mode};
        var lane=new NeuralLane(6,ring,mic);
        try{
            ring.Write(Enumerable.Repeat(.2f,960).ToArray());
            lane.Prepare(mic,new float[960],10);
            NeuralLane.Frame? frame=null;
            if(!SpinWait.SpinUntil(()=>(frame=lane.Take())!=null,4000)||frame!.Error==null||frame.Audio.Any(x=>x!=0))
                throw new Exception("Missing resource did not fail closed");
            Console.WriteLine("Fault reported with silent output "+mode);
        }finally{lane.Stop(true);}
    }
    public static void Run(Action<bool,string> check)
    {
        var state=new MixerState();
        var mic=state.Speakers[6];
        mic.Device="fixture";mic.Fx=true;mic.Ai=true;mic.Echo=true;mic.Gate=true;
        mic.Sends["personal"]=new(){Left=17};
        string path=Path.Combine(StateStore.Folder,"modes.json");
        var json=System.Text.Json.Nodes.JsonNode.Parse(System.Text.Json.JsonSerializer.Serialize(state,StateStore.Json))!;
        json["speakers"]![6]!.AsObject().Remove("denoiseMode");
        File.WriteAllText(path,json.ToJsonString());
        var migrated=StateStore.Load(path);
        check(migrated.Speakers[6] is {DenoiseMode:"quality",Ai:true,Echo:true,Gate:true}&&migrated.Speakers[6].Sends["personal"].Left==17,"preserve old enabled microphone quality and routing");
        migrated.Speakers[6].DenoiseMode="performance";
        StateStore.Save(migrated,path);
        check(StateStore.Load(path).Speakers[6].DenoiseMode=="performance","mode persists on second load");
        json["speakers"]![6]!["ai"]=false;
        File.WriteAllText(path,json.ToJsonString());
        check(StateStore.Load(path).Speakers[6] is {DenoiseMode:"performance",Ai:false},"legacy AI off defaults performance");
        mic.DenoiseMode="quality";
        using var patch=System.Text.Json.JsonDocument.Parse("""[["mic1","","denoiseMode","performance"]]""");
        var next=ParameterPatch.Apply(state,patch.RootElement);
        check(next.Speakers[6].DenoiseMode=="performance"&&Engine.Changes(state,next)==Engine.Change.Parameters&&mic.DenoiseMode=="quality","mode patch is parameter only");
        next.Speakers[6].DenoiseMode="bogus";next.Normalize();
        check(next.Speakers[6].DenoiseMode=="performance","invalid mode falls back to performance");
        foreach(var row in state.Speakers.Where(s=>!s.Mic)){
            row.Fx=row.Ai=row.Gate=row.Echo=row.Enabled=true;
            check(!Processor.Enabled(row)&&!Mixer.HasNeural(state,new Wiring([new(Array.IndexOf(state.Speakers,row),new AudioRing())],[new(0,new AudioRing())],[])),"EQ only "+row.Id);
        }
        foreach(string mode in new[]{"performance","quality"}){
            using IVoiceFilter f=mode switch{"performance"=>new RNNoise(),_=>new DeepFilter()};
            float[] block=new float[480];int peak=-1;float amplitude=0;
            for(int i=0;i<16;i++){
                Array.Clear(block);if(i==0)block[0]=.9f;
                f.Process(block,1);
                for(int j=0;j<480;j++)if(Math.Abs(block[j])>amplitude){amplitude=Math.Abs(block[j]);peak=i*480+j;}
            }
            check(peak==f.Delay,mode+" measured wet alignment "+peak);
            bool valid=true;
            for(int i=0;i<1500;i++){
                for(int j=0;j<480;j++)block[j]=((480*i+j)%191)/200f;
                f.Process(block,0);
                for(int j=0;j<480;j++)if(480*i+j>=f.Delay)valid&=block[j]==((480*i+j-f.Delay)%191)/200f;
            }
            check(valid&&f.Runs==1516*480/f.Step,mode+" exact dry alignment and step count over 15s");
            using var mono=new VoiceSwitcher.Bank(mode,true);
            using var stereo=new VoiceSwitcher.Bank(mode,false);
            float[][] x=[new float[480],new float[480]];
            for(int i=0;i<15;i++){
                Array.Fill(x[0],.25f);Array.Fill(x[1],-.25f);
                mono.Push(x,.5f);stereo.Push(x,.5f);
            }
            mono.Copy(x);
            check(mono.Runs*2==stereo.Runs&&x[0].SequenceEqual(x[1]),mode+" mono runs only once");
            stereo.Copy(x);
            check(x[0].Average()>.04f&&x[1].Average()<-.04f,mode+" stereo anti-phase isolation");
        }
        var ring=new AudioRing();
        var lane=new NeuralLane(6,ring,mic);
        try{
            check(lane.Matches(ring),"neural feed initially valid");
            ring.Clear();
            check(!lane.Matches(ring)&&!lane.Matches(new AudioRing()),"discard hotplug or cleared input generation");
        }finally{lane.Stop(true);}
        mic.Ai=false;
        check(Mixer.HasNeural(state,new Wiring([new(6,ring)],[new(0,new AudioRing())],[]))&&mic.Echo,"independent AEC scheduling");
        mic.Echo=false;
        check(!Mixer.HasNeural(state,new Wiring([new(6,ring)],[new(0,new AudioRing())],[])),"mode alone never starts neural worker");
        int attempts=0;
        using var sw=new VoiceSwitcher("performance",true,(m,one)=>{
            if(m=="quality"&&Interlocked.Increment(ref attempts)==1)throw new FileNotFoundException("test model");
            return new VoiceSwitcher.Bank(m,one);
        });
        float[][] samples=[new float[480],new float[480]];
        void Push(string mode){
            Array.Fill(samples[0],.15f);
            sw.Process(samples,mode,.1f);
            if(!samples[0].All(float.IsFinite))throw new Exception("invalid samples");
        }
        for(int i=0;i<16;i++)Push("performance");
        for(int i=0;i<150&&sw.Error==null;i++){Push("quality");Thread.Sleep(1);}
        check(sw.Error!=null&&sw.Active=="performance"&&samples[0].Average()>.05,"unavailable model retains active bank");
        for(int i=0;i<15;i++)Push(i%2==0?"performance":"quality");
        foreach(var target in new[]{"quality","performance"}){
            for(int i=0;i<300&&sw.Active!=target;i++){Push(target);Thread.Sleep(1);}
            check(sw.Error==null&&sw.Active==target&&samples[0].Average()>.05,"latest generation after warm fade "+target);
        }
    }
    public static void Bench()
    {
        foreach(string mode in new[]{"performance","quality"}){
            using IVoiceFilter f=mode switch{"performance"=>new RNNoise(),_=>new DeepFilter()};
            float[] block=new float[480];
            float top=0;int at=-1;
            for(int frame=0;frame<20;frame++){
                Array.Clear(block);
                if(frame==0)block[0]=.9f;
                f.Process(block,1);
                for(int i=0;i<480;i++)if(Math.Abs(block[i])>top){top=Math.Abs(block[i]);at=frame*480+i;}
            }
            Console.WriteLine($"{mode} impulse offset {at}, peak {top}");
            double[] costs=new double[1500];
            long cpu=Process.GetCurrentProcess().TotalProcessorTime.Ticks;
            for(int frame=0;frame<costs.Length;frame++){
                for(int i=0;i<480;i++)block[i]=.1f*MathF.Sin((frame*480+i)*.032f);
                var start=Stopwatch.GetTimestamp();
                f.Process(block,.75f);
                costs[frame]=Stopwatch.GetElapsedTime(start).TotalMilliseconds;
                if(block.Any(x=>!float.IsFinite(x)))throw new Exception("non-finite");
            }
            Array.Sort(costs);
            Console.WriteLine($"{mode} steps {f.Runs}, mean {costs.Average():F4}, p99 {costs[1485]:F4} ms, process CPU {TimeSpan.FromTicks(Process.GetCurrentProcess().TotalProcessorTime.Ticks-cpu).TotalMilliseconds:F2} ms");
        }
    }
}
