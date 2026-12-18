using System.IO.MemoryMappedFiles;
using System.Security.Principal;
using System.Diagnostics;

namespace FDMixer;

internal record PortStatus(string Key,string Id,string Name,string Error="",bool Busy=false,bool Enabled=false,string Stage="",bool Retryable=false,bool? Wanted=null);
internal record DeviceRequest(string Key,string Name,bool Enabled);
internal record DefaultRequest(string Output,string Input,string[] Priority,string Reapply="");
internal record DeviceCommand(string Action,string? Buffer=null,DeviceRequest[]? Layout=null,bool? KeepAlive=null,DefaultRequest? Defaults=null,bool PrepareOnly=false,string? RetryKey=null);
internal record HostReply(int Pid,long Generation,PortStatus[]? Ports=null,int Disabled=0,string? Error=null,bool? Retained=null);
internal static class DeviceLink
{
    public static readonly string Name=SessionName();
    static string SessionName()
    {
        using var process=Process.GetCurrentProcess();
        using var identity=WindowsIdentity.GetCurrent();
        return "FD.Device.v1."+process.SessionId+"."+identity.User!.Value;
    }
    public static string Usbip=>Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles),"USBip","usbip.exe");
}
internal interface ISampleBuffer
{
    int BufferedMs {get;}
    double QueueMs=>BufferedMs;
    void SetQueue(int mode);
    void UsbTiming(long lateUs) {}
    string? PollHealth()=>null;
    long ReadPosition=>-1; // Only shared queues need an external reader check.
    void Write(ReadOnlySpan<float> samples);
    void AddTo(Span<float> samples);
    void Clear();
}

// Reader-side clock correction for the software queues on both sides of the mixer.
// Counts are interleaved stereo samples. Never alter a producer's cursor.
internal struct QueueRecovery
{
    const int Ms=96;
    int high,low,mode,misses;
    long window,stable;
    bool primed, recovering;
    public bool Ready=>primed;
    int risk, fraction;
    bool fastInput;
    long riskSince, quietAfter;
    static readonly bool useFast=Environment.GetEnvironmentVariable("FDR_LEGACY_INPUT")!="1";
    bool fadeNext;
    public void Smooth(Span<float> block,int read){
        if(mode!=-30)return;
        // Only taper supplied samples. Never synthesize past audio after mute.
        int ramp=Math.Min(192,read)&~1;
        if(fadeNext && read>0){
            for(int i=0;i<ramp;i++)block[i]*=(i&~1)/(float)ramp;
            fadeNext=false;
        }
        if(read<block.Length){
            for(int i=0;i<ramp;i++)block[read-1-i]*=(i&~1)/(float)ramp;
            fadeNext=true;
        }
    }
    public int TargetMs {get;private set;}

