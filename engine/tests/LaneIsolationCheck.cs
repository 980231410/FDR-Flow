using FDMixer;
using System.Diagnostics;

internal static class LaneIsolationCheck
{
    public static void Run(Action<bool,string> check){
        using(var staged=new Mixer(true,stagedWorkers:true)){
            var state=new MixerState();
            var device=state.Speakers[6];
            device.Device="input";device.Ai=true;device.Fx=true;device.Sends["personal"]=new();
            var source=new AudioRing();var sink=new AudioRing();
            var graph=new Wiring([new(6,source)],[new(0,sink)],[]);
            var pcm=Enumerable.Repeat(.25f,960).ToArray();
            source.Write(pcm);staged.PrepareNeural(state,graph);staged.Tick(state,graph);
            Array.Clear(pcm);sink.Drain(pcm);
            check(source.BufferedMs==0&&pcm.All(v=>v==0),"no dry leak before staged worker handoff");
            staged.SupplyLanes(state,graph);
            source.Clear();Array.Fill(pcm,.25f);source.Write(pcm);
            staged.PrepareNeural(state,graph);staged.Tick(state,graph);
            Array.Clear(pcm);sink.Drain(pcm);
            check(source.BufferedMs==0&&pcm.All(v=>v==0),"reject staged worker after generation change");
        }
        {
            var ring=new AudioRing{BufferedCapture=true};
            ring.SetQueue(-10);
            var mic=new MixerState().Speakers[6];mic.Device="input";mic.Ai=true;mic.Strength=0;
            var pipe=new NeuralLane(6,ring,mic);
            try{
                if(!SpinWait.SpinUntil(()=>!pipe.Loading,5000))throw new Exception("load");
                long due=Stopwatch.GetTimestamp()+Stopwatch.Frequency*3;
                pipe.Schedule(ring,mic,1,11,due,2);
                check(pipe.Priming&&pipe.Take(1,11)==null,"pipeline waits for real blocks");
                pipe.Schedule(ring,mic,2,11,due,2);
                foreach(float sample in new[]{.1f,.2f,.3f})ring.Write(Enumerable.Repeat(sample,960).ToArray());
                check(SpinWait.SpinUntil(()=>ring.BufferedMs==10,1000),"capture notification drives two frames");
                for(int i=3;i<=4;i++){
                    pipe.Schedule(ring,mic,i,11,due,2);
                    NeuralLane.Frame? block=null;
                    check(SpinWait.SpinUntil(()=>(block=pipe.Take(i,11))!=null,1000)&&
                        Math.Abs(block!.Audio[500]-(i-2)*.1f)<.001f,"ordered live voice "+i);
                }
                pipe.Suspend();
                check(pipe.Take(5,11)==null&&ring.Consumer==null,"no queued speech after suspend");
            }finally{pipe.Stop(true);}
        }
        // Verify the live FIFO against the same processor fed synchronously.
        // No microphone recording required. Keep 10 ms in the raw ring so the
        // clock correction algorithm does not intentionally resample this vector.
        foreach(string mode in new[]{"quality","performance"}){
            var ring=new AudioRing{BufferedCapture=true,MonoCapture=true};
            ring.SetQueue(10);
            var mic=new Speaker{Id="mic1",Device="fixture",Enabled=true,Ai=true,Strength=75,DenoiseMode=mode};
            var pipe=new NeuralLane(6,ring,mic);
            using var reference=new Processor();
            try{
                reference.PrepareModel(mode,true);
                var zero=new float[960];
                var random=new Random(73);
                var frames=new List<float[]>();
                for(int j=0;j<102;j++){
                    var data=new float[960];
                    for(int i=0;i<480;i++){
                        double t=(j*480+i)/48000.0;
                        data[2*i]=data[2*i+1]=(float)(.23*Math.Sin(2*Math.PI*(132+75*t)*t)+.03*(random.NextDouble()-.5));
                    }
                    frames.Add(data);
                }
                if(!SpinWait.SpinUntil(()=>!pipe.Loading,8000))throw new Exception("model warmup timeout");
                ring.Write(frames[0]);ring.Write(frames[1]);
                double diff=0,energy=0;
                for(int j=0;j<100;j++){
                    long due=Stopwatch.GetTimestamp()+Stopwatch.Frequency*3;
                    pipe.Schedule(ring,mic,j+1,17,due,1);
                    if(!SpinWait.SpinUntil(()=>ring.BufferedMs==10,2000))throw new Exception("worker did not pull");
                    ring.Write(frames[j+2]);
                    var expected=frames[j];
                    reference.Process(expected,zero,mic,0);
                    pipe.Schedule(ring,mic,j+2,17,due,1);
                    NeuralLane.Frame? actual=null;
                    if(!SpinWait.SpinUntil(()=>(actual=pipe.Take(j+2,17))!=null,2000)||actual!.Error!=null)
                        throw new Exception("pipeline timeout/error at "+j+" "+actual?.Error);
                    for(int k=0;k<960;k++){
                        energy+=Math.Abs(expected[k]);
                        diff=Math.Max(diff,Math.Abs(expected[k]-actual.Audio[k]));
                    }
                }
                check(energy>1 && diff<.00001,"100 ordered blocks vs reference "+mode+" max error "+diff);
            }finally{pipe.Stop(true);}
        }
        foreach(int ms in new[]{5,10,20,50,200}){
            using var entered=new ManualResetEventSlim();
            using var release=new ManualResetEventSlim();
            var a=new AudioRing();var b=new AudioRing();
            var mic=new Speaker{Id="mic1",Device="test",Enabled=true,Fx=true,Ai=true,DenoiseMode="performance"};
            var other=new Speaker{Id="mic2",Device="test2",Enabled=true,Fx=true,Ai=true,DenoiseMode="quality"};
            var stalled=new NeuralLane(6,a,mic,()=>{entered.Set();release.Wait(3000);});
            var good=new NeuralLane(7,b,other);
            var signal=Enumerable.Repeat(.08f,960).ToArray();
            var reference=new float[960];
            try{
                if(!SpinWait.SpinUntil(()=>!good.Loading&&!stalled.Loading,4000))throw new Exception("worker load timeout");
                a.Write(signal);stalled.Prepare(mic,reference,10,1,4,Stopwatch.GetTimestamp()+Stopwatch.Frequency/10);
                if(!entered.Wait(1500))throw new Exception("injection failed");
                b.Write(signal);good.Prepare(other,reference,10,1,4);
                NeuralLane.Frame? fresh=null;
                if(!SpinWait.SpinUntil(()=>(fresh=good.Take(1,4))!=null,1000)||fresh!.Error!=null||fresh.Source!=7)
                    throw new Exception("second microphone blocked");
                for(int j=0;j<Math.Max(1,ms/10);j++){
                    a.Write(signal);stalled.Prepare(mic,reference,10,j+2,4);
                    if(stalled.Take(j+2,4)!=null||a.BufferedMs!=0)throw new Exception("busy lane replayed or accumulated audio");
                }
                Thread.Sleep(ms);release.Set();
                long cancelled=NeuralLane.Cancelled;
                if(!SpinWait.SpinUntil(()=>{if(stalled.Take(80,5)!=null)throw new Exception("stale result");return NeuralLane.Cancelled>cancelled;},1500))
                    throw new Exception("old generation not released");
                long expired=NeuralLane.Expired;
                a.Write(signal);stalled.Prepare(mic,reference,10,81,5,Stopwatch.GetTimestamp()-1);
                check(SpinWait.SpinUntil(()=>{if(stalled.Take(81,5)!=null)throw new Exception("late audio escaped");return NeuralLane.Expired>expired;},1500),
                    $"isolated worker {ms} ms, late and cancelled frames rejected");
            }finally{release.Set();stalled.Stop(true);good.Stop(true);}
        }
    }
}
