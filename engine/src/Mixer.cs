using System.Diagnostics;
namespace FDMixer;

internal record Feed(int Row,ISampleBuffer Buffer);
internal record Destination(int Bus,ISampleBuffer Buffer,bool IsMonitor=false);
internal record Wiring(Feed[] Feeds, Destination[] Outputs, string[] Errors);
internal readonly record struct InputDelay(double Capture,double Queue,double Frame,double Model,EffectTimes Effects,double Other,long Missed=0,ReserveInfo Reserve=default,double Level=0,BlockStats Blocks=default)
{
    public double Total()=>Capture+Queue+Frame+Model+Effects.Total()+Other;
}
internal readonly record struct OutputDelay(double Mix,double Queue,double Render,double Padding=-1,long Underruns=0,long Dropped=0,int Reason=0,ReserveInfo Reserve=default,double Level=0,int DeviceFrames=-1,int PeriodFrames=0,int CapacityFrames=0,int AfterFrames=-1)
{
    public double Total()=>Mix+Queue+Render;
}
internal record DelayDetails(int Revision,InputDelay?[] Inputs,OutputDelay?[] Outputs,long SampleMs=0,long Route=0,string Unit="ms");
internal record Meters(float[] Peaks, int[] Thresholds, string? Error, int[] LatencyMs,DelayDetails Details);

