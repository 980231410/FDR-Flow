using FDMixer;
using System.Buffers.Binary;
using System.Net.Sockets;
using System.Diagnostics;

internal static class PerformanceCheck
{
    static void Put(byte[] b,int i,int n)=>BinaryPrimitives.WriteInt32BigEndian(b.AsSpan(i),n);
    static int Get(byte[] b,int i)=>BinaryPrimitives.ReadInt32BigEndian(b.AsSpan(i));
    [System.Runtime.InteropServices.DllImport("winmm")]static extern int timeBeginPeriod(int ms);
    [System.Runtime.InteropServices.DllImport("winmm")]static extern int timeEndPeriod(int ms);
    public static void Sessions()
    {
        using var sampler=new SessionSampler(null);
        int scans=0,devices=0;
        long next=0;
        var clock=Stopwatch.StartNew();
        while(clock.ElapsedMilliseconds<6200)
        {
            if(sampler.Dirty||clock.ElapsedMilliseconds>=next)
            {
                devices=sampler.Refresh().Devices.Count(d=>!d.Input);
                next=clock.ElapsedMilliseconds+sampler.Interval;
                scans++;
            }
            sampler.Sample();
            Thread.Sleep(32);
        }
        Console.WriteLine($"sampler endpoints={devices} scans={scans} discoveries={SessionSampler.Discoveries} faults={SessionSampler.Faults}");
    }
    static async Task<double[]> Test(UsbPortFactory factory,int index,int fault=0)
    {
        using var usb=factory.Create(index,"offline");
        var ring=new AudioRing();
        usb.Ring=ring;
        usb.Start();
        using var socket=new TcpClient{NoDelay=true};
        using var limit=new CancellationTokenSource(10000);
        var ct=limit.Token;
        await socket.ConnectAsync("127.0.0.1",usb.Port,ct);
        using var stream=socket.GetStream();
        var hello=new byte[40];Put(hello,0,0x01118003);
        System.Text.Encoding.ASCII.GetBytes(usb.BusId).CopyTo(hello,8);
        await stream.WriteAsync(hello,ct);
        await stream.ReadExactlyAsync(new byte[320],ct);
        bool mic=index>=8;
        const int bytes=1920, iso=160;
        var request=new byte[48+(mic?0:bytes)+iso];
        var reply=new byte[48+(mic?bytes:0)+iso];
        Put(request,0,1);Put(request,12,mic?1:0);Put(request,16,1);Put(request,24,bytes);Put(request,32,10);
        for(int j=0;j<10;j++){Put(request,request.Length-iso+16*j,192*j);Put(request,request.Length-iso+16*j+4,192);}
        var pcm=new float[960];
        var times=new double[60];
        if(fault!=0)
        {
            if(fault==1)await stream.WriteAsync(request.AsMemory(0,49),ct);
            else if(fault==2)
            {
                Put(request,48+4,-1);
                await stream.WriteAsync(request,ct);
            }
            else
            {
                var burst=new byte[80*request.Length];
                for(int i=0;i<80;i++){Put(request,4,i);request.CopyTo(burst,i*request.Length);}
                await stream.WriteAsync(burst,ct);
            }
            if(fault==1)socket.Close();
            await usb.Lifetime.WaitAsync(ct);
            // Native input is staged before a complete request can claim a queue slot.
            bool stagedOnly=factory.Native&&fault==1;
            if(usb.Outstanding!=0||usb.HighWater>(factory.Native?64:66)||(usb.HighWater==0)!=stagedOnly)
                throw new Exception($"lease fault={fault} outstanding={usb.Outstanding} peak={usb.HighWater}");
            return [];
        }
        for(int k=0;k<times.Length;k++)
        {
            Put(request,4,k+1);
            for(int j=0;j<960;j++){
                short v=(short)((j%2==0?1:-1)*(k*100+j));
                pcm[j]=v/32768f;
                if(!mic)BinaryPrimitives.WriteInt16LittleEndian(request.AsSpan(48+j*2),v);
            }
            if(mic)ring.Write(pcm);
            long start=Stopwatch.GetTimestamp();
            await stream.WriteAsync(request,ct);
            await stream.ReadExactlyAsync(reply,ct);
            times[k]=Stopwatch.GetElapsedTime(start).TotalMilliseconds;
            if(Get(reply,4)!=k+1||Get(reply,24)!=bytes||Get(reply,32)!=10)throw new Exception("header");
            for(int j=0;j<10;j++){
                int p=reply.Length-iso+16*j;
                if(Get(reply,p)!=192*j||Get(reply,p+8)!=192||Get(reply,p+12)!=0)throw new Exception("ISO");
            }
            if(!mic){Array.Clear(pcm);ring.AddTo(pcm);}
            for(int j=0;j<960;j++){
                float sample=mic?BinaryPrimitives.ReadInt16LittleEndian(reply.AsSpan(48+j*2))/32768f:pcm[j];
                if(sample!=(j%2==0?1:-1)*(k*100+j)/32768f)throw new Exception("PCM");
            }
        }
        socket.Close();
        await usb.Lifetime.WaitAsync(ct);
        if(usb.Outstanding!=0)throw new Exception("outstanding lease");
        return times;
    }
    public static void Run(Action<bool,string> check)
    {
        using var mix=new Mixer(true);
        var state=new MixerState();
        mix.WarmRender();
        var startup=AudioTiming.Frame.Snapshot();
        var source=new AudioRing();var dest=new AudioRing();
        Wiring plan=new([new(0,source)],[new(0,dest,true)],[]);
        var block=new float[960];Array.Fill(block,.125f);
        var times=new double[5000];
        long start=0;
        for(int k=-500;k<times.Length;k++){
            if(k==0)start=GC.GetAllocatedBytesForCurrentThread();
            source.Write(block);
            var tick=Stopwatch.GetTimestamp();
            mix.Tick(state,plan);
            if(k>=0)times[k]=Stopwatch.GetElapsedTime(tick).TotalMilliseconds;
            dest.Clear();
        }
        var allocated=GC.GetAllocatedBytesForCurrentThread()-start;
        Array.Sort(times);
        Console.WriteLine($"Perf mixer alloc={allocated} B/5000, P50/P95/P99/max ms={times[2500]:F4}/{times[4750]:F4}/{times[4950]:F4}/{times[^1]:F4}, overruns={times.Count(t=>t>10)}");
        check(allocated==0&&AudioTiming.Frame.Snapshot().Count>=5000,"preallocated timing and allocation-free stable mix loop");
        var feeds=new[]{0,1,2,3,6,7}.Select(row=>new Feed(row,new AudioRing())).ToArray();
        foreach(var feed in feeds)
        {
            var speaker=state.Speakers[feed.Row];
            speaker.Enabled=true;
            if(speaker.Mic)speaker.Device="synthetic";
            speaker.Sends["personal"]=new();
        }
        var six=new Wiring(feeds,[new(0,dest,true)],[]);
        var samplesRead=new float[960];
        int badFrames=0;
        for(int k=0;k<3000;k++)
        {
            if(k%300==0)
            {
                GC.Collect(0,GCCollectionMode.Optimized,false);
                feeds[5]=new Feed(7,new AudioRing());
                six=new Wiring(feeds.ToArray(),six.Outputs,[]);
                mix.Transition(six);
            }
            float marker=(k%32+1)/1024f;
            for(int j=0;j<960;j+=2){block[j]=marker;block[j+1]=-marker;}
            foreach(var feed in feeds)feed.Buffer.Write(block);
            mix.Tick(state,six);
            Array.Clear(samplesRead);
            if(dest.Drain(samplesRead)!=960||samplesRead[^2]!=6*marker||samplesRead[^1]!=-6*marker)badFrames++;
        }
        check(badFrames==0,"3000 marked frames across four applications, two microphones and input swaps");
        Console.WriteLine($"Perf warmup over={startup.Over10}, post-warmup over={AudioTiming.Frame.Snapshot().Over10-startup.Over10}, histogram {AudioTiming.Frame.Snapshot()}, lock wait {AudioTiming.RingWait.Snapshot()}");
        var history=new PlaybackHistory();
        history.Observe(new Session(1,"player.exe","a"),6100);
        history.Observe(new Session(1,"player.exe","b"),100);
        check(history.Visible(state,11099).Length==1&&history.Visible(state,11100).Length==0,"out-of-order observations preserve five second expiry");
        timeBeginPeriod(1);
        try
        {
        foreach(var mode in new[]{"managed","rust"}) {
        var factory=new UsbPortFactory(mode);
        if(factory.Native!=(mode=="rust"))throw new Exception("Incorrect backend "+mode+" at "+UsbPortFactory.LibraryPath);
        Console.WriteLine($"Backend {mode} ABI={UsbPortFactory.Abi} path={UsbPortFactory.LibraryPath}");
        var proc=Process.GetCurrentProcess();
        var cpu=proc.TotalProcessorTime;
        long before=GC.GetTotalAllocatedBytes(true);
        var samples=Task.WhenAll(Enumerable.Range(0,13).Select(i=>Test(factory,i))).GetAwaiter().GetResult();
        long cost=GC.GetTotalAllocatedBytes(true)-before;
        Console.WriteLine($"Combined client and server CPU ms={(proc.TotalProcessorTime-cpu).TotalMilliseconds:F2}");
        for(int i=0;i<samples.Length;i++){
            var sorted=samples[i].Skip(10).Order().ToArray();
            Console.WriteLine(FormattableString.Invariant($"PORT,{mode},{i+1},{sorted[25]:F4},{sorted[47]:F4},{sorted[49]:F4}"));
        }
        var rtt=samples.SelectMany(v=>v).Order().ToArray();
        var warm=samples.SelectMany(v=>v.Skip(10)).Order().ToArray();
        Console.WriteLine($"Perf USB first={samples.Average(v=>v[0]):F2}, warm P99={warm[(int)(warm.Length*.99)]:F2}, peak k={Array.IndexOf(samples[0],samples[0].Max())}");
        Console.WriteLine($"Perf USB loopback allocated={cost} B, P99 RTT={rtt[(int)(rtt.Length*.99)]:F2} ms");
        check(rtt.Length==780,"USB 8 playback and 5 capture, stereo/sequence/ISO");
        Test(factory,0,1).GetAwaiter().GetResult();
        Test(factory,8,2).GetAwaiter().GetResult();
        Test(factory,8,3).GetAwaiter().GetResult();
        check(true,"partial read, invalid ISO, full queue release all leases");
        }
        }
        finally{timeEndPeriod(1);}
    }
}
