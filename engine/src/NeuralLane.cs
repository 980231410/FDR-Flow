using System.Diagnostics;

namespace FDMixer;

// One producer (mix clock), one processor. Neither an overdue inference nor a
// slow model load may hold up the render deadline of the other seven inputs.
internal sealed class NeuralLane
{
    internal sealed class Frame
    {
        public readonly float[] Audio=new float[960];
        public long Started,Sequence,Route,Due,Completed;
        public int Source,ValidFrames,Epoch;
        public bool Reset;
        public int Phase,Playback;
        public readonly float[] Reference=new float[960];
        public Speaker Settings=null!;
        public long Dispatch,CpuStart;
        public double Queue;
        public int Threshold;
        public double Delay;
        public EffectTimes Times;
        public string? Error;
    }
    [System.Runtime.InteropServices.DllImport("kernel32.dll")]
    static extern bool GetThreadTimes(nint thread,out long created,out long exited,out long kernel,out long user);
    static long Cpu()=>GetThreadTimes(-2,out _,out _,out long k,out long u)?k+u:0;
    static readonly bool trace=RealtimeDiagnostics.Enabled;
    public static long DispatchMax,WorkMax,CpuMax,ShortBudget,StreakMax,Queued;
    int streak;
    static void Peak(ref long counter,long n){
        long old;
        while(n>(old=Volatile.Read(ref counter))&&Interlocked.CompareExchange(ref counter,n,old)!=old){}
    }
    internal void NoteResult(bool valid){if(valid)streak=0;else Peak(ref StreakMax,++streak);}
    static long Us(long t)=>t*1000000/Stopwatch.Frequency;
    readonly AutoResetEvent wake=new(false);
    readonly TaskCompletionSource finished=new(TaskCreationOptions.RunContinuationsAsynchronously);
    readonly Action? beforeProcess;
    public static long Submitted,Missed,Prepared,PreparationTicks;
    public volatile bool Loading=true;
    readonly bool model,echo;
    readonly string initialMode;
    readonly int inputGeneration;
    readonly ISampleBuffer input;
    int idle;
    readonly Frame[] slots=[new(),new(),new(),new(),new(),new()];
    AudioRing? capture;
    int advance;
    internal int Epoch;
    long firstSequence;
    public bool Priming=>advance>0 && expected<firstSequence;
    public int ExtraMs=>advance*10;
    public void NotifyCapture(){
        try{wake.Set();}catch(ObjectDisposedException){}
    }
    void Detach(){
        if(capture is {} c)Interlocked.CompareExchange(ref c.Consumer,null,this);
    }
    // Single writer for each sequence. Only the worker drains live input.
    // Mix owns the slot until Prepare recycles it after Take.
    public void Schedule(AudioRing ring,Speaker speaker,long sequence,long route,long due,int depth){
        if(expected==sequence && expectedRoute==route && !discard)return;
        bool restart=discard || expectedRoute!=route || sequence!=expected+1 || advance==0;
        if(restart){
            Suspend();
            capture=ring;
            advance=depth;
            firstSequence=sequence+depth;
            Volatile.Write(ref ring.Consumer,this);
        }
        expected=sequence;expectedRoute=route;
        selected=null;ValidFrames=0;
        Frame? free=null;
        foreach(var f in slots){
            int phase=Volatile.Read(ref f.Phase);
            if(phase==Processing)continue;
            if(phase!=Idle && (restart||f.Sequence<sequence||f.Route!=route)){
                if(Interlocked.CompareExchange(ref f.Phase,Idle,phase)!=phase)continue;
                if(!restart)Interlocked.Increment(ref Expired);
                phase=Idle;
            }
            if(phase==Idle)free??=f;
        }
        if(free==null){Interlocked.Increment(ref Busy);return;}
        free.Epoch=Epoch;free.Source=source;free.Sequence=sequence+advance;free.Route=route;
        free.Settings=speaker;free.Due=due+advance*(Stopwatch.Frequency/100);
        free.Reset=discard && hadCapture;discard=false;hadCapture=true;
        free.Started=Stopwatch.GetTimestamp();
        Interlocked.Increment(ref Submitted);
        Volatile.Write(ref free.Phase,QueuedPhase);
        wake.Set();
    }
    bool hadCapture;
    Frame? Next(){
        Frame? first=null;
        foreach(var f in slots)
            if(Volatile.Read(ref f.Phase)==QueuedPhase && (first==null||f.Sequence<first.Sequence))first=f;
        if(first==null||Interlocked.CompareExchange(ref first.Phase,Processing,QueuedPhase)!=QueuedPhase)return null;
        if(capture is {} c){
            Array.Clear(first.Audio);
            while(!stopping&&Volatile.Read(ref Epoch)==first.Epoch&&Volatile.Read(ref c.Consumer)==this&&Matches(c)){
                if(Stopwatch.GetTimestamp()>first.Due)break;
                if(c.PullVoice(this,first.Epoch,first.Audio)){
                    first.ValidFrames=480;first.Queue=c.QueueMs;
                    return first;
                }
                wake.WaitOne(10);
            }
            first.ValidFrames=0;
            first.Times=default;first.Error=null;first.Delay=0;first.Queue=0;
            first.Completed=Stopwatch.GetTimestamp();
            Volatile.Write(ref first.Phase,Ready);
            NotifyCapture();
            return null;
        }
        return first;
    }
    Frame? selected;
    readonly float[] skip=new float[960];
    readonly int source;
    bool discard;
    long expected,expectedRoute;
    public long Expected=>expected;
    public bool UsesEcho=>echo;
    public bool ReadyInput=>input.InputReady;
    public int ValidFrames {get;private set;}
    public static long Expired,Cancelled,Busy;
    public void Suspend(){
        Interlocked.Increment(ref Epoch);Detach();
        foreach(var f in slots){
            int prior=Interlocked.CompareExchange(ref f.Phase,Idle,QueuedPhase);
            if(!discard&&prior!=Idle)Interlocked.Increment(ref Cancelled);
        }
        selected=null;
        discard=true;
    }
    const int Idle=0, Processing=1, Ready=2;
    const int QueuedPhase=3;
    volatile bool stopping;