internal sealed class Mixer : IDisposable
{
    // Buses 0..4 hold virtual microphone mixes. Buses 5..6 mirror processed physical inputs.
    readonly float[][] rows=Buffers(8), buses=Buffers(7);
    readonly float[] lastPlayback=new float[960];
    int monitorMs;
    internal int neuralLead=5;
    readonly Processor[] simple=Enumerable.Range(0,8).Select(_=>new Processor()).ToArray();
    void ReleaseProcessor(int i)
    {
        if(processors[i] is not {} processor)return;
        if(ReferenceEquals(processor,simple[i]))processor.ResetSimple();
        else processor.Dispose();
        processors[i]=null;
    }
    readonly Processor?[] processors=new Processor[8];
    readonly bool[] active=new bool[8];
    readonly float[] peaks=new float[13];
    readonly float[] stereo=new float[16];
    internal struct Envelope
    {
        long until,last;
        float value;
        internal float Step(float peak,bool reset,long now,int holdMs=60)
        {
            if(reset){this=default;return 0;}
            if(peak>=value){value=peak;until=now+holdMs;}
            else if(now>until)
                value=Math.Max(peak,value*MathF.Pow(.91f,(now-Math.Max(last,until))/10f));
            last=now;
            return value<.001f?0:value;
        }
    }
    readonly Envelope[] envelopes=new Envelope[16];
    long meterTime,sampleTime,route;
    readonly long[] rowStart=new long[8], missed=new long[8];
    public bool ReadPeaks(float[] destination)
    {
        bool changed=false;
        for(int k=0;k<stereo.Length;k++)
        {
            float v=MathF.Round(Volatile.Read(ref stereo[k]),4);
            if(destination[k]==v)continue;
            destination[k]=v;
            changed=true;
        }
        return changed;
    }
    void Meter(int k,float peak,bool reset)
    {
        Volatile.Write(ref stereo[k],envelopes[k].Step(peak,reset,meterTime));
    }
    readonly int[] thresholds=new int[8];
    readonly int[] idle=new int[8];
    // Inputs 0..7 end at the processed speaker. 8..12 and 13 are incremental
    // costs for the five recording queues and the physical monitor respectively.
    readonly int[] latency=Enumerable.Repeat(-1,14).ToArray();
    readonly InputDelay?[] inputs=new InputDelay?[8];
    readonly OutputDelay?[] outputs=new OutputDelay?[6];
    readonly EffectTimes[] frameTimes=new EffectTimes[8], effectAverage=new EffectTimes[8];
    readonly double[] otherAverage=new double[8];
    int revision;
    readonly long[] readers=new long[5];
    int latencyTick;
    double mixMs;
    readonly string?[] errors=new string?[8];
    readonly bool realtime;
    readonly Action? beforeNeural;
    readonly BlockStats[] published=new BlockStats[8];
    readonly BlockStats[] reported=new BlockStats[8];
    long reportRoute;
    internal void ReportBlocks(){
        Span<BlockStats> copy=stackalloc BlockStats[8];
        int v=Volatile.Read(ref revision);
        if((v&1)!=0)return;
        long epoch=route;
        published.AsSpan().CopyTo(copy);
        Thread.MemoryBarrier();
        if(v!=Volatile.Read(ref revision))return;
        if(epoch!=reportRoute){Array.Clear(reported);reportRoute=epoch;}
        for(int i=0;i<8;i++){
            var a=copy[i];var b=reported[i];
            if(a.Missing!=b.Missing||a.Late!=b.Late||a.RateDelta!=b.RateDelta||a.State!=b.State){
                FlowLog.Core.Write("audio","block",$"route={epoch} source={i} seq={b.Sequence+1}..{a.Sequence} state={a.State} real={a.Real-b.Real} missing={a.Missing-b.Missing} silence={a.Silence-b.Silence} correction={a.RateDelta-b.RateDelta} muted={a.Muted-b.Muted} lateBlocks={a.Late-b.Late} addedMs=0");
            }
            reported[i]=a;
        }
    }
    readonly AudioBlockStatus[] status=new AudioBlockStatus[8];
    internal BlockStats Stats(int source)=>status[source].Value;
    long sequence;
    readonly NeuralLane?[] lanes=new NeuralLane?[8];
    readonly double[] modelDelay=new double[8];
    readonly double[] sampledQueue=new double[8];
    MixerState current=null!;
    readonly NeuralLane?[] staged=new NeuralLane?[8];
    readonly bool stagedWorkers;
    // Single control-side producer, render claims ownership by exchange.
    // No model creation, thread startup or waiting on the live mix clock.
    internal void SupplyLanes(MixerState state,Wiring plan)
    {
        for(int i=6;i<8;i++){
            var speaker=state.Speakers[i];
            ISampleBuffer? input=null;
            if(Neural(speaker)&&Needed(state,plan,i))
                foreach(var feed in plan.Feeds)if(feed.Row==i){input=feed.Buffer;break;}
            var queued=Volatile.Read(ref staged[i]);
            if(queued!=null){
                if(input!=null&&queued.Matches(input)&&queued.Compatible(speaker))continue;
                Interlocked.Exchange(ref staged[i],null)?.Stop(false);
            }
            var live=Volatile.Read(ref lanes[i]);
            if(input==null||live!=null&&live.Matches(input)&&live.Compatible(speaker))continue;
            Volatile.Write(ref staged[i],new NeuralLane(i,input,speaker,beforeNeural));
        }
    }
    internal void CancelStaged(){
        for(int i=6;i<8;i++)Interlocked.Exchange(ref staged[i],null)?.Stop(false);
    }
    public Mixer(bool realtime=false,Action? beforeNeural=null,bool stagedWorkers=false)
    {
        AudioTiming.Warm();
        this.realtime=realtime;
        this.beforeNeural=beforeNeural;
        this.stagedWorkers=stagedWorkers;
    }

