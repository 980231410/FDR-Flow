using System.IO.MemoryMappedFiles;
using System.Security.Principal;
using System.Diagnostics;

namespace FDMixer;

internal record PortStatus(string Key,string Id,string Name,string Error="",bool Busy=false,bool Enabled=false,string Stage="",bool Retryable=false,bool? Wanted=null);
internal record DeviceRequest(string Key,string Name,bool Enabled);
internal record DefaultRequest(string Output,string Input,string[] Priority,string Reapply="");
internal record DeviceCommand(string Action,string? Buffer=null,DeviceRequest[]? Layout=null,bool? KeepAlive=null,DefaultRequest? Defaults=null,bool PrepareOnly=false,string? RetryKey=null);
internal record HostReply(int Pid,long Generation,PortStatus[]? Ports=null,int Disabled=0,string? Error=null,bool? Retained=null,string? Pcm=null);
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
// Phase 0 prefill, 1 running, 2 dry, 3 rebuilding. Reason 1 preference,
 // 2 low reserve, 3 repeat loss, 4 stable, 5 capacity.
internal readonly record struct ReserveInfo(int Start,int Target,int Phase,int Previous,int Reason,long ChangedAt,int RecoveryFrames,long SlewFrames);
internal interface ISampleBuffer
{
    int BufferedMs {get;}
    ReserveInfo Reserve=>default;
    double QueueMs=>BufferedMs;
    void SetQueue(int mode);
    void UsbTiming(long lateUs) {}
    void Streaming(bool active) {}
    string? PollHealth()=>null;
    long ReadPosition=>-1; // Only shared queues need an external reader check.
    void Write(ReadOnlySpan<float> samples);
    void AddTo(Span<float> samples);
    int Pull(Span<float> samples){AddTo(samples);return samples.Length;}
    int RateDelta=>0;
    bool InputReady=>true;
    void Clear();
}

