using System.Buffers.Binary;
using System.Diagnostics;
using System.Net;
using System.Net.Sockets;
using System.Text;
using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using System.Threading.Channels;
using System.Collections.Concurrent;

namespace FDMixer;

// USB Audio 1.0, one unidirectional stream per Windows endpoint. Protocol reference:
// Virtual-Cables (BSD-2-Clause, see licenses/Virtual-Cables.txt), Linux USB/IP 1.1.1.
internal sealed class UsbAudio : IUsbPort
{
    readonly TcpListener listener=new(IPAddress.Loopback,0);
    readonly CancellationTokenSource stop=new();
    volatile TcpClient? connected;
    readonly bool input;
    readonly byte[][] strings;
    readonly byte[] device, config;
    byte configured, alt;
    readonly int number;
    public string BusId{get;}
    volatile ISampleBuffer? ring;
    public ISampleBuffer? Ring {
        get=>ring;
        set {ring=value;if(input)value?.Streaming(Streaming);}
    }
    public readonly string Product;
    public int Port=>((IPEndPoint)listener.LocalEndpoint).Port;
    public Task Lifetime { get; private set; }=Task.CompletedTask;
    public bool Connected=>connected!=null;
    public volatile bool Streaming;
    public long LastData;
    public string Failure{get;private set;}="";
    readonly UsbIdentity identity;
    public UsbAudio(int index,string name)
    {
        identity=new(index,name);
        input=index>=8;number=index+1;
        device=identity.device;config=identity.config;strings=identity.strings;
        BusId=identity.BusId;Product=identity.Product;
    }
    bool IUsbPort.Streaming=>Streaming;
    int IUsbPort.Outstanding=>Volatile.Read(ref Outstanding);
    int IUsbPort.HighWater=>HighWater;
    public void Start()
    {
        listener.ExclusiveAddressUse=true;
        listener.Start(1);
        Lifetime=Accept();
    }
    public void Dispose(){
        stop.Cancel();listener.Stop();
        var socket=Interlocked.Exchange(ref connected,null);
        if(socket!=null){
            try{socket.Client?.Shutdown(SocketShutdown.Both);}catch(SocketException){}catch(ObjectDisposedException){}
            socket.Dispose();
        }
    }
    static int Read(byte[] bytes,int offset)=>BinaryPrimitives.ReadInt32BigEndian(bytes.AsSpan(offset));
    static void Put(byte[] bytes,int offset,int n)=>BinaryPrimitives.WriteInt32BigEndian(bytes.AsSpan(offset),n);
    internal byte[]? Control(byte[] h)
    {
        var sel=h[43];var value=h[42];
        if((h[40]&0x60)==0x20) return h[41]==1?[]:sel==1?[0x80,0xbb,0]:null;
        switch(h[41])
        {
            case 0: case 12:return [0,0];
            case 1:case 3:case 5:return [];
            case 6:return sel switch {
                1 when value==0=>device,2 when value==0=>config,
                3 when value<strings.Length=>strings[value],_=>null};
            case 8:return [configured];
            case 9:configured=value;alt=0;Streaming=false;Ring?.Streaming(false);Ring?.Clear();return [];
            case 10:return [h[44]==1?alt:(byte)0];
            case 11:
                if(h[44]==1){alt=value;Ring?.Clear();Streaming=alt==1;Ring?.Streaming(Streaming);}
                return [];
            default:return null;
        }
    }
    async Task Accept()
    {
        try
        {
            using var deadline=CancellationTokenSource.CreateLinkedTokenSource(stop.Token);
            deadline.CancelAfter(TimeSpan.FromMilliseconds(DeviceHost.DriverLimitMs+10000));
            while(!stop.IsCancellationRequested)
            {
                using var client=await listener.AcceptTcpClientAsync(deadline.Token);
                client.NoDelay=true;
                using var stream=client.GetStream();
                byte[] request=new byte[40];
                using var handshake=CancellationTokenSource.CreateLinkedTokenSource(deadline.Token);
                handshake.CancelAfter(2500);
                await stream.ReadExactlyAsync(request,handshake.Token);
                if(Read(request,0)!=0x01118003||Encoding.ASCII.GetString(request,8,32).TrimEnd('\0')!=BusId)continue;
                connected=client;
                listener.Stop();
                var info=identity.Info();
                await Service(stream,info);
                break;
            }
        }
        catch(Exception ex) when(ex is not OutOfMemoryException)
        {
            if(!stop.IsCancellationRequested) Failure=ex.Message;
        }
        finally {listener.Stop();Streaming=false;stop.Cancel();}
    }
    sealed class Transfer(byte[] packet)
    {
        public readonly byte[] Packet=packet;
        public int Seq,Frame,Length,Count;
        public long Due,Header,Body,Queued,Completed;
    }
    internal int Outstanding,HighWater;
    static readonly bool pipeline=Environment.GetEnvironmentVariable("FDR_LEGACY_USB")!="1";
    long packetGap,payloadWait,resetDebt,resetCount,writeGap,completion,sendTime,latePeak;
    long startGap,priorPacket,priorWrite;
    // One writer per history, sequence published only after the slot is complete.
    sealed class History {
        readonly (long seq,long at,int value)[] events=new (long,long,int)[1024];
        long cursor;
        public void Add(long us){
            long seq=cursor+1;
            events[seq&1023]=(seq,Environment.TickCount64,(int)Math.Min(us,int.MaxValue));
            Volatile.Write(ref cursor,seq);
        }
        public string Snapshot(long since,long until){
            var text=new StringBuilder();
            long end=Volatile.Read(ref cursor);
            for(long i=Math.Max(1,end-1023);i<=end;i++){
                var entry=events[i&1023];
                if(entry.seq!=i||entry.at<since||entry.at>until||entry.value<2000)continue;
                if(text.Length>900){text.Append("...");break;}
                if(text.Length>0)text.Append(',');
                text.Append(entry.at-since).Append('/').Append(entry.value);
            }
            return text.ToString();
        }
    }
    readonly History arrivals=new(),deliveries=new();
    long traceAt,traceUntil;
    int packetMs,writeMs;
    static long Us(long ticks)=>ticks*1000000/Stopwatch.Frequency;
    static void Peak(ref long field,long value){
        long old;
        while(value>(old=Volatile.Read(ref field))&&Interlocked.CompareExchange(ref field,value,old)!=old){}
    }
    // Only called on the management thread. All peaks expressed in microseconds.
    readonly RealtimeDiagnostics? usbTrace=RealtimeDiagnostics.Enabled?new(2048):null;
    readonly RealtimeDiagnostics? rxTrace=RealtimeDiagnostics.Enabled?new(2048):null;
    static long nextInstance;
    readonly long instance=Interlocked.Increment(ref nextInstance);
    public void Report(){
        usbTrace?.Report(FlowLog.Host,"usb-tx",number,instance);
        rxTrace?.Report(FlowLog.Host,"usb-rx",number,instance);
        long gap=Interlocked.Exchange(ref packetGap,0),body=Interlocked.Exchange(ref payloadWait,0),
            resets=Interlocked.Exchange(ref resetCount,0),debt=Interlocked.Exchange(ref resetDebt,0),
            delivery=Interlocked.Exchange(ref writeGap,0),work=Interlocked.Exchange(ref completion,0),
            txUs=Interlocked.Exchange(ref sendTime,0),late=Interlocked.Exchange(ref latePeak,0);
        long now=Environment.TickCount64;
        if(traceUntil>0 && now>=traceUntil){
            long since=traceAt-3000;
            FlowLog.Host.Write("audio","trace",$"port={number} sinceMs={since} arrivalMsUs={arrivals.Snapshot(since,traceUntil)} deliveryMsUs={deliveries.Snapshot(since,traceUntil)}",BusId);
            traceUntil=0;
        }
        if(!input && traceUntil==0 && (gap>=10000||delivery>=10000)){
            traceAt=Volatile.Read(ref startGap);
            if(traceAt<now-2000||traceAt>now)traceAt=now;
            traceUntil=traceAt+2000;
        }
        if(resets==0 && Math.Max(Math.Max(gap,delivery),Math.Max(body,Math.Max(txUs,Math.Max(work,late))))<5000)return;
        FlowLog.Host.Write("audio","usb",$"port={number} arrivalUs={gap} bodyUs={body} resets={resets} debtUs={debt} deliveryUs={delivery} workUs={work} sendUs={txUs} deadlineUs={late} pending={Volatile.Read(ref Outstanding)} gapAt={Volatile.Read(ref startGap)} streaming={(Streaming?1:0)}",BusId);
    }
    internal long Requests,PayloadBytes,MaxLateTicks;
    // Fast path for the usual 10 ms request. The packet is returned only after
    // WriteAsync completes. Larger and overlapping transfers use the shared pool.
    Transfer? spare=new(new byte[2304]);
    Transfer Rent(int size)
    {
        if(size<=2304&&Interlocked.Exchange(ref spare,null) is {} local)return local;
        return new(System.Buffers.ArrayPool<byte>.Shared.Rent(size));
    }
    void Release(Transfer lease)
    {
        var packet=lease.Packet;
        if(packet.Length==2304)
        {
            Array.Clear(packet);
            Volatile.Write(ref spare,lease);
        }
        else System.Buffers.ArrayPool<byte>.Shared.Return(packet,clearArray:true);
        Interlocked.Decrement(ref Outstanding);
    }
    readonly ConcurrentDictionary<int,byte> active=new();
    readonly SemaphoreSlim tx=new(1);
    async Task Send(NetworkStream stream,ReadOnlyMemory<byte> packet)
    {
        await tx.WaitAsync(stop.Token);
        try {await stream.WriteAsync(packet,stop.Token);}
        finally {tx.Release();}
    }
    static byte[] Reply(int seq,int len,int status=0,int frame=0,int packets=-1,int size=0)
    {
        byte[] data=new byte[48+size];
        Put(data,0,3);Put(data,4,seq);Put(data,20,status);Put(data,24,len);
        Put(data,28,frame);Put(data,32,packets);
        return data;
    }
    async Task Service(NetworkStream stream,byte[] info)
    {
        var queue=Channel.CreateBounded<Transfer>(new BoundedChannelOptions(64){SingleReader=true,SingleWriter=true,AllowSynchronousContinuations=pipeline});
        long next=0;
        var pump=Pump(stream,queue.Reader);
        try
        {
            // Advertise readiness only once the consumer is waiting for work.
            byte[] h=new byte[48];
            await stream.WriteAsync(info,stop.Token);
            while(!stop.IsCancellationRequested)
            {
                await stream.ReadExactlyAsync(h,stop.Token);
                long headerAt=Stopwatch.GetTimestamp();
                int cmd=Read(h,0),seq=Read(h,4);
                if(cmd==2)
                {
                    var ack=new byte[48];Put(ack,0,4);Put(ack,4,seq);
                    if(active.TryRemove(Read(h,20),out _))Put(ack,20,-104);
                    await Send(stream,ack);continue;
                }
                int n=Read(h,24),ep=Read(h,16),count=Read(h,32);
                bool read=Read(h,12)==1;
                if(cmd!=1 || n is <0 or >131072 || count is < -1 or >512)throw new InvalidDataException("USB/IP 请求长度无效");
                if(ep==0 && count<=0)
                {
                    if(!read&&n>0)await stream.ReadExactlyAsync(new byte[n],stop.Token);
                    var response=Control(h);
                    if(h[41] is 9 or 11){priorPacket=0;Interlocked.Exchange(ref priorWrite,0);next=0;}
                    int actual=response==null?0:read?Math.Min(Math.Min(response.Length,n),BinaryPrimitives.ReadUInt16LittleEndian(h.AsSpan(46))):n;
                    var reply=Reply(seq,actual,response==null?-32:0,size:read?actual:0);
                    if(read&&actual>0)response!.AsSpan(0,actual).CopyTo(reply.AsSpan(48));
                    await Send(stream,reply);
                    continue;
                }
                if(ep!=1 || count<1 || read!=input)throw new InvalidDataException("音频传输方向无效");
                // One lease holds the header, payload capacity and ISO table.
                // IN requests have no payload until the consumer encodes it.
                var job=Rent(48+n+count*16);
                var packet=job.Packet;
                HighWater=Math.Max(HighWater,Interlocked.Increment(ref Outstanding));
                bool queued=false;
                try
                {
                    long header=Stopwatch.GetTimestamp();
                    // OUT payload and ISO descriptors occupy one contiguous range.
                    await stream.ReadExactlyAsync(packet.AsMemory(read?48+n:48,(read?0:n)+count*16),stop.Token);
                    long now=Stopwatch.GetTimestamp();
                    Peak(ref payloadWait,Us(now-header));
                    if(priorPacket!=0){
                        long elapsed=Us(now-priorPacket)-packetMs*1000L;
                        arrivals.Add(elapsed);Peak(ref packetGap,elapsed);
                    }
                    priorPacket=now;packetMs=count;
                    if(next<now-Stopwatch.Frequency/25){
                        if(next!=0){Peak(ref resetDebt,Us(now-next));Interlocked.Increment(ref resetCount);}
                        next=now;
                    }
                    next+=count*Stopwatch.Frequency/1000;
                    job.Seq=seq;
                    // USB/IP ISO_ASAP capture: first full-speed frame, in host QPC milliseconds.
                    job.Frame=input && (Read(h,20)&2)!=0
                        ?unchecked((int)((Int128)next*1000/Stopwatch.Frequency-count))
                        :Read(h,28);
                    job.Length=n;job.Count=count;job.Due=next;
                    job.Header=headerAt;
                    job.Body=now;
                    job.Queued=Stopwatch.GetTimestamp();
                    rxTrace?.Push(now-headerAt,seq,headerAt,now,job.Queued,next);
                    if(!active.TryAdd(seq,1) || !queue.Writer.TryWrite(job))
                        throw new InvalidDataException("音频传输排队超限");
                    queued=true;
                    Requests++;PayloadBytes+=n;
                }
                finally {if(!queued)Release(job);}
            }
        }
        finally
        {
            queue.Writer.TryComplete();stop.Cancel();
            try {await pump;}
            finally
            {
                while(queue.Reader.TryRead(out var pending))Release(pending);
                active.Clear();
            }
        }
    }
    // A single deadline queue for all ports. Even a past-due transfer yields
    // to the scheduler so a backlog on one port cannot monopolise the pump.
    readonly struct Deadline(long ticks,CancellationToken token):ICriticalNotifyCompletion
    {
        public Deadline GetAwaiter()=>this;
        public bool IsCompleted=>false;
        public void GetResult()=>token.ThrowIfCancellationRequested();
        public void OnCompleted(Action resume)=>UnsafeOnCompleted(resume);
        public void UnsafeOnCompleted(Action resume)=>Clock.Enqueue(ticks,token,resume);
    }
    static class Clock
    {
        static readonly AutoResetEvent changed=new(false);
        static readonly PriorityQueue<(Action Resume,CancellationToken Stop),long> jobs=new(16);
        [DllImport("kernel32.dll",EntryPoint="CreateWaitableTimerExW")]static extern IntPtr CreateTimer(IntPtr sa,IntPtr name,uint flags,uint access);
        [DllImport("kernel32.dll")]static extern bool SetWaitableTimer(IntPtr timer,ref long due,int period,IntPtr fn,IntPtr arg,bool wake);
        static Clock(){new Thread(Loop){IsBackground=true,Name="FD USB audio",Priority=ThreadPriority.AboveNormal}.Start();}
        public static void Enqueue(long due,CancellationToken token,Action resume){
            lock(jobs)jobs.Enqueue((resume,token),due);
            changed.Set();
        }
        static void Loop(){
            var registration=AudioScheduling.Enter(FlowLog.Host,"usb-clock");
            try { Dispatch(); }
            finally { AudioScheduling.Leave(registration); }
        }
        static void Dispatch(){
            var timer=CreateTimer(0,0,2,0x100002);
            using var alarm=new AutoResetEvent(false);
            if(timer!=0)alarm.SafeWaitHandle=new Microsoft.Win32.SafeHandles.SafeWaitHandle(timer,true);
            WaitHandle[] handles=[changed,alarm];
            while(true){
                Action? resume=null;long left=0;
                lock(jobs){
                    if(jobs.TryPeek(out var job,out var due)){
                        left=due-Stopwatch.GetTimestamp();
                        if(left<=0||job.Stop.IsCancellationRequested)resume=jobs.Dequeue().Resume;
                    }
                }
                if(resume!=null){resume();continue;}
                if(left<=0){changed.WaitOne();continue;}
                long interval=-Math.Clamp(left*10000000/Stopwatch.Frequency,1,200000);
                if(timer!=0&&SetWaitableTimer(timer,ref interval,0,0,0,false))WaitHandle.WaitAny(handles);
                else changed.WaitOne(Math.Max(1,(int)(-interval/10000)));
            }
        }
    }
    async ValueTask ReturnResponse(NetworkStream stream,Transfer job,int length)
    {
        long start=Stopwatch.GetTimestamp();
        try{
            await Send(stream,job.Packet.AsMemory(0,length));
            usbTrace?.Push(Stopwatch.GetTimestamp()-job.Queued,job.Seq,job.Queued,job.Due,job.Completed,start);
        }
        catch{stop.Cancel();throw;}
        finally{Peak(ref sendTime,Us(Stopwatch.GetTimestamp()-start));Release(job);}
    }
    async Task Pump(NetworkStream stream,ChannelReader<Transfer> reader)
    {
        ValueTask pending=default;
        try
        {
            await foreach(var job in reader.ReadAllAsync(stop.Token))
            {
                bool transferred=false;
                try
                {
                    await new Deadline(job.Due,stop.Token);
                    if(!active.TryRemove(job.Seq,out _))continue;
                    long late=Stopwatch.GetTimestamp()-job.Due;
                    MaxLateTicks=Math.Max(MaxLateTicks,late);
                    if(late>Stopwatch.Frequency/500)Ring?.UsbTiming(late*1000000/Stopwatch.Frequency);
                    Peak(ref latePeak,Us(late));
                    long begin=Stopwatch.GetTimestamp();
                    int length=Complete(job);
                    long done=Stopwatch.GetTimestamp(),previous=Interlocked.Exchange(ref priorWrite,done);
                    job.Completed=done;
                    Peak(ref completion,Us(done-begin));
                    if(previous!=0){
                        long elapsed=Us(done-previous)-writeMs*1000L;
                        if(elapsed>Volatile.Read(ref writeGap))Interlocked.Exchange(ref startGap,Environment.TickCount64);
                        deliveries.Add(elapsed);Peak(ref writeGap,elapsed);
                    }
                    writeMs=job.Count;
                    Interlocked.Exchange(ref LastData,Environment.TickCount64);
                    // Permit one outstanding audio reply per port. Only its sender
                    // can release the lease. A blocked port never holds the clock.
                    var prior=pending;pending=default;await prior;
                    transferred=true;
                    pending=ReturnResponse(stream,job,length);
                    if(!pipeline || pending.IsCompleted){
                        var sent=pending;pending=default;await sent;
                    }
                }
                finally {if(!transferred)Release(job);}
            }
        }
        finally {stop.Cancel();await pending;}
    }
    int Complete(Transfer job)
    {
        var b=job.Packet;
        b.AsSpan(0,48).Clear();
        int iso=48+job.Length,actual=0;
        for(int p=iso;p<iso+16*job.Count;p+=16)
        {
            int size=Math.Min(192,Math.Min(job.Length-actual,Read(b,p+4)));
            if(size<0)throw new InvalidDataException();
            Put(b,p+8,size);Put(b,p+12,0);actual+=size;
        }
        Put(b,0,3);Put(b,4,job.Seq);Put(b,24,actual);Put(b,28,job.Frame);Put(b,32,job.Count);
        var payload=b.AsSpan(48,actual);
        if(input)
        {
            if((actual&1)!=0)payload[^1]=0;
            Encode(payload);
        }
        else if(Ring!=null)Decode(payload);
        int offset=input?48+actual:48;
        if(iso!=offset)b.AsSpan(iso,16*job.Count).CopyTo(b.AsSpan(offset));
        return offset+16*job.Count;
    }
    internal void Encode(Span<byte> destination)
    {
        // A real capture request also wakes a reader after a host reconnect.
        if(input&&!Streaming){Streaming=true;Ring?.Streaming(true);}
        EncodePcm(destination,Ring);
    }
    internal static void EncodePcm(Span<byte> destination,ISampleBuffer? ring){
        Span<float> tmp=stackalloc float[960];
        while(destination.Length>=2)
        {
            var samples=tmp[..Math.Min(tmp.Length,destination.Length/2)];
            samples.Clear();ring?.AddTo(samples);
            for(int j=0;j<samples.Length;j++)BinaryPrimitives.WriteInt16LittleEndian(destination[(j*2)..],(short)Math.Clamp(MathF.Round(samples[j]*32768),-32768,32767));
            destination=destination[(samples.Length*2)..];
        }
    }
    internal void Decode(ReadOnlySpan<byte> source)=>DecodePcm(source,Ring);
    internal static void DecodePcm(ReadOnlySpan<byte> source,ISampleBuffer? ring)
    {
        Span<float> tmp=stackalloc float[960];
        while(source.Length>=2)
        {
            int n=Math.Min(tmp.Length,source.Length/2);
            for(int j=0;j<n;j++)tmp[j]=BinaryPrimitives.ReadInt16LittleEndian(source[(j*2)..])/32768f;
            ring?.Write(tmp[..n]);source=source[(n*2)..];
        }
    }
}