    internal void WarmRender()
    {
        // Exercise the complete simple send path with zeroes, no devices or AI.
        var source=new AudioRing();
        var sink=new AudioRing();
        Tick(new MixerState(),new([new(0,source)],[new(0,sink,true)],[]));
        latencyTick=0;
        mixMs=0;
        Array.Clear(idle);
        Array.Clear(otherAverage);
    }
    static bool Neural(Speaker s)=>s.Active&&s.PhysicalMic&&s.Fx&&(s.Ai||s.Echo);
    readonly int[] unused=new int[8];
    internal static bool Needed(MixerState state,Wiring plan,int i)
    {
        var s=state.Speakers[i];
        if(!s.Active||s.Gain==0)return false;
        foreach(var output in plan.Outputs)
        {
            if(output.Bus>=5)
            {
                if(s.Mic&&s.Mirror&&output.Bus==i-1)return true;
                continue;
            }
            var mix=state.Mixes[output.Bus];
            if(mix.Enabled&&s.Sends.TryGetValue(mix.Id,out var send)&&send.Audible)return true;
        }
        return false;
    }
    internal static int LeadMs(MixerState state,Wiring plan){
        foreach(var f in plan.Feeds)
            if(Neural(state.Speakers[f.Row])&&Needed(state,plan,f.Row)&&f.Buffer.BufferedMs<10)return 5;
        return 9;
    }
    public static bool HasNeural(MixerState state,Wiring plan)
    {
        foreach(var feed in plan.Feeds)if(Neural(state.Speakers[feed.Row])&&Needed(state,plan,feed.Row))return true;
        return false;
    }

    // The mix clock pulls neural inputs half a frame early. Only the private
    // copies go to workers. Device reads and writes stay on the mix clock.
    Wiring? lastPlan;
    readonly bool[] fadeIn=new bool[8];
    readonly float[] monitorFade=new float[960];
    bool fadeMonitor;

    // Ramp the first 5 ms of new material only. Prefill silence must not consume the ramp.
    static void Fade(float[] samples,ref bool pending)
    {
        if(!pending)return;
        int first=0;
        while(first<samples.Length&&samples[first]==0&&samples[first+1]==0)first+=2;
        if(first==samples.Length)return;
        int length=Math.Min(480,samples.Length-first);
        for(int i=0;i<length;i+=2)
        {
            float gain=(i+2)/(float)length;
            samples[first+i]*=gain;
            samples[first+i+1]*=gain;
        }
        pending=false;
    }
    static bool Contains(Wiring plan,Feed source)
    {
        foreach(var f in plan.Feeds)if(f==source)return true;
        return false;
    }
    static bool Contains(Wiring plan,Destination dest)
    {
        foreach(var d in plan.Outputs)if(d==dest)return true;
        return false;
    }
    // Run on the mix clock before reading the first sample of a new generation.
    internal void Transition(Wiring plan)
    {
        var prior=lastPlan;
        if(ReferenceEquals(plan,prior))return;
        lastPlan=plan;
        Interlocked.Increment(ref revision);
        route++;
        Array.Clear(status);Array.Clear(published);
        sampleTime=0;
        Array.Clear(inputs);Array.Clear(outputs);Array.Fill(latency,-1);
        Array.Clear(missed);Array.Clear(effectAverage);Array.Clear(otherAverage);
        mixMs=0;latencyTick=0;
        Interlocked.Increment(ref revision);
        if(prior==null)return;
        foreach(var f in prior.Feeds)
        {
            if(Contains(plan,f))continue;
            int i=f.Row;
            lanes[i]?.Stop(false);
            lanes[i]=null;
            ReleaseProcessor(i);
            peaks[i]=0;
            idle[i]=unused[i]=0;
            Meter(i*2,0,true);
            Meter(i*2+1,0,true);
            f.Buffer.Clear();
        }
        foreach(var f in plan.Feeds)
            if(!Contains(prior,f)){f.Buffer.Clear();fadeIn[f.Row]=true;}
        foreach(var d in prior.Outputs)
            if(!Contains(plan,d))
            {
                d.Buffer.Clear();
                if(d.IsMonitor){
                    Array.Clear(lastPlayback);monitorMs=0;
                    for(int i=6;i<8;i++)if(lanes[i]?.UsesEcho==true)lanes[i]!.Suspend();
                }
            }
        foreach(var d in plan.Outputs)
            if(!Contains(prior,d)){d.Buffer.Clear();if(d.IsMonitor)fadeMonitor=true;}
    }

