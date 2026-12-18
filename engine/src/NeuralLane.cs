using System.Diagnostics;

namespace FDMixer;

// One producer (mix clock), one processor. Neither an overdue inference nor a
// slow model load may hold up the render deadline of the other seven inputs.
internal sealed class NeuralLane
{
    internal sealed class Frame
    {
        public readonly float[] Audio=new float[960];
        public long Started;
        public double Queue;
        public int Threshold;
        public double Delay;
        public EffectTimes Times;
        public string? Error;
    }
    readonly float[] reference=new float[960];
    readonly AutoResetEvent wake=new(false);
    readonly TaskCompletionSource finished=new(TaskCreationOptions.RunContinuationsAsynchronously);
    readonly Action? beforeProcess;
    public static long Submitted,Missed,Prepared,PreparationTicks;
    public volatile bool Loading=true;
    readonly bool model,echo;
    readonly string initialMode;
    readonly int inputGeneration;
    readonly ISampleBuffer input;
    Speaker settings=null!;
    int playbackMs,idle;
    Frame work=new(),held=new();
    bool hasHeld;
    const int Idle=0, Processing=1, Ready=2;
    int phase;
    volatile bool stopping;

    public NeuralLane(int row,ISampleBuffer input,Speaker config,Action? beforeProcess=null)
    {
        this.input=input;
        inputGeneration=input is AudioRing ring?Volatile.Read(ref ring.Generation):0;
        this.beforeProcess=beforeProcess;
        initialMode=config.DenoiseMode;
        model=config.PhysicalMic&&config.Ai&&config.Strength>0;
        echo=config.Mic&&config.Echo;
        _=Task.Run(()=>{
            var thread=new Thread(Run){Name="FDR · DSP "+row,IsBackground=true,Priority=ThreadPriority.AboveNormal};
            thread.Start();
        });
    }

    public bool Compatible(Speaker s)=>model==(s.Ai&&s.Strength>0)&&echo==(s.Mic&&s.Echo);
    public bool Matches(ISampleBuffer buffer)=>ReferenceEquals(input,buffer)&&
        (buffer is not AudioRing ring||Volatile.Read(ref ring.Generation)==inputGeneration);
    public void Prepare(Speaker speaker,float[] lastPlayback,int monitorMs)
    {
        var state=Volatile.Read(ref phase);
        if(state==Processing || hasHeld)return;
        if(state==Ready)
        {
            // A frame missed its deadline. Retain it in sequence while the
            // worker processes the next one, never build up a backlog of jobs.
            (held,work)=(work,held);
            hasHeld=true;
        }
        Interlocked.Increment(ref Submitted);
        work.Started=Stopwatch.GetTimestamp();
        Array.Clear(work.Audio);
        input.AddTo(work.Audio);
        work.Queue=input.QueueMs;
        settings=speaker;
        playbackMs=monitorMs;
        if(speaker.Mic && speaker.Echo)lastPlayback.CopyTo(reference,0);
        Volatile.Write(ref phase,Processing);
        wake.Set();
    }

    // Called by the mix clock only. The returned frame remains owned by that
    // clock until its next Prepare call.
    public Frame? Take()
    {
        if(hasHeld)
        {
            hasHeld=false;
            if(Volatile.Read(ref phase)==Ready && held.Audio.AsSpan().IndexOfAnyExcept(0f)<0)
            {
                // Catch up in a silent gap, without cutting speech.
                Volatile.Write(ref phase,Idle);
                return work;
            }
            return held;
        }
        if(Volatile.Read(ref phase)!=Ready){Interlocked.Increment(ref Missed);return null;}
        Volatile.Write(ref phase,Idle);
        return work;
    }

    void Run()
    {
        using var processor=new Processor();
        try
        {
            long started=Stopwatch.GetTimestamp();
            string? failure=null;string failedMode=initialMode;
            if(model&&!stopping)
            {
                try {processor.PrepareModel(initialMode,input is AudioRing {MonoCapture:true});}
                catch(Exception ex){failure="AI 降噪加载失败，请检查模型并重新开启 · "+ex.GetBaseException().Message;}
            }
            Interlocked.Add(ref PreparationTicks,Stopwatch.GetTimestamp()-started);
            Interlocked.Increment(ref Prepared);
            Loading=false;
            for(;;)
            {
                wake.WaitOne();
                if(stopping)return;
                var frame=work;
                long execution=Stopwatch.GetTimestamp();
                AudioTiming.Dispatch.Add(execution-frame.Started);
                frame.Error=null;
                frame.Times=default;
                frame.Threshold=settings.Threshold;
                frame.Delay=0;
                try
                {
                    if(failure!=null&&settings.DenoiseMode!=failedMode){
                        failedMode=settings.DenoiseMode;
                        try{processor.PrepareModel(failedMode,input is AudioRing {MonoCapture:true});failure=null;}
                        catch(Exception ex){failure="AI 降噪加载失败，请重新选档 · "+ex.GetBaseException().Message;}
                    }
                    if(failure!=null)
                    {
                        Array.Clear(frame.Audio);
                        frame.Error=failure;
                        Volatile.Write(ref phase,Ready);
                        continue;
                    }
                    beforeProcess?.Invoke();
                    if(!settings.Eq&&idle>45)processor.ClearEq();
                    if(frame.Audio.AsSpan().IndexOfAnyExcept(0f)>=0)idle=0;
                    else if(idle<46)idle++;
                    if(idle<=45||processor.Switching(settings))
                        frame.Times=processor.Process(frame.Audio,reference,settings,playbackMs);
                    frame.Threshold=processor.Threshold;
                    frame.Delay=processor.DelayMs;
                    frame.Error=processor.ModelError;
                }
                catch(Exception e)
                {
                    Array.Clear(frame.Audio);
                    frame.Error=settings.Id+" 音效异常 · "+e.GetBaseException().Message;
                }
                AudioTiming.Worker.Add(Stopwatch.GetTimestamp()-execution);
                Volatile.Write(ref phase,Ready);
            }
        }
        finally
        {
            wake.Dispose();
            finished.TrySetResult();
        }
    }

    public void Stop(bool wait)
    {
        stopping=true;
        // An already signalled worker may have exited before Set.
        try { wake.Set(); } catch(ObjectDisposedException) { }
        if(wait)finished.Task.Wait(1000);
    }
}
