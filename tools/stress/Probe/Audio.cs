using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Text.Json;
using NAudio.Wave;
using NAudio.CoreAudioApi;

static partial class Check
{
    static readonly double[,] wave=new double[6,48];
    static readonly long q0=Stopwatch.GetTimestamp(), epoch=DateTimeOffset.UtcNow.ToUnixTimeMilliseconds();
    static long Now()=>epoch+Stopwatch.GetElapsedTime(q0).Ticks/10000;
    static void Say(object x){Console.WriteLine(JsonSerializer.Serialize(x));Console.Out.Flush();}
    static ushort Next(ushort v)=>(ushort)((v>>1)^((v&1)==0?0:0xb400));
    static void Fill(Span<float> data,int lane,ref int phase,ref ushort code){
        for(int i=0;i<data.Length;i+=2){
            double x=0;
            for(int k=0;k<3;k++)if(lane==3||k==lane)x+=wave[2*k+1,phase];
            data[i]=data[i+1]=(float)(x*((code&1)==0?.00048:.00096));
            if(++phase==48){phase=0;code=Next(code);}
        }
    }
    // Two bits per frequency per ear: 0 absent, 1 low, 2 high.
    static int Detect(ReadOnlySpan<float> block){
        int mask=0;
        for(int side=0;side<2;side++)for(int k=0;k<3;k++){
            double a=0,b=0;
            for(int j=0;j<48;j++){
                double x=block[2*j+side];
                a+=x*wave[2*k,j];b+=x*wave[2*k+1,j];
            }
            double mag=(a*a+b*b)/576;
            mask|=(mag<4e-8?0:mag<5.184e-7?1:2)<<(2*(k+3*side));
        }
        return mask;
    }
    static int Selftest(){
        ushort v=1;
        int phase=0;
        var data=new float[96];
        for(int i=0;i<65535;i++){
            int expected=(v&1)==0?0x555:0xaaa;
            Fill(data,3,ref phase,ref v);
            for(int j=1;j<96;j+=2)data[j]*=-1;
            if(Detect(data)!=expected)throw new Exception("marker decode");
            for(int j=1;j<96;j+=2)data[j]=0;
            if(Detect(data)!=(expected&63))throw new Exception("stereo");
        }
        if(v!=1||Detect(new float[96])!=0)throw new Exception("cycle");
        Say(new{selftest=true});
        return 0;
    }
    static unsafe int Stream(string role,string id,int lane,int seconds){
        using var en=new MMDeviceEnumerator();
        using var dev=en.GetDevice(id);
        bool send=role=="send",input=dev.DataFlow==DataFlow.Capture;
        if(input&&(send||lane<4||lane>7))return 2;
        if(input&&lane<7&&!dev.FriendlyName.Contains($"FD Mixer {lane+5:00} "))return 2;
        if(lane>=4&&!input)return 2;
        if(!input&&(lane==4|| (lane==3?dev.FriendlyName.Contains("FD Mixer "):
            !dev.FriendlyName.Contains("FD Mixer 0"+new[]{2,1,3}[lane]+" "))))return 2;
        using var client=dev.CreateAudioClient();
        var fmt=client.MixFormat;
        using var ready=new AutoResetEvent(false);
        bool eventDriven=input&&Environment.GetEnvironmentVariable("FLOW_PROBE_POLL")!="1";
        bool timingOnly=lane>=5;
        bool convert=send&&lane==3&&fmt.SampleRate==44100;
        if(convert)fmt=WaveFormat.CreateIeeeFloatWaveFormat(48000,2);
        if(!timingOnly&&(fmt.BitsPerSample!=32||fmt.Channels!=2||(fmt.SampleRate!=48000&&!(lane==3&&!send&&fmt.SampleRate==44100))||
            (fmt.Encoding!=WaveFormatEncoding.IeeeFloat && !(fmt is WaveFormatExtensible ex&&ex.SubFormat==new Guid("00000003-0000-0010-8000-00aa00389b71")))))
            throw new Exception("Expected 48k stereo float");
        client.Initialize(AudioClientShareMode.Shared,eventDriven?AudioClientStreamFlags.EventCallback:convert?unchecked((AudioClientStreamFlags)0x88000000):send||input?0:AudioClientStreamFlags.Loopback,eventDriven?1000000:15000000,0,fmt,Guid.Empty);
        if(eventDriven)client.SetEventHandle(ready.SafeWaitHandle.DangerousGetHandle());
        using var wr=send?client.AudioRenderClient:null;
        using var rd=send?null:client.AudioCaptureClient;
        int phase=0;ushort code=1;
        int capacity=client.BufferSize;
        void Write(int n){
            if(n<=0)return;
            var ptr=wr!.GetBuffer(n);
            try{Fill(new Span<float>((void*)ptr,n*2),lane,ref phase,ref code);}
            finally{wr.ReleaseBuffer(n,0);}
        }
        if(send)Write(capacity);
        var block=new float[96];int used=0;long phase44=0;float prevL=0,prevR=0;
        var tags=new ushort[Math.Max(2048,capacity/44+2)];
        using var output=new StreamWriter(Console.OpenStandardOutput(),new System.Text.UTF8Encoding(false),65536);
        if(input)Console.Error.WriteLine($"rate={fmt.SampleRate} event={eventDriven} frequency={Stopwatch.Frequency}");
        client.Start();
        long first=Now(),flush=first;
        output.WriteLine($"ready,{first},{capacity},{lane},{id}");output.Flush();
        try{
            while(Now()-first<seconds*1000L&&!File.Exists("STOP.txt")){
                if(send){
                    int pad=client.CurrentPadding;
                    Write(capacity-pad);
                    output.WriteLine($"{Now()},{pad},{capacity-pad}");
                }else for(int r=0;r<200&&rd!.GetNextPacketSize()>0;r++){
                    var ptr=rd.GetBuffer(out int n,out var flags,out long position,out long qpc);
                    if(n==0)break;
                    long stamp=Stopwatch.GetTimestamp();
                    if(timingOnly){
                        // Aggregate only. Do not save microphone PCM.
                        int nonzero=-1;
                        try{
                            if(lane<7 && fmt.BitsPerSample==32 && fmt.Channels==2 &&
                              (fmt.Encoding==WaveFormatEncoding.IeeeFloat || fmt is WaveFormatExtensible m && m.SubFormat==new Guid("00000003-0000-0010-8000-00aa00389b71"))){
                                nonzero=0;
                                if(ptr!=0&&((int)flags&2)==0)
                                    foreach(float sample in new ReadOnlySpan<float>((void*)ptr,2*n))
                                        if(Math.Abs(sample)>0.00004f)nonzero++;
                            }
                        }finally{rd.ReleaseBuffer(n);}
                        output.WriteLine($"{Now()},{position},{n},{(int)flags},{qpc},,{stamp},{nonzero}");
                        continue;
                    }
                    int count=0;
                    try{
                        if(((int)flags&1)!=0){used=0;phase44=0;prevL=prevR=0;}
                        var span=ptr==0||((int)flags&2)!=0?ReadOnlySpan<float>.Empty:new ReadOnlySpan<float>((void*)ptr,n*2);
                        for(int j=0;j<n*2;j+=2){
                            float l=span.IsEmpty?0:span[j],right=span.IsEmpty?0:span[j+1];
                            phase44+=48000;
                            while(phase44>=fmt.SampleRate){
                                phase44-=fmt.SampleRate;
                                float t=phase44/48000f;
                                block[used++]=l+(prevL-l)*t;
                                block[used++]=right+(prevR-right)*t;
                                if(used==96){tags[count++]=(ushort)Detect(block);used=0;}
                            }
                            prevL=l;prevR=right;
                        }}finally{rd.ReleaseBuffer(n);}
                    output.WriteLine($"{Now()},{position},{n},{(int)flags},{qpc},{Convert.ToHexString(MemoryMarshal.AsBytes(tags.AsSpan(0,count)))},{stamp}");
                }
                if(Now()-flush>=500){output.Flush();flush=Now();}
                if(eventDriven)ready.WaitOne(200);else Thread.Sleep(20);
            }
        }finally{client.Stop();}
        return 0;
    }
    static int Main(string[] args){
        for(int j=0;j<48;j++)for(int k=0;k<3;k++){
            double a=Math.PI*(1+k)*j/24;
            wave[k*2,j]=Math.Cos(a);wave[k*2+1,j]=Math.Sin(a);
        }
        if(args is ["selftest"])return Selftest();
        if(args is ["load",var duration,var target]&&int.TryParse(duration,out int sec)&&sec is >0 and <=1800 &&
            int.TryParse(target,out int percent)&&percent is >=95 and <=100)return Load(sec,percent);
        if(args.Length==4&&args[0] is "send" or "read" && int.TryParse(args[1],out int lane)&&lane is >=0 and <=7 &&
           int.TryParse(args[3],out int limit)&&limit is >=1 and <=1920)return Stream(args[0],args[2],lane,limit);
        return 2;
    }
}
