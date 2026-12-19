using System.Runtime.InteropServices;
using NAudio.CoreAudioApi;
using NAudio.Wave;

namespace FDMixer;

// Each producer/consumer pair has its own bounded FIFO. Slow devices cannot stall other outputs.
internal sealed class AudioRing : IWaveProvider,IMonitorOutput
{
    public static readonly WaveFormat Format=WaveFormat.CreateIeeeFloatWaveFormat(48000,2);
    public WaveFormat WaveFormat=>Format;
    readonly float[] data=new float[960*25];
    int head,count;
    readonly ref struct Guard
    {
        readonly object gate;
        readonly long acquired;
        public Guard(object gate)
        {
            this.gate=gate;
            long start=System.Diagnostics.Stopwatch.GetTimestamp();
            Monitor.Enter(gate);
            acquired=System.Diagnostics.Stopwatch.GetTimestamp();
            AudioTiming.RingWait.Add(acquired-start);
        }
        public void Dispose()
        {
            Monitor.Exit(gate);
            AudioTiming.RingHeld.Add(System.Diagnostics.Stopwatch.GetTimestamp()-acquired);
        }
    }
    internal readonly RealtimeDiagnostics? Trace=RealtimeDiagnostics.Enabled?new():null;
    internal uint CallbackThread;
    internal void NoteCallback(){
        uint tid=AudioScheduling.GetCurrentThreadId();
        if(tid!=CallbackThread)Volatile.Write(ref CallbackThread,tid);
    }
    public volatile int PlaybackMs;
    public MonitorStats Status=>new(PlaybackMs,PaddingSamples,Underruns,DroppedSamples,LastReason);
    public int CaptureBudget=AudioPort.CaptureMs;
    int queueMode=-20;
    internal int Generation;
    internal long LastWrite,ReportedChange;
    internal bool StableQueue=>Volatile.Read(ref queueMode)==-30;
    internal long CallbackGapMs;
    internal bool AutoQueue=>Volatile.Read(ref queueMode)<0;
    public void SetQueue(int mode)=>Volatile.Write(ref queueMode,mode);
    public ReserveInfo Reserve {get{using(new Guard(data))return recovery.Info(Volatile.Read(ref queueMode));}}
    public int ReserveMs=>recovery.TargetMs>0?recovery.TargetMs:Math.Abs(Volatile.Read(ref queueMode));
    internal int AvailableSamples=>Volatile.Read(ref count);
    public int BufferedMs=>Volatile.Read(ref count)/96;
    public double QueueMs=>Volatile.Read(ref count)/96d;
    internal volatile int PaddingSamples=-1,LastReason;
    internal long Underruns,DroppedSamples,CallbackLate,MissingSamples;
    public void Clear(){using(new Guard(data)){head=count=0;recovery=default;PaddingSamples=-1;LastReason=0;Underruns=DroppedSamples=CallbackLate=MissingSamples=CallbackGapMs=0;Interlocked.Increment(ref Generation);}}
    internal NeuralLane? Consumer;
    internal bool PullVoice(NeuralLane owner,int epoch,Span<float> block){
        using(new Guard(data)){
            if(Volatile.Read(ref owner.Epoch)!=epoch||Volatile.Read(ref Consumer)!=owner||!owner.Matches(this)||count<block.Length)return false;
            return DrainMonitor(block)==block.Length;
        }
    }
    internal bool BufferedCapture;
    internal bool MonoCapture;

    public void Write(ReadOnlySpan<float> block)
    {
        using(new Guard(data))
        {
            if(block.Length>data.Length) block=block[^data.Length..];
            int overflow=count+block.Length-data.Length;
            if(overflow>0) {DroppedSamples+=overflow;head=(head+overflow)%data.Length; count-=overflow;}
            int tail=(head+count)%data.Length;
            int n=Math.Min(block.Length,data.Length-tail);
            block[..n].CopyTo(data.AsSpan(tail));
            block[n..].CopyTo(data);
            count+=block.Length;
            Volatile.Write(ref LastWrite,Environment.TickCount64);
        }
        Volatile.Read(ref Consumer)?.NotifyCapture();
    }
    public int Read(Span<byte> bytes)
    {
        NoteCallback();
        Trace?.Push(bytes.Length);
        var samples=MemoryMarshal.Cast<byte,float>(bytes);
        samples.Clear();
        DrainMonitor(samples);
        return bytes.Length;
    }
    internal int TrimQuiet(int requested,int keep)
    {
        using(new Guard(data))
        {
            int n=Math.Min(requested,count-keep);
            if(n<=0)return 0;
            int length=0;
            while(length<n && Math.Abs(data[(head+length)%data.Length])<.0001f)length++;
            length&=~1;
            head=(head+length)%data.Length;
            count-=length;
            return length;
        }
    }
    QueueRecovery recovery;
    internal int DrainMonitor(Span<float> block,bool countMiss=true,long now=-1)
    {
        using(new Guard(data))
        {
            int size=recovery.Take(count,block.Length,Volatile.Read(ref queueMode),now<0?Environment.TickCount64:now,countMiss,capacity:data.Length);
            if(size==0){recovery.Smooth(block,0);return 0;}
            int used=size+recovery.Mix(data,head,count,block[..size]);
            RateDelta=used-size;
            recovery.Smooth(block,size);
            head=(head+used)%data.Length;
            count-=used;
            return size;
        }
    }
    public int RateDelta {get;private set;}
    public int Pull(Span<float> block){
        RateDelta=0;
        return BufferedCapture?DrainMonitor(block):Drain(block);
    }
    public bool InputReady=>!BufferedCapture||recovery.Ready;
    public void AddTo(Span<float> block)
    {
        if(BufferedCapture)DrainMonitor(block);else Drain(block);
    }
    internal int Drain(Span<float> block)
    {
        using(new Guard(data))
        {
            int size=Math.Min(count,block.Length);
            for(int i=0;i<size;i++)
            {
                block[i]+=data[head];
                if(++head==data.Length) head=0;
            }
            count-=size;
            return size;
        }
    }
}

