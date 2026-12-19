using System.Diagnostics;
using System.Runtime.InteropServices;
using NAudio.Wave;

namespace FDMixer;

// One controller per physical monitor. All time decisions run on its reader thread.
internal sealed class PlaybackBudget
{
    static readonly int[] Steps=[5,10,15,20,30];
    int level, floor;
    long stableSince, lastChange, prior=-1, older=-1, miss1=-1, miss2=-1;
    bool protectedMode;
    static readonly bool enhanced=Environment.GetEnvironmentVariable("FDR_LEGACY_CALLBACK")!="1";
    public int Target=>Steps[level];

    public void Start(int minimumMs,int requestedMs,long now)
    {
        floor=0;
        while(floor<Steps.Length-1 && Steps[floor]<minimumMs)floor++;
        level=floor;
        while(level<Steps.Length-1 && Steps[level]<requestedMs)level++;
        Reset(now);
    }
    void Reset(long now)
    {
        prior=older=miss1=miss2=-1;
        lastChange=stableSince=now;
    }
    public void Observe(long now,bool shortRead,bool late,bool protect=false)
    {
        protectedMode=protect&&enhanced;
        if(protectedMode && late){
            bool recurrent=(prior>=0 && now-prior<=2000)||(older>=0 && now-older<=10000);
            older=prior;prior=stableSince=now;
            if(recurrent && now-lastChange>=2000 && level<Steps.Length-1){level++;Reset(now);}
            return;
        }
        // A healthy callback must not move the cooldown or erase recent incidents.
        if(shortRead||late)
        {
            stableSince=now;
            bool recurrent=miss2>=0 && now-miss2<=2000;
            miss2=miss1;miss1=now;
            if(recurrent && level<Steps.Length-1){level++;Reset(now);}
        }
        else if(level>floor && now-stableSince>=(protectedMode?30000:15000))
        {
            level--;
            Reset(now);
        }
    }
}

// WASAPI event mode asks for the entire endpoint buffer once, then for its
// free space. Return only the frames needed to top up the target padding.
// Never return zero (NAudio interprets zero as end-of-stream).
internal sealed class MonitorReader(AudioRing source) : IWaveProvider
{
    public WaveFormat WaveFormat=>AudioRing.Format;
    readonly PlaybackBudget budget=new();
    const int SamplesPerMs=96;
    int previousWrite;
    int capacity, minimumMs, floorMs, pendingTrim;
    bool lowLatency, adapt;
    long last, warmUntil, stableAfter;
    const int StatusHoldMs=2000;
    bool started,starved;
    int generation,initialMs,requestedMode;
    // Only the callback owns the playback controller. The control thread posts
    // a preference, and reopens only if the endpoint cannot fit it.
    // Retain the result of the 5 ms negotiation for this device instance.
    // A profile change must not erase the proven hardware floor.
    bool triedLow;
    internal bool TryChange(int mode){
        if(ReopenMs!=0 || mode==0)return false;
        int samples=Volatile.Read(ref capacity);
        if(samples==0||Math.Abs(mode)*SamplesPerMs>samples)return false;
        if(Math.Abs(mode)<minimumMs && Math.Abs(mode)!=initialMs && !(triedLow && Math.Abs(mode)==5))return false;
        Volatile.Write(ref requestedMode,mode);
        return true;
    }
    internal long Events;
    internal readonly record struct Event(long At,int Available,int Requested,long LastWrite,int Padding,int Queue,int Playback,string Reason);
    internal readonly Event[] Timeline=new Event[32];
    static readonly bool legacy=Environment.GetEnvironmentVariable("FDR_LEGACY_BUFFER")=="1";
    public volatile int ReopenMs;
    public bool CanRetryLow=>lowLatency && minimumMs<=5;
    public void Configure(int minimum,int requested,bool lowLatencyActive,bool retryLow=false,bool automatic=true)
    {
        adapt=automatic;
        source.LastReason=0;
        stableAfter=0;
        generation=Volatile.Read(ref source.Generation);
        started=starved=false;
        initialMs=requested;
        triedLow=requested==5;
        pendingTrim=capacity=ReopenMs=0;
        minimumMs=Math.Max(1,minimum);
        lowLatency=lowLatencyActive;
        // A standard re-open after running out of low-latency capacity may
        // retry the device's low-latency path after a stable interval.
        floorMs=retryLow&&!lowLatency?5:minimumMs;
        budget.Start(floorMs,Math.Max(minimumMs,requested),0);
        source.PlaybackMs=budget.Target;
    }