// Reader-side clock correction for the software queues on both sides of the mixer.
// Counts are interleaved stereo samples. Never alter a producer's cursor.
internal struct QueueRecovery
{
    const int Ms=96;
    int high,low,mode,risk,fraction,slewCredit;
    long stable,lastMiss,coolUntil,quietAfter;
    bool primed,recovering,fastInput,fadeNext,hasMiss,full,supplied,first;
    int previousAfter;
    static readonly bool useFast=Environment.GetEnvironmentVariable("FDR_LEGACY_INPUT")!="1";
    public bool Ready=>primed&&!recovering;
    public long SlewFrames,ChangedAt;
    public int Previous,Reason,Phase;
    public int RecoveryFrames;
    public readonly ReserveInfo Info(int start)=>new(Math.Abs(start),TargetMs,Phase,Previous,Reason,ChangedAt,RecoveryFrames,SlewFrames);
    int elapsedFrames;
    void SetTarget(int next,int reason,long now){
        if(next==TargetMs)return;
        Previous=TargetMs;TargetMs=next;ChangedAt=now;Reason=reason;
        high=low=fraction=slewCredit=0;stable=now;
    }
    public void Smooth(Span<float> block,int read){
        if(!primed)return;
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

    // Interleaved stereo samples at 48 kHz. Only Clear starts a new prefill.
    public int Take(int available,int requested,int setting,long now,bool countMiss=true,bool appInput=false,int capacity=24000)
    {
        if(setting is not (-10 or -20 or -30 or 10 or 20 or 30 or 40))setting=30;
        fastInput=appInput && setting==-30 && useFast;
        int floor=Math.Abs(setting);
        if(mode!=setting){
            high=low=fraction=slewCredit=0;
            mode=setting;
            risk=0;hasMiss=false;coolUntil=0;stable=now;
            SetTarget(floor,1,now);
        }
        int room=Math.Max(0,(capacity-requested)/Ms-1);
        // Limit the working reserve without modifying the saved request.
        int cap=Math.Min(room,mode==-30?60:40);
        floor=Math.Min(floor,cap);
        SetTarget(Math.Clamp(TargetMs,floor,cap),5,now);
        available&=~1;
        first=!primed;
        if(!primed){
            if(available<requested+TargetMs*Ms)return 0;
            primed=true;stable=now;
        }
        supplied=available>previousAfter;
        full=available>=requested;
        bool onset=!full&&!recovering;
        bool shallow=available-requested<Math.Min(requested,Math.Abs(mode)*Ms);
        if(!full||shallow||recovering)stable=now;
        if(mode<0&&countMiss){
            risk=full&&shallow?Math.Min(2,risk+1):0;
            bool pair=onset&&hasMiss&&now-lastMiss<=2000;
            if(onset){lastMiss=now;hasMiss=true;}
            if((pair||risk==2)&&now>=coolUntil&&TargetMs<cap){
                SetTarget(Math.Min(cap,TargetMs+10),pair?3:2,now);
                coolUntil=now+2000;risk=0;hasMiss=false;
            }else if(TargetMs>floor&&now-stable>=(mode==-30?30000:15000)){
                SetTarget(Math.Max(floor,TargetMs-10),4,now);
                hasMiss=false;
            }
        }else risk=0;
        if(!full){
            if(available==0){previousAfter=0;fraction=0;quietAfter=0;}
            if(onset)elapsedFrames=0;
            elapsedFrames=(int)Math.Min(int.MaxValue,(long)elapsedFrames+requested/2);
            low=high=slewCredit=0;
        }else if(recovering)RecoveryFrames=elapsedFrames;
        recovering=!full;
        Phase=!full?2:available-requested<(TargetMs-5)*Ms?3:1;
        return Math.Min(available,requested)&~1;
    }
    public int Mix(ReadOnlySpan<float> ring,int start,int available,Span<float> block)
    {
        int extra=available-block.Length, skip=0;
        previousAfter=extra;
        if(quietAfter>0)quietAfter-=block.Length/Ms;
        // A quiet block can rebuild reserve without slowing live speech.
        if(full && supplied && extra<(TargetMs-5)*Ms && block.Length>=Ms){
            low+=block.Length;
            if(low>=250*Ms){
                low=0;
                bool quiet=true;
                for(int i=0;i<block.Length;i++)if(Math.Abs(ring[(start+i)%ring.Length])>=.0001f){quiet=false;break;}
                if(quiet){
                    int keep=Math.Min(block.Length,TargetMs*Ms-extra)&~1;
                    previousAfter+=keep;
                    return -keep;
                }
            }
        }else low=0;
        // Slew both channels together. Consume one less/more stereo frame
        // across a block. The endpoint samples line up with the next block.
        if(!first && full && supplied && block.Length>=Ms && (block.Length&1)==0 && extra<(mode==-30?120:65)*Ms){
            int delta=extra<(TargetMs-5)*Ms?-1:extra>(TargetMs+5)*Ms?1:0;
            if(delta>0){
                int surplus=(extra-TargetMs*Ms)&~1;
                int quiet=0;
                while(quiet<surplus&&Math.Abs(ring[(start+quiet)%ring.Length])<.0001f)quiet++;
                if(quiet==surplus)delta=0;
            }
            if(delta==0)slewCredit=0;
            else if(block.Length<960){
                slewCredit+=block.Length;
                if(slewCredit<960)delta=0;
                else slewCredit-=960;
            }
            // Only the six application inputs rebuild reserve faster. Both
            // ears share one interpolation phase. Never stretch a partial read.
            if(fastInput && block.Length==960 && delta<0){
                if(quietAfter<=0 && extra<(TargetMs-10)*Ms){
                    bool quiet=true;
                    for(int i=0;i<block.Length;i++)
                        if(Math.Abs(ring[(start+i)%ring.Length])>.00005f){quiet=false;break;}
                    if(quiet){quietAfter=250;previousAfter+=192;return -192;}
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
                high=0;
                SlewFrames+=delta;previousAfter-=delta*2;return delta*2;
            }
        }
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
        previousAfter-=skip;return skip;
    }
}

// One short single-producer/single-consumer queue per device. No pipe I/O on
// the DSP or USB threads. The producer never waits for a slow consumer.
internal sealed unsafe class AudioBridge:IDisposable
{
    const int Legacy=960*8,Stride=64+Legacy*sizeof(float), Wide=960*25;
    const int BaseBytes=Stride*13, PcmBytes=BaseBytes+Wide*13*sizeof(float);
    // Append per-port metadata. Keep v1 PCM offsets and wide handshake unchanged.
    const int Fields=16, Size=PcmBytes+13*Fields*sizeof(long);
    const long Offered=0x46445231,Accepted=0x46445232;
    internal static ReadOnlySpan<uint> Layout=>[13,Legacy,Stride,BaseBytes,Wide,PcmBytes,Fields,Size,(uint)Offered,(uint)Accepted];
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
            byte* wide=view.Capacity>=PcmBytes?start+BaseBytes+i*Wide*sizeof(float):null;
            if(name!=null&&wide!=null)Volatile.Write(ref ((long*)header)[7],1);
            long* meta=view.Capacity>=Size?(long*)(start+PcmBytes)+i*Fields:null;
            if(meta!=null){
                if(name==null)Volatile.Write(ref meta[0],Offered);
                else Interlocked.CompareExchange(ref meta[0],Accepted,Offered);
            }
            Rings[i]=new Channel(header,wide,i<6,meta,i>=8,name==null);
            if(name==null)Rings[i].SetQueue(i<8?-10:-20);
        }
    }
    internal void Reoffer(){
        foreach(Channel c in Rings)c.Reoffer();
    }
    public void Dispose()
    {
        foreach(Channel c in Rings)c.Close();
        view.SafeMemoryMappedViewHandle.ReleasePointer();
        view.Dispose();map.Dispose();
    }
    sealed class Channel(byte* start,byte* wide,bool appInput,long* meta,bool recording,bool controller):ISampleBuffer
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
        public ReserveInfo Reserve{
            get{
                lock(lifetime){
                    if(closed)return default;
                    int mode=(int)Volatile.Read(ref Header[3]);
                    if(!recording||!controller||!Shared)return recovery.Info(mode);
                    long state=Volatile.Read(ref meta[13]);
                    return new(Math.Abs(mode),(int)Volatile.Read(ref meta[10]),(int)(state&255),
                        (int)((state>>8)&255),(int)((state>>16)&255),Volatile.Read(ref meta[14]),
                        (int)(state>>24),Volatile.Read(ref meta[15]));
                }
            }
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
        bool Shared=>meta!=null&&Volatile.Read(ref meta[0])==Accepted;
        public void Reoffer(){
            lock(lifetime)if(!closed&&controller&&meta!=null){
                Volatile.Write(ref meta[0],Offered);
                // Only reset fields owned by the detached host.
                if(recording){
                    Volatile.Write(ref meta[1],0);
                    Volatile.Write(ref meta[2],0);
                }
            }
        }
        public void Streaming(bool active){
            lock(lifetime)if(!closed&&recording&&Shared)
                Volatile.Write(ref meta[2],active?1L:-1L);
        }
        // Only the recording reader publishes. Only the controller drains.
        void PublishReader(){
            if(!recording||controller||!Shared)return;
            if(missing!=0)Interlocked.Add(ref meta[3],missing);
            if(shortages!=0)Interlocked.Add(ref meta[4],shortages);
            if(trimmed!=0)Interlocked.Add(ref meta[5],trimmed);
            if(longest>Volatile.Read(ref meta[6]))Interlocked.Exchange(ref meta[6],longest);
            Volatile.Write(ref meta[7],incidentAt);
            Volatile.Write(ref meta[8],recoveredAt);
            Volatile.Write(ref meta[9],after);
            Volatile.Write(ref meta[10],recovery.TargetMs);
            Volatile.Write(ref meta[14],recovery.ChangedAt);
            Volatile.Write(ref meta[15],recovery.SlewFrames);
            Volatile.Write(ref meta[13],(long)recovery.RecoveryFrames<<24 | (long)recovery.Reason<<16 | (long)recovery.Previous<<8 | (uint)recovery.Phase);
            if(reportRecovery)Interlocked.Exchange(ref meta[11],1);
            if(minBuffered<int.MaxValue){
                long old=Volatile.Read(ref meta[12]);
                if(old==0||minBuffered+1<old)Interlocked.Exchange(ref meta[12],minBuffered+1);
            }
            minBuffered=int.MaxValue;missing=shortages=trimmed=longest=0;reportRecovery=false;
        }
        int outageSamples,continuous,longest,after=-1;
        long incidentAt,recoveredAt;
        bool reportRecovery;
        int minBuffered=int.MaxValue;
        public void UsbTiming(long lateUs){
            lock(lifetime)if(!closed&&lateUs>Volatile.Read(ref Header[6]))Interlocked.Exchange(ref Header[6],lateUs);
        }
        long lastChange;
        public string? PollHealth(){
            ReserveInfo info;
            long delta,late,loss,hits,skip;
            string reader;
            int min,target,capacityMs,peak,remaining; long startAt,backAt;
            lock(lifetime){
                if(closed)return null;
                long drops=Volatile.Read(ref Header[5]);delta=drops-lastDrop;
                lastDrop=drops;
                late=Interlocked.Exchange(ref Header[6],0);
                if(recording&&controller&&Shared){
                    missing=Interlocked.Exchange(ref meta[3],0);
                    shortages=Interlocked.Exchange(ref meta[4],0);
                    trimmed=Interlocked.Exchange(ref meta[5],0);
                    longest=(int)Interlocked.Exchange(ref meta[6],0);
                    incidentAt=Volatile.Read(ref meta[7]);recoveredAt=Volatile.Read(ref meta[8]);
                    after=(int)Volatile.Read(ref meta[9]);
                    reportRecovery=Interlocked.Exchange(ref meta[11],0)!=0;
                    long low=Interlocked.Exchange(ref meta[12],0);
                    minBuffered=low==0?int.MaxValue:(int)(low-1);
                }
                min=minBuffered;minBuffered=int.MaxValue;
                info=Reserve;
                bool adjustment=info.ChangedAt!=lastChange&&info.Previous!=0;
                lastChange=info.ChangedAt;
                if(!adjustment&&delta==0&&late<5000&&missing==0&&shortages==0&&longest==0&&trimmed==0&&!reportRecovery)return null;
                reader=!recording?"engine":!Shared?"unknown":Volatile.Read(ref meta[2]) switch {
                    1=>"active",-1=>"inactive",_=>"unknown"
                };
                reportRecovery=false;
                peak=longest;longest=0;remaining=after;startAt=incidentAt;backAt=recoveredAt;
                loss=missing;hits=shortages;skip=trimmed;target=recording&&controller&&Shared?(int)Volatile.Read(ref meta[10]):recovery.TargetMs;capacityMs=Capacity/96;
                missing=shortages=trimmed=0;
            }
            return $"minQueueMs={(min==int.MaxValue?-1:min)} usbLateUs={late} missingSamples={loss} shortages={hits} overflowSamples={delta} trimSamples={skip} reserveMs={target} capacityMs={capacityMs} readAfterMs={remaining} longestSamples={peak} shortageAt={startAt} restoredAt={backAt} reader={reader} startMs={info.Start} priorMs={info.Previous} cause={info.Reason} changedAt={info.ChangedAt} phase={info.Phase} recoveryFrames={info.RecoveryFrames} slewFrames={info.SlewFrames}";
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
                bool shared=Shared;
                if(shared&&recording&&Volatile.Read(ref meta[2])<0)return;
                long read=Volatile.Read(ref Header[1]);
                // A reader announces itself before sampling discard. Do not
                // reclaim discarded slots while a previous copy is in flight.
                long discard=Volatile.Read(ref Header[2]);
                if(shared&&discard>read&&Interlocked.CompareExchange(ref meta[1],0,0)==0)
                    read=discard;
                long used=pos-read;
                if(pos<0||used<0)return;
                if(used>Capacity-data.Length){Interlocked.Add(ref Header[5],data.Length);return;}
                int at=(int)(pos%Capacity),n=Math.Min(Capacity-at,data.Length);
                data[..n].CopyTo(Samples[at..]);data[n..].CopyTo(Samples);
                Volatile.Write(ref Header[0],pos+data.Length);
            }
        }
        public void AddTo(Span<float> data)=>Pull(data);
        public int RateDelta {get;private set;}
        public bool InputReady {get;private set;}
        public int Pull(Span<float> data)
        {
            lock(lifetime)
            {
                RateDelta=0;InputReady=false;
                if(closed)return 0;
                bool shared=Shared;
                if(shared)Interlocked.Exchange(ref meta[1],1);
                try { return ReadBlock(data); }
                finally { if(shared)Volatile.Write(ref meta[1],0); }
            }
        }
        int ReadBlock(Span<float> data)
        {
                long generation=Volatile.Read(ref Header[4]);
                long discard=Volatile.Read(ref Header[2]);
                if(discard!=lastClear||clearGeneration!=generation)
                {
                    recovery=default;outageSamples=continuous=0;incidentAt=recoveredAt=0;lastClear=discard;clearGeneration=generation;
                }
                long pos=Math.Max(Volatile.Read(ref Header[1]),discard);
                long end=Volatile.Read(ref Header[0]);
                if(pos<0||end<pos||end-pos>Capacity)return 0;
                int available=(int)(end-pos),at=(int)(pos%Capacity);
                bool ready=recovery.Ready;
                int n=recovery.Take(available,data.Length,(int)Volatile.Read(ref Header[3]),Environment.TickCount64,appInput:appInput,capacity:Capacity);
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
                if(incidentAt>0 && recoveredAt==0 && n>0 && received==data.Length){recoveredAt=Environment.TickCount64;reportRecovery=true;}
                InputReady=ready||received>0;
                RateDelta=n-received;
                if(InputReady)recovery.Smooth(data,received);
                Volatile.Write(ref Header[1],pos+n);
                PublishReader();
                return received;
        }
    }
}