    public void PrepareNeural(MixerState state,Wiring plan,long due=long.MaxValue)
    {
        foreach(var feed in plan.Feeds)
        {
            int i=feed.Row;
            var speaker=state.Speakers[i];
            if(!Neural(speaker)||!Needed(state,plan,i))continue;
            if(lanes[i] is {} old && (!old.Matches(feed.Buffer)||!old.Compatible(speaker)))
            {
                old.Stop(false);
                lanes[i]=null;
            }
            var lane=lanes[i];
            if(lane==null){
                lane=stagedWorkers?Interlocked.Exchange(ref staged[i],null):new NeuralLane(i,feed.Buffer,speaker,beforeNeural);
                if(lane==null||!lane.Matches(feed.Buffer)||!lane.Compatible(speaker)){
                    lane?.Stop(false);
                    Array.Clear(rows[i]);
                    int frames=feed.Buffer.Pull(rows[i])/2;
                    status[i].Count(sequence+1,frames,feed.Buffer.InputReady);
                    Array.Clear(rows[i]);
                    continue;
                }
                Volatile.Write(ref lanes[i],lane);
            }
            if(due!=long.MaxValue && feed.Buffer is AudioRing {BufferedCapture:true} ring && !speaker.Echo)
                lane.Schedule(ring,speaker,sequence+1,route,due,state.Buffers.Mic.Auto?
                    state.Buffers.Profile switch{"stable"=>3,"balanced"=>2,_=>1}:1);
            else lane.Prepare(speaker,lastPlayback,monitorMs,sequence+1,route,due);
        }
    }