    public NeuralLane(int row,ISampleBuffer input,Speaker config,Action? beforeProcess=null)
    {
        source=row;this.input=input;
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
    public void Prepare(Speaker speaker,float[] lastPlayback,int monitorMs,long sequence=0,long route=0,long due=long.MaxValue)
    {
        if(sequence!=0&&sequence==expected&&expectedRoute==route)return;
        expected=sequence;expectedRoute=route;
        selected=null;
        foreach(var slot in slots){
            int phase=Volatile.Read(ref slot.Phase);
            if(phase==Ready||phase==QueuedPhase){
                if(Interlocked.CompareExchange(ref slot.Phase,Idle,phase)!=phase)continue;
                if(!discard)Interlocked.Increment(ref Expired);
            }
            if(Volatile.Read(ref slot.Phase)==Idle)selected??=slot;
        }
        if(selected==null){
            Array.Clear(skip);ValidFrames=input.Pull(skip)/2;
            Interlocked.Increment(ref Busy);return;
        }
        var work=selected;
        if(Volatile.Read(ref slots[0].Phase)==Processing||Volatile.Read(ref slots[1].Phase)==Processing)
            Interlocked.Increment(ref Queued);
        work.Source=source;work.Sequence=sequence;work.Route=route;work.Due=due;
        Interlocked.Increment(ref Submitted);
        work.Reset=discard;discard=false;
        work.Started=Stopwatch.GetTimestamp();
        Array.Clear(work.Audio);
        ValidFrames=work.ValidFrames=input.Pull(work.Audio)/2;
        work.Queue=input.QueueMs;
        work.Settings=speaker;
        work.Playback=monitorMs;
        if(due!=long.MaxValue&&due-work.Started<Stopwatch.Frequency/200)Interlocked.Increment(ref ShortBudget);
        if(speaker.Mic && speaker.Echo)lastPlayback.CopyTo(work.Reference,0);
        Volatile.Write(ref work.Phase,QueuedPhase);
        wake.Set();
    }

    // Called by the mix clock only. The returned frame remains owned by that
    // clock until its next Prepare call.
    public Frame? Take(long sequence=0,long route=0)
    {
        if(discard||Priming)return null;
        if(advance>0){
            foreach(var f in slots)
                if(Volatile.Read(ref f.Phase)==Ready&&f.Sequence==sequence&&f.Route==route){selected=f;ValidFrames=f.ValidFrames;break;}
        }
        if(selected is not {} work||Volatile.Read(ref work.Phase)!=Ready){Interlocked.Increment(ref Missed);return null;}
        Volatile.Write(ref work.Phase,Idle);
        selected=null;
        if(work.Sequence!=sequence||work.Route!=route||!Matches(input)||work.Source!=source){
            Interlocked.Increment(ref Cancelled);return null;
        }
        if(work.Completed>work.Due || (advance>0 && work.ValidFrames!=480)){
            Interlocked.Increment(ref Expired);return null;
        }
        return work;
    }

    void Complete(Frame frame){
        frame.Completed=Stopwatch.GetTimestamp();
        if(trace){
            Peak(ref DispatchMax,Us(frame.Dispatch-frame.Started));
            Peak(ref WorkMax,Us(frame.Completed-frame.Dispatch));
            Peak(ref CpuMax,(Cpu()-frame.CpuStart)/10);
        }
        Volatile.Write(ref frame.Phase,Ready);
    }

    void Run()
    {
        nint task=0;
        var processor=new Processor();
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
            task=AudioScheduling.EnterVoice(source);
            Loading=false;
            for(;;)
            {
                if(stopping)return;
                Frame? frame=Next();
                if(frame==null){wake.WaitOne();continue;}
                var settings=frame.Settings;
                if(trace)frame.CpuStart=Cpu();
                long execution=frame.Dispatch=Stopwatch.GetTimestamp();
                if(advance>0&&frame.Due-execution<Stopwatch.Frequency/200)Interlocked.Increment(ref ShortBudget);
                AudioTiming.Dispatch.Add(execution-frame.Started);
                frame.Error=null;
                frame.Times=default;
                frame.Threshold=settings.Threshold;
                frame.Delay=0;
                try
                {
                    if(frame.Reset){
                        // Reuse the thread, never the voice history or AEC reference state.
                        processor.Dispose();
                        processor=new Processor();
                        idle=0;
                        failure=null;
                        failedMode=settings.DenoiseMode;
                        if(model){
                            try{processor.PrepareModel(failedMode,input is AudioRing {MonoCapture:true});}
                            catch(Exception ex){failure="AI 降噪重新加载失败 · "+ex.GetBaseException().Message;}
                        }
                    }
                    if(failure!=null&&settings.DenoiseMode!=failedMode){
                        failedMode=settings.DenoiseMode;
                        try{processor.PrepareModel(failedMode,input is AudioRing {MonoCapture:true});failure=null;}
                        catch(Exception ex){failure="AI 降噪加载失败，请重新选档 · "+ex.GetBaseException().Message;}
                    }
                    if(failure!=null)
                    {
                        Array.Clear(frame.Audio);
                        frame.Error=failure;
                        Complete(frame);
                        continue;
                    }
                    beforeProcess?.Invoke();
                    // Loading or a descheduled worker may exhaust this frame's budget.
                    // Never feed expired speech into the model's internal delay line.
                    if(Stopwatch.GetTimestamp()>frame.Due){Complete(frame);continue;}
                    if(!settings.Eq&&idle>45)processor.ClearEq();
                    if(frame.Audio.AsSpan().IndexOfAnyExcept(0f)>=0)idle=0;
                    else if(idle<46)idle++;
                    if(idle<=45||processor.Switching(settings))
                        frame.Times=processor.Process(frame.Audio,frame.Reference,settings,frame.Playback);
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
                Complete(frame);
            }
        }
        finally
        {
            AudioScheduling.Leave(task);
            processor.Dispose();
            wake.Dispose();
            finished.TrySetResult();
        }
    }

    public void Stop(bool wait)
    {
        stopping=true;Detach();
        // An already signalled worker may have exited before Set.
        try { wake.Set(); } catch(ObjectDisposedException) { }
        if(wait)finished.Task.Wait(1000);
    }
}