    public int Take(int available,int requested,int setting,long now,bool countMiss=true,bool appInput=false)
    {
        // A zeroed field belongs to an older bridge. Keep its old reserve.
        if(setting is not (-10 or -20 or -30 or 10 or 20 or 30 or 40))setting=30;
        fastInput=appInput && setting==-30 && useFast;
        if(mode!=setting)
        {
            // Lower targets keep draining live PCM; only increases need prefill.
            if(Math.Abs(setting)>TargetMs)primed=false;
            mode=setting;
            TargetMs=Math.Abs(mode);
            fraction=0;risk=0;recovering=false;
            high=low=misses=0;
            window=stable=now;
        }
        // Count actual underruns, never the repeated callbacks during a prefill.
        if(!primed)
        {
            if(available<requested+(recovering?0:TargetMs*Ms))return 0;
            recovering=false;
            primed=true;
            stable=now;
        }
        if(mode<0)
        {
            // A stable-profile FIFO builds headroom while audio still flows.
            if(mode==-30 && countMiss && available<requested+(fastInput?15:10)*Ms){
                if(fastInput && now-riskSince>100)risk=0;
                riskSince=now;
                stable=now;
                if(available<requested||++risk>=(fastInput?2:3)){
                    if(now-window>=500 || available<requested){
                        TargetMs=Math.Min(60,TargetMs+10);
                        window=now;
                    }
                    risk=0;
                }
            }else risk=0;
            if(now-window>=2000){window=now;misses=0;}
            if(available<requested)
            {
                if(mode!=-30&&countMiss&&++misses>=2)
                {
                    TargetMs=Math.Min(40,TargetMs+10);
                    misses=0;
                    window=now;
                }
            }
            else if(TargetMs > -mode && now-stable>=(mode==-30?30000:15000))
            {
                TargetMs-=10;
                stable=now;
                high=low=misses=0;
            }
        }
        if(available<requested){primed=false;recovering=mode==-30;low=high=0;}
        return Math.Min(available,requested);
    }
    public int Mix(ReadOnlySpan<float> ring,int start,int available,Span<float> block)
    {
        int extra=available-block.Length, skip=0;
        if(quietAfter>0)quietAfter-=block.Length/Ms;
        // Slew both channels together. Consume one less/more stereo frame
        // across a block. The endpoint samples line up with the next block.
        if(mode==-30 && block.Length>=480 && (block.Length&1)==0 && extra<=(TargetMs+15)*Ms){
            int delta=extra<(TargetMs-5)*Ms?-1:extra>(TargetMs+5)*Ms?1:0;
            // Only the six application inputs rebuild reserve faster. Both
            // ears share one interpolation phase. Never stretch a partial read.
            if(fastInput && block.Length==960 && delta<0){
                if(quietAfter<=0 && extra<(TargetMs-10)*Ms){
                    bool quiet=true;
                    for(int i=0;i<block.Length;i++)
                        if(Math.Abs(ring[(start+i)%ring.Length])>.00005f){quiet=false;break;}
                    if(quiet){delta=-96;quietAfter=250;}
                }
                if(delta==-1){
                    int deficit=TargetMs*Ms-extra;
                    fraction+=deficit>10*Ms?24:12;
                    delta=-Math.Min(fraction/10,3);
                    fraction%=10;
                }
            }
            if(delta!=0){
                int frames=block.Length/2;
                for(int k=0;k<frames;k++){
                    float pos=k*(frames-1+delta)/(float)(frames-1);
                    int index=(int)pos, a=(start+2*index)%ring.Length;
                    float frac=pos-index;
                    int b=frac==0?a:(a+2)%ring.Length;
                    block[2*k]+=ring[a]+(ring[b]-ring[a])*frac;
                    block[2*k+1]+=ring[a+1]+(ring[b+1]-ring[a+1])*frac;
                }
                high=low=0;
                return delta*2;
            }
        }
        if(extra<(TargetMs-5)*Ms && block.Length>=Ms)
        {
            low+=block.Length;
            // Replenish only at sustained silence, never repeat live speech.
            if(low>=250*Ms)
            {
                low=0;
                bool quiet=true;
                for(int k=0;k<block.Length;k++)if(Math.Abs(ring[(start+k)%ring.Length])>=.0001f){quiet=false;break;}
                if(quiet)return -Math.Min(block.Length,TargetMs*Ms-extra);
            }
        }
        else low=0;
        if(extra<=(TargetMs+5)*Ms || block.Length<Ms || ((start|available|block.Length)&1)!=0) high=0;
        else
        {
            high+=block.Length;
            int excess=(extra-TargetMs*Ms)&~1;
            int quiet=0;
            while(quiet<excess && Math.Abs(ring[(start+quiet)%ring.Length])<.0001f)quiet++;
            if(quiet>=excess)skip=excess;
            else if(extra>=(mode==-30?120:65)*Ms || high>=150*Ms)
            {
                // Choose a nearby waveform match, then splice both channels
                // together. Bound the search even after a long scheduler stall.
                int desired=extra>=(mode==-30?120:65)*Ms?excess:Math.Min(excess,8*Ms);
                float best=float.PositiveInfinity;
                for(int d=desired;d>=desired-4*Ms;d-=2)
                {
                    float score=0;
                    for(int k=0;k<Math.Min(block.Length,2*Ms);k+=6)
                    {
                        int a=(start+k)%ring.Length,b=(a+d)%ring.Length;
                        float l=ring[a]-ring[b],r=ring[a+1]-ring[b+1];
                        score+=l*l+r*r;
                        if(score>=best)break;
                    }
                    if(score<best){best=score;skip=d;}
                    if(best==0)break;
                }
            }
        }
        int fade=skip==0?0:Math.Min(4*Ms,block.Length)&~1;
        if(skip!=0)high=0;
        int at=(start+skip)%ring.Length;
        for(int i=0;i<block.Length;i++)
        {
            float value=ring[at];
            if(i<fade)
            {
                float old=ring[(start+i)%ring.Length];
                value=old+(value-old)*((i&~1)/(float)(fade-2));
            }
            block[i]+=value;
            if(++at==ring.Length)at=0;
        }
        return skip;
    }
}