    void TakeNeural(int i)
    {
        var s=current.Speakers[i];
        ReleaseProcessor(i);
        idle[i]=0;
        peaks[i]*=.91f;
        var result=lanes[i]?.Take(sequence,route);
        if(lanes[i] is {Priming:true}){frameTimes[i]=default;return;}
        if(lanes[i] is {} lane && lane.Expected==sequence)status[i].Count(sequence,lane.ValidFrames,lane.ReadyInput);
        if(result is not {} frame)
        {
            frameTimes[i]=default;
            
            lanes[i]?.NoteResult(false);
            status[i].Mark(sequence,BlockState.Late);
            missed[i]++;modelDelay[i]=0;
            if(lanes[i]?.Loading!=false&&errors[i]==null)errors[i]=s.Id+" · 正在准备音效";
            return;
        }
        lanes[i]?.NoteResult(true);
        frame.Audio.CopyTo(rows[i],0);
        if(frame.Error!=null)status[i].Mark(sequence,BlockState.Fault);
        errors[i]=frame.Error;
        thresholds[i]=s.Auto?frame.Threshold:s.Threshold;
        modelDelay[i]=frame.Delay;
        sampledQueue[i]=frame.Queue;
        frameTimes[i]=frame.Times;
        rowStart[i]=frame.Started;
    }
    string? error;
    static float[][] Buffers(int n)=>Enumerable.Range(0,n).Select(_=>new float[960]).ToArray();
    public Meters Levels()
    {
        // The reader retries if the audio thread was publishing a new sample.
        // The audio thread never waits for a UI read or allocates a snapshot.
        var ms=new int[14];
        var rows=new InputDelay?[8];
        var paths=new OutputDelay?[6];
        int version;
        long when,generation;
        do
        {
            version=Volatile.Read(ref revision);
            when=sampleTime;generation=route;
            latency.CopyTo(ms,0);inputs.CopyTo(rows,0);outputs.CopyTo(paths,0);
            Thread.MemoryBarrier();
        }while((version&1)!=0 || version!=Volatile.Read(ref revision));
        return new((float[])peaks.Clone(),(int[])thresholds.Clone(),error,ms,new(version,rows,paths,when,generation));
    }
    [System.Runtime.CompilerServices.MethodImpl(System.Runtime.CompilerServices.MethodImplOptions.AggressiveOptimization)]
    static float Limit(float[] signal,float gain)
    {
        float peak=0;
        foreach(ref var x in signal.AsSpan())
        {
            x=float.IsFinite(x)?Math.Clamp(x*gain,-1,1):0;
            peak=Math.Max(peak,Math.Abs(x));
        }
        return peak;
    }
    // Compile the two sample loops at full optimization before live rendering.
    [System.Runtime.CompilerServices.MethodImpl(System.Runtime.CompilerServices.MethodImplOptions.AggressiveOptimization)]
    public void Tick(MixerState state,Wiring plan)
    {
        long started=Stopwatch.GetTimestamp();
        sequence++;
        meterTime=realtime?Environment.TickCount64:meterTime+10;
        Array.Clear(active);
        foreach(var row in rows) Array.Clear(row);
        foreach(var bus in buses) Array.Clear(bus);
        foreach(var feed in plan.Feeds)
        {
            int index=feed.Row;
            // Offline diagnostics can intentionally omit all output devices.
            if((realtime||plan.Outputs.Length!=0)&&!Needed(state,plan,index))
            {
                status[index].Mark(sequence,BlockState.Muted);
                feed.Buffer.AddTo(rows[index]);
                Array.Clear(rows[index]);
                if(unused[index]==0)lanes[index]?.Suspend();
                unused[index]=Math.Min(20,unused[index]+1);
                continue;
            }
            if(unused[index]>0){fadeIn[index]=true;unused[index]=0;}
            active[index]=true;
            rowStart[index]=Stopwatch.GetTimestamp();
            if(realtime && Neural(state.Speakers[feed.Row]))
            {
                if(lanes[feed.Row] is {} old && !old.Matches(feed.Buffer))
                {
                    old.Stop(false);
                    lanes[feed.Row]=null;
                }
            }
            else
            {
                int received=feed.Buffer.Pull(rows[index]);
                status[index].Count(sequence,received/2,feed.Buffer.InputReady,feed.Buffer.RateDelta/2);
                sampledQueue[index]=feed.Buffer.QueueMs;
            }
        }
        monitorMs=0;
        foreach(var output in plan.Outputs)
            if(output.IsMonitor&&output.Buffer is IMonitorOutput monitor)monitorMs=monitor.Status.PlaybackMs;
        long sampled=Stopwatch.GetTimestamp();
        current=state;
        for(int i=0;i<8;i++)
        {
            if(unused[i]>0)
            {
                if(unused[i]>=20){lanes[i]?.Stop(false);lanes[i]=null;}
                ReleaseProcessor(i);
                peaks[i]=0;modelDelay[i]=0;
                frameTimes[i]=effectAverage[i]=default;
                errors[i]=null;
                continue;
            }
            if(realtime && active[i] && Neural(state.Speakers[i]))TakeNeural(i);
            else
            {
                lanes[i]?.Stop(false);
                lanes[i]=null;
                
                ProcessRow(i);
                modelDelay[i]=processors[i]?.DelayMs??0;
            }
        }
        long processed=Stopwatch.GetTimestamp();

        error=null;
        int written=0;
        for(int i=0;i<8;i++)
        {
            var s=state.Speakers[i];
            error??=errors[i];
            if(!active[i] || !s.Active)
            {
                Meter(i*2,0,true);Meter(i*2+1,0,true);
                continue;
            }
            // Worker time is charged only to its own input, excluding time
            // already counted as effects computation.
            var cost=frameTimes[i];
            var avg=effectAverage[i];
            static double Smooth(double last,double now)=>now==0||last==0?now:last+.1*(now-last);
            effectAverage[i]=new(Smooth(avg.Web,cost.Web),Smooth(avg.Denoise,cost.Denoise),
                Smooth(avg.Eq,cost.Eq),Smooth(avg.Gate,cost.Gate));
            otherAverage[i]=Smooth(otherAverage[i],Math.Max(0,Stopwatch.GetElapsedTime(rowStart[i],processed).TotalMilliseconds-cost.Total()));
            var row=rows[i];
            Fade(row,ref fadeIn[i]);
            float gainIn=s.Gain,peakL=0,peakR=0;
            for(int k=0;k<row.Length;k+=2)
            {
                float l=row[k],r=row[k+1];
                row[k]=float.IsFinite(l)?Math.Clamp(l*gainIn,-1,1):0;
                row[k+1]=float.IsFinite(r)?Math.Clamp(r*gainIn,-1,1):0;
                peakL=Math.Max(peakL,Math.Abs(row[k]));
                peakR=Math.Max(peakR,Math.Abs(row[k+1]));
            }
            Meter(i*2,peakL,gainIn==0);Meter(i*2+1,peakR,gainIn==0);
            peaks[i]=Math.Max(peaks[i],Math.Max(peakL,peakR));
            if(s.Mic&&s.Mirror) row.CopyTo(buses[i-1],0);
            for(int j=0;j<5;j++)
            {
                var mix=state.Mixes[j];
                if(!mix.Enabled || !s.Sends.TryGetValue(mix.Id,out var send) || !send.Audible) continue;
                written|=1<<j;
                var target=buses[j];
                float gain=send.Gain;
                float left=gain*(send.Left/100f), right=gain*(send.Right/100f);
                for(int k=0;k<row.Length;k+=2)
                {
                    target[k]+=row[k]*left;
                    target[k+1]+=row[k+1]*right;
                }
            }
        }
        for(int j=0;j<5;j++) peaks[j+8]=Math.Max(peaks[j+8]*.91f,(written&(1<<j))!=0?Limit(buses[j],1):0);
        long mixed=Stopwatch.GetTimestamp();
        mixMs+=.1*(Stopwatch.GetElapsedTime(processed).TotalMilliseconds-mixMs);
        if(latencyTick++%10==0)SampleLatency(state,plan);
        Array.Clear(lastPlayback);
        foreach(var d in plan.Outputs)
        {
            var block=buses[d.Bus];
            if(d.IsMonitor&&fadeMonitor)
            {
                block.CopyTo(monitorFade,0);
                block=monitorFade;
                Fade(block,ref fadeMonitor);
            }
            d.Buffer.Write(block);
            if(d.IsMonitor)
            {
                block.CopyTo(lastPlayback,0);
            }
        }
        if(realtime)
        {
            long done=Stopwatch.GetTimestamp();
            AudioTiming.Input.Add(sampled-started);
            AudioTiming.Effects.Add(processed-sampled);
            AudioTiming.Mix.Add(mixed-processed);
            AudioTiming.Output.Add(done-mixed);
            AudioTiming.Frame.Add(done-started);
        }
    }
    // Sample after consuming input and before writing output. No audio copies,
    // device queries or allocations. Worker inputs carry their original queue sample.
    void SampleLatency(MixerState state,Wiring plan)
    {
        int activeMixes=0;
        static double Queue(double? last,double now)=>last is double prev?prev+.25*(now-prev):now;
        Span<InputDelay?> nextInputs=stackalloc InputDelay?[8];
        Span<OutputDelay?> nextOutputs=stackalloc OutputDelay?[6];
        nextInputs.Clear();nextOutputs.Clear();
        foreach(var feed in plan.Feeds)
        {
            int i=feed.Row;
            var s=state.Speakers[i];
            if(!s.Active||s.Gain<=0||peaks[i]<.00001f)continue;
            double model=Neural(s)?modelDelay[i]:0;
            double queued=sampledQueue[i];
            // Half a 10 ms frame on average, plus configured WASAPI buffer budgets.
            nextInputs[i]=new InputDelay(s.Mic && feed.Buffer is AudioRing capture?capture.CaptureBudget:0,Queue(inputs[i]?.Queue,queued),
                Neural(s)?neuralLead+(lanes[i]?.ExtraMs??0):5,model,effectAverage[i],otherAverage[i],missed[i],feed.Buffer.Reserve,queued,status[i].Value);
            for(int j=0;j<5;j++)
            {
                var mix=state.Mixes[j];
                if(mix.Enabled&&s.Sends.TryGetValue(mix.Id,out var send)&&send.Audible)
                    activeMixes|=1<<j;
            }
        }
        foreach(var d in plan.Outputs)
        {
            if(d.Bus>=5)continue; // The extra microphone mirrors aren't mix destinations.
            if(!d.IsMonitor)
            {
                long read=d.Buffer.ReadPosition,prior=readers[d.Bus];
                readers[d.Bus]=read;
                if(read>=0&&read==prior)continue;
            }
            if((activeMixes&(1<<d.Bus))==0)continue;
            int k=d.IsMonitor?5:d.Bus;
            var ring=d.IsMonitor?(d.Buffer as IMonitorOutput)?.Status:null;
            double level=d.Buffer.QueueMs;
            int padding=ring?.PaddingSamples??-1;
            nextOutputs[k]=new OutputDelay(mixMs,Queue(outputs[k]?.Queue,level),d.IsMonitor?monitorMs:0,
                padding>=0?padding/96d:-1,ring?.Underruns??0,(ring?.DroppedSamples??0)/2,ring?.LastReason??0,d.Buffer.Reserve,level,padding>=0?padding/2:-1,ring?.PeriodFrames??0,ring?.CapacityFrames??0,ring?.AfterFrames??-1);
        }
        Interlocked.Increment(ref revision);
        for(int i=0;i<8;i++)published[i]=status[i].Value;
        sampleTime=Environment.TickCount64;
        nextInputs.CopyTo(inputs);nextOutputs.CopyTo(outputs);
        for(int i=0;i<8;i++)latency[i]=inputs[i] is {} row?(int)Math.Round(row.Total()):-1;
        for(int i=0;i<6;i++)latency[8+i]=outputs[i] is {} path?(int)Math.Round(path.Total()):-1;
        Interlocked.Increment(ref revision);
    }
    void ProcessRow(int i)
    {
        var s=current.Speakers[i];
        var row=rows[i];
        thresholds[i]=s.Threshold;
        errors[i]=null;
        frameTimes[i]=default;
        if(!active[i]||!s.Active){effectAverage[i]=default;otherAverage[i]=0;}
        peaks[i]*=.91f;
        if(!active[i] || !s.Active || !s.Fx || (!Processor.Enabled(s)&&processors[i]?.Equalizing!=true))
        {
            ReleaseProcessor(i);
            idle[i]=0;
            return;
        }
        if(!s.Eq&&idle[i]>45)processors[i]?.ClearEq();
        if(row.AsSpan().IndexOfAnyExcept(0f)>=0) idle[i]=0;
        else if(++idle[i]>45)
        {
            if(processors[i]!=null && s.Auto) thresholds[i]=processors[i]!.Threshold;
            return;
        }
        try
        {
            var chain=processors[i]??=realtime?simple[i]:new Processor();
            frameTimes[i]=chain.Process(row,lastPlayback,s,monitorMs);
            thresholds[i]=chain.Threshold;
        }
        catch(Exception e)
        {
            errors[i]=s.Id+" 音效异常 · "+e.GetBaseException().Message;
            if(s.PhysicalMic&&s.Ai)Array.Clear(row);
        }
    }
    public void Dispose()
    {
        CancelStaged();
        foreach(var lane in lanes)lane?.Stop(true);
        for(int i=0;i<8;i++){ReleaseProcessor(i);simple[i].Dispose();}
    }
}
