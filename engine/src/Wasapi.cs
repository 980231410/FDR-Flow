using System.Runtime.InteropServices;
using NAudio.CoreAudioApi;
using NAudio.Wave;

namespace FDMixer;

// Each producer/consumer pair has its own bounded FIFO. Slow devices cannot stall other outputs.
internal sealed class AudioRing : IWaveProvider,ISampleBuffer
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
    public volatile int PlaybackMs;
    public int CaptureBudget=AudioPort.CaptureMs;
    int queueMode=-20;
    internal int Generation;
    internal long LastWrite;
    internal bool StableQueue=>Volatile.Read(ref queueMode)==-30;
    internal long CallbackGapMs;
    internal bool AutoQueue=>Volatile.Read(ref queueMode)<0;
    public void SetQueue(int mode)=>Volatile.Write(ref queueMode,mode);
    public int ReserveMs=>recovery.TargetMs>0?recovery.TargetMs:Math.Abs(Volatile.Read(ref queueMode));
    public int BufferedMs=>Volatile.Read(ref count)/96;
    public double QueueMs=>Volatile.Read(ref count)/96d;
    internal volatile int PaddingSamples=-1,LastReason;
    internal long Underruns,DroppedSamples,CallbackLate,MissingSamples;
    public void Clear(){using(new Guard(data)){head=count=0;recovery=default;PaddingSamples=-1;LastReason=0;Underruns=DroppedSamples=0;Interlocked.Increment(ref Generation);}}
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
    }
    public int Read(Span<byte> bytes)
    {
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
    internal int DrainMonitor(Span<float> block,bool countMiss=true)
    {
        using(new Guard(data))
        {
            int size=recovery.Take(count,block.Length,Volatile.Read(ref queueMode),Environment.TickCount64,countMiss);
            if(size==0){if(!BufferedCapture)recovery.Smooth(block,0);return 0;}
            int used=size+recovery.Mix(data,head,count,block[..size]);
            if(!BufferedCapture)recovery.Smooth(block,size);
            head=(head+used)%data.Length;
            count-=used;
            return size;
        }
    }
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
    public readonly AudioRing Buffer=new();
    public volatile bool Stopped;
    WasapiRecorder? capture;
    WasapiPlayer? output;
    MMDevice? dev;
    MonitorReader? reader;
    public int RequestedRestart=>reader?.ReopenMs??0;
    public bool CanRetryLow=>reader?.CanRetryLow??false;
    public static AudioPort Open(string key)=>Open(key,key[0]=='m'?CaptureMs:5);
    public static AudioPort Open(string key,int requestedMs,bool retryLow=false,bool automatic=true)
    {
        for(;;)
        {
            try { return Create(key,requestedMs,retryLow,automatic); }
            catch(COMException ex) when(automatic && key[0]=='m' && requestedMs<30 &&
                (uint)ex.HResult is 0x88890013 or 0x88890016 or 0x88890019 or 0x88890020 or 0x80070057)
            {
                // Retry buffer-size/period rejections only. Never mask a lost device.
                requestedMs+=10;
            }
        }
    }
    static AudioPort Create(string key,int requestedMs,bool retryLow,bool automatic)
    {
        var port=new AudioPort();
        try
        {
            var id=key[2..];
            if(key[0] is not ('m' or 'o' or 'p'))throw new ArgumentException(nameof(key));
            using var e=new MMDeviceEnumerator();
            port.dev=e.GetDevice(id);
            if(key[0]=='o')
            {
                // Virtual speaker mirrors are not physical playback monitors.
                var mirror=port.output=new WasapiPlayerBuilder().WithDevice(port.dev).WithSharedMode().WithLatency(30).Build();
                mirror.PlaybackStopped+=(_,_)=>port.Stopped=true;
                mirror.Init(port.Buffer);
                mirror.Play();
            }
            else if(key[0]=='p')
            {
                // Standard shared mode reserves headroom for all five targets.
                // The reader controls how much of it is actually committed.
                int period;
                using(var probe=port.dev.CreateAudioClient())
                    period=(int)Math.Ceiling(probe.DefaultDevicePeriod/10000.0);
                var builder=new WasapiPlayerBuilder().WithDevice(port.dev).WithSharedMode().WithEventSync().WithLatency(30);
                if(requestedMs==5)builder.WithLowLatency();
                var sink=builder.Build();
                port.output=sink;
                sink.PlaybackStopped+=(_,_)=>port.Stopped=true;
                var reader=port.reader=new MonitorReader(port.Buffer);
                sink.Init(reader);
                reader.Configure(sink.LowLatencyActive?sink.LatencyMilliseconds:period,requestedMs,sink.LowLatencyActive,retryLow,automatic);
                sink.Play();
            }
            else
            {
                port.Buffer.BufferedCapture=true;
                using(var probe=port.dev!.CreateAudioClient())port.Buffer.MonoCapture=probe.MixFormat.Channels==1;
                port.Buffer.SetQueue(-10);
                port.Buffer.CaptureBudget=requestedMs;
                var builder=new WasapiRecorderBuilder().WithFormat(AudioRing.Format).WithBufferLength(requestedMs);
                builder.WithDevice(port.dev!);
                var recorder=builder.BuildAsync().GetAwaiter().GetResult();
                port.capture=recorder;
                recorder.DataAvailable+=(data,flags,_,_)=>{
                    var samples=MemoryMarshal.Cast<byte,float>(data);
                    port.Buffer.Write(samples);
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
        capture?.Dispose();
        output?.Dispose();
        dev?.Dispose();
    }
}