internal sealed class AudioPort : IDisposable
{
    public const int CaptureMs=10;
    public int RequestMode;
    readonly int generation=Interlocked.Increment(ref nextGeneration);
    static int nextGeneration;
    char kind;
    string? taskName;
    internal void ReportSchedule(){
        if(native!=null){native.Report();return;}
        Ring.Trace?.Report(FlowLog.Core,"callback-"+kind,0,generation);
        var tid=Volatile.Read(ref Ring.CallbackThread);
        if(tid!=0&&tid!=reported){
            reported=tid;
            FlowLog.Core.Write("callback-"+kind,"thread",$"generation={generation} tid={tid} task={taskName??"default"} confirmation=unknown");
        }
    }
    uint reported;
    AudioRing? ring;
    AudioRing Ring=>ring??=new();
    NativeMonitor? native;
    public IMonitorOutput Buffer=>native is {} n?n:Ring;
    volatile bool stopped;
    internal int NativeError=>native?.Status.Error??0;
    public bool Stopped{get=>stopped||NativeError<0;set=>stopped=value;}
    WasapiRecorder? capture;
    WasapiPlayer? output;
    MMDevice? dev;
    public bool TryPlaybackMode(int mode){
        if(!(native?.TryChange(mode)??false))return false;
        RequestMode=mode;
        return true;
    }
    public int RequestedRestart=>native?.Status.Restart??0;
    public static AudioPort Open(string key)=>Open(key,key[0]=='m'?CaptureMs:5);
    public static AudioPort Open(string key,int requestedMs,bool automatic=true)
    {
        for(;;)
        {
            try { return Create(key,requestedMs,automatic); }
            catch(COMException ex) when(automatic && key[0]=='m' && requestedMs<30 &&
                (uint)ex.HResult is 0x88890013 or 0x88890016 or 0x88890019 or 0x88890020 or 0x80070057)
            {
                // Retry buffer-size/period rejections only. Never mask a lost device.
                requestedMs+=10;
            }
        }
    }
    static AudioPort Create(string key,int requestedMs,bool automatic)
    {
        var port=new AudioPort{kind=key[0],taskName=AudioScheduling.TaskFor(key[0])};
        try
        {
            var id=key[2..];
            if(key[0] is not ('m' or 'o' or 'p'))throw new ArgumentException(nameof(key));
            if(key[0]=='p'){
                port.native=NativeMonitor.Open(id,automatic?-requestedMs:requestedMs,port.generation,out int hr);
                if(port.native!=null)return port;
                throw new COMException((uint)hr==0x88890004?"监听设备已断开":$"原生 WASAPI 监听启动失败 0x{(uint)hr:X8}",hr);
            }
            using var e=new MMDeviceEnumerator();
            port.dev=e.GetDevice(id);
            if(key[0]=='o')
            {
                // Virtual speaker mirrors are not physical playback monitors.
                var builder=new WasapiPlayerBuilder().WithDevice(port.dev).WithSharedMode().WithLatency(30);
                if(port.taskName!=null)builder.WithMmcssThreadPriority(port.taskName);
                var mirror=port.output=builder.Build();
                mirror.PlaybackStopped+=(_,_)=>port.Stopped=true;
                mirror.Init(port.Ring);
                mirror.Play();
            }
            else
            {
                port.Ring.BufferedCapture=true;
                using(var probe=port.dev!.CreateAudioClient())port.Ring.MonoCapture=probe.MixFormat.Channels==1;
                port.Ring.SetQueue(-10);
                port.Ring.CaptureBudget=requestedMs;
                var builder=new WasapiRecorderBuilder().WithFormat(AudioRing.Format).WithBufferLength(requestedMs);
                builder.WithDevice(port.dev!);
                if(port.taskName!=null)builder.WithMmcssThreadPriority(port.taskName);
                var recorder=builder.BuildAsync().GetAwaiter().GetResult();
                port.capture=recorder;
                recorder.DataAvailable+=(data,flags,_,_)=>{
                    port.Ring.NoteCallback();
                    port.Ring.Trace?.Push(data.Length,(int)flags);
                    var samples=MemoryMarshal.Cast<byte,float>(data);
                    port.Ring.Write(samples);
                };
                recorder.RecordingStopped+=(_,_)=>port.Stopped=true;
                recorder.StartRecording();
            }
            return port;
        }
        catch { port.Dispose(); throw; }
    }
    public void Dispose()
    {
        native?.Dispose();
        capture?.Dispose();
        output?.Dispose();
        dev?.Dispose();
    }
}