// One short single-producer/single-consumer queue per device. No pipe I/O on
// the DSP or USB threads. The producer never waits for a slow consumer.
internal sealed unsafe class AudioBridge:IDisposable
{
    const int Legacy=960*8,Stride=64+Legacy*sizeof(float), Wide=960*25;
    const int BaseBytes=Stride*13, Size=BaseBytes+Wide*13*sizeof(float);
    readonly MemoryMappedFile map;
    readonly MemoryMappedViewAccessor view;
    public string Name {get;}
    public ISampleBuffer[] Rings {get;}
    public AudioBridge(string? name=null)
    {
        Name=name??@"Local\FD.PCM."+Guid.NewGuid().ToString("N");
        map=name==null?MemoryMappedFile.CreateNew(Name,Size):MemoryMappedFile.OpenExisting(Name);
        view=map.CreateViewAccessor(0,0);
        byte* start=null;
        view.SafeMemoryMappedViewHandle.AcquirePointer(ref start);
        Rings=new ISampleBuffer[13];
        for(int i=0;i<13;i++)
        {
            // Keep legacy headers and payloads at the same offsets. The new
            // host opts into the extension before attaching any USB producer.
            byte* header=start+i*Stride;
            byte* wide=view.Capacity>=Size?start+BaseBytes+i*Wide*sizeof(float):null;
            if(name!=null&&wide!=null)Volatile.Write(ref ((long*)header)[7],1);
            Rings[i]=new Channel(header,wide,i<6);
            if(name==null)Rings[i].SetQueue(i<8?-10:-20);
        }
    }
    public void Dispose()
    {
        foreach(Channel c in Rings)c.Close();
        view.SafeMemoryMappedViewHandle.ReleasePointer();
        view.Dispose();map.Dispose();
    }
    sealed class Channel(byte* start,byte* wide,bool appInput):ISampleBuffer
    {
        // The local monitor only protects view lifetime against concurrent disposal.
        // The other process never acquires it. Positions are counts of float samples.
        readonly object lifetime=new();
        bool closed;
        QueueRecovery recovery;
        long lastClear,clearGeneration;
        long* Header=>(long*)start;
        // Slot 3 is reserved within the existing 64-byte header. Only the
        // controller publishes policy, only the reader touches clock recovery.
        public void SetQueue(int mode)
        {
            lock(lifetime)if(!closed)Volatile.Write(ref Header[3],mode);
        }
        public long ReadPosition
        {
            get {lock(lifetime)return closed?0:Volatile.Read(ref Header[1]);}
        }
        public int BufferedMs=>(int)QueueMs;
        public double QueueMs
        {
            get
            {
                lock(lifetime)
                {
                    if(closed)return 0;
                    long read=Math.Max(Volatile.Read(ref Header[1]),Volatile.Read(ref Header[2]));
                    // 48 frames/ms, two floats per frame. Ignore discarded samples.
                    return Math.Clamp(Volatile.Read(ref Header[0])-read,0,Capacity)/96d;
                }
            }
        }
        bool Extended=>wide!=null&&Volatile.Read(ref Header[7])==1;
        int Capacity=>Extended?Wide:Legacy;
        Span<float> Samples=>Extended?new(wide,Wide):new(start+64,Legacy);
        long missing,shortages,trimmed,lastDrop;
        int outageSamples,continuous,longest,after=-1;
        long incidentAt,recoveredAt;
        bool reportRecovery;
        int minBuffered=int.MaxValue;
        public void UsbTiming(long lateUs){
            lock(lifetime)if(!closed&&lateUs>Volatile.Read(ref Header[6]))Interlocked.Exchange(ref Header[6],lateUs);
        }
        public string? PollHealth(){
            long delta,late,loss,hits,skip;
            int min,target,capacityMs,peak,remaining; long startAt,backAt;
            lock(lifetime){
                if(closed)return null;
                long drops=Volatile.Read(ref Header[5]);delta=drops-lastDrop;
                lastDrop=drops;
                late=Interlocked.Exchange(ref Header[6],0);
                min=minBuffered;minBuffered=int.MaxValue;
                if(delta==0&&late<5000&&missing==0&&trimmed==0&&!reportRecovery)return null;
                reportRecovery=false;
                peak=longest;longest=0;remaining=after;startAt=incidentAt;backAt=recoveredAt;
                loss=missing;hits=shortages;skip=trimmed;target=recovery.TargetMs;capacityMs=Capacity/96;
                missing=shortages=trimmed=0;
            }
            return $"minQueueMs={(min==int.MaxValue?-1:min)} usbLateUs={late} missingSamples={loss} shortages={hits} overflowSamples={delta} trimSamples={skip} reserveMs={target} capacityMs={capacityMs} readAfterMs={remaining} longestSamples={peak} shortageAt={startAt} restoredAt={backAt}";
        }
        public void Close(){lock(lifetime)closed=true;}
        public void Clear()
        {
            lock(lifetime)if(!closed)
            {
                Volatile.Write(ref Header[2],Volatile.Read(ref Header[0]));
                Interlocked.Increment(ref Header[4]);
            }
        }
        public void Write(ReadOnlySpan<float> data)
        {
            lock(lifetime)
            {
                if(closed||data.Length>Capacity)return;
                long pos=Volatile.Read(ref Header[0]);
                long used=pos-Volatile.Read(ref Header[1]);
                if(pos<0||used<0)return;
                if(used>Capacity-data.Length){Interlocked.Add(ref Header[5],data.Length);return;}
                int at=(int)(pos%Capacity),n=Math.Min(Capacity-at,data.Length);
                data[..n].CopyTo(Samples[at..]);data[n..].CopyTo(Samples);
                Volatile.Write(ref Header[0],pos+data.Length);
            }
        }
        public void AddTo(Span<float> data)
        {
            lock(lifetime)
            {
                if(closed)return;
                long generation=Volatile.Read(ref Header[4]);
                long discard=Volatile.Read(ref Header[2]);
                if(discard!=lastClear||clearGeneration!=generation)
                {
                    recovery=default;outageSamples=continuous=0;incidentAt=recoveredAt=0;lastClear=discard;clearGeneration=generation;
                }
                long pos=Math.Max(Volatile.Read(ref Header[1]),discard);
                long end=Volatile.Read(ref Header[0]);
                if(pos<0||end<pos||end-pos>Capacity)return;
                int available=(int)(end-pos),at=(int)(pos%Capacity);
                bool ready=recovery.Ready;
                int n=recovery.Take(available,data.Length,(int)Volatile.Read(ref Header[3]),Environment.TickCount64,appInput:appInput);
                int received=n;
                if(ready)minBuffered=Math.Min(minBuffered,available/96);
                if(ready&&n<data.Length){shortages++;outageSamples=96000;incidentAt=Environment.TickCount64;recoveredAt=0;}
                // Bound the tail when the app simply ends the stream.
                if(n==data.Length)outageSamples=0;
                int loss=Math.Min(outageSamples,data.Length-n);
                missing+=loss;outageSamples-=loss;
                continuous=loss>0?continuous+loss:0;
                longest=Math.Max(longest,continuous);
                if(n>0){
                    int correction=recovery.Mix(Samples,at,available,data[..n]);
                    if(correction>2)trimmed+=correction;
                    n+=correction;
                }
                after=(available-n)/96;
                if(incidentAt>0 && recoveredAt==0 && after>=25 && n>0){recoveredAt=Environment.TickCount64;reportRecovery=true;}
                if(ready||n>0)recovery.Smooth(data,received);
                Volatile.Write(ref Header[1],pos+n);
            }
        }
    }
}