    public int Read(Span<byte> bytes){source.NoteCallback();return Fill(MemoryMarshal.Cast<byte,float>(bytes),Stopwatch.GetElapsedTime(0).Ticks/TimeSpan.TicksPerMillisecond)*sizeof(float);}

    internal int Fill(Span<float> free,long now)
    {
        if(free.IsEmpty)return 0;
        int epoch=Volatile.Read(ref source.Generation);
        if(epoch!=generation&&!legacy)
        {
            generation=epoch;
            source.LastReason=0;
            stableAfter=0;
            started=starved=false;
            pendingTrim=0;
            budget.Start(floorMs,Math.Max(minimumMs,initialMs),now);
            source.PlaybackMs=budget.Target;
        }
        if(capacity==0)Volatile.Write(ref capacity,free.Length);
        int change=Interlocked.Exchange(ref requestedMode,0);
        if(change!=0){
            adapt=change<0;
            initialMs=Math.Abs(change);
            budget.Start(floorMs,Math.Max(minimumMs,initialMs),now);
            pendingTrim=Math.Max(0,pendingTrim+(source.PlaybackMs-budget.Target)*SamplesPerMs);
            source.PlaybackMs=budget.Target;
            warmUntil=now+500;
        }
        int queued=Math.Max(0,capacity-free.Length);
        int target=ReopenMs!=0?source.PlaybackMs:budget.Target;
        int wanted=Math.Clamp(target*SamplesPerMs-queued,Math.Min(2,free.Length),free.Length);
        source.PaddingSamples=queued+wanted;
        var block=free[..wanted];
        block.Clear();
        // When reducing padding don't simply move the same delay into the FIFO.
        // Retire only quiet samples, keeping live music and speech intact.
        if(pendingTrim>0) pendingTrim-=source.TrimQuiet(pendingTrim,wanted+source.ReserveMs*SamplesPerMs);
        bool late=started&&queued==0&&now-last>Math.Max(target,minimumMs)+2;
        int available=source.BufferedMs, reserve=source.ReserveMs;
        // A late call with a full block is a playback-side problem. When
        // both are short, the producer owns this incident. No double raise.
        bool deviceLate=late&&source.AvailableSamples>=wanted;
        int got=source.DrainMonitor(block,legacy||!deviceLate,now);
        bool shortage=got<wanted;
        bool incident=shortage&&!starved&&started;
        if(late){
            Interlocked.Increment(ref source.CallbackLate);
            if(now-last>Volatile.Read(ref source.CallbackGapMs))Interlocked.Exchange(ref source.CallbackGapMs,now-last);
        }
        if(started&&shortage)Interlocked.Add(ref source.MissingSamples,wanted-got);
        bool changed=incident||late||reserve!=source.ReserveMs;
        if(changed)
        {
            if(incident)Interlocked.Increment(ref source.Underruns);
            source.LastReason=deviceLate?1:reserve!=source.ReserveMs?2:3;
            Timeline[Events++%Timeline.Length]=new(now,available,wanted,Volatile.Read(ref source.LastWrite),
                queued,source.ReserveMs,target,deviceLate?"callback":reserve!=source.ReserveMs?"queue":"upstream");
        }
        bool waiting=starved&&shortage;
        starved=shortage;
        // A stopped producer, a delayed callback and late mixer ticks must
        // not force endless reopens while the device is still starting up.
        if(!started && got>0)
        {
            started=true;
            warmUntil=now+3000;
            budget.Start(floorMs,target,now);
        }
        if(adapt && started && now>=warmUntil && ReopenMs==0)
        {
            if(got<wanted)pendingTrim=0;
            // The automatic FIFO owns producer starvation. The endpoint owns
            // late callbacks. Repeated prefill reads represent one outage.
            if(legacy)budget.Observe(now,shortage,late);
            else if(!waiting&&!shortage)budget.Observe(now,false,deviceLate,source.StableQueue);
            if(target!=budget.Target)
            {
                source.LastReason=target>budget.Target?4:5;
                changed=true;
                if((lowLatency && budget.Target*SamplesPerMs>capacity) || budget.Target<minimumMs)
                    ReopenMs=budget.Target;
                else
                {
                    pendingTrim=Math.Max(0,pendingTrim+(target-budget.Target)*SamplesPerMs);
                    source.PlaybackMs=budget.Target;
                    warmUntil=now+500;
                }
            }
        }
        // The status is transient. Keep incident history and cumulative counters.
        if(changed||shortage)stableAfter=now+StatusHoldMs;
        else if(source.LastReason!=0&&now>=stableAfter)source.LastReason=0;
        source.Trace?.Push(last==0?0:now-last,previousWrite,available,wanted,queued,got);
        previousWrite=wanted;
        last=now;
        return wanted;
    }
}
