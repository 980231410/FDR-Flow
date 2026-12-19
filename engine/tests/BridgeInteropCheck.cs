using FDMixer;
using System.Buffers.Binary;
using System.Diagnostics;
using System.IO.MemoryMappedFiles;
using System.Net.Sockets;
using System.Text.Json;

internal static class BridgeInteropCheck
{
    static void Check(bool ok,string name){if(!ok)throw new InvalidDataException(name);}
    static void Put(byte[] b,int at,int n)=>BinaryPrimitives.WriteInt32BigEndian(b.AsSpan(at),n);
    static int Get(byte[] b,int at)=>BinaryPrimitives.ReadInt32BigEndian(b.AsSpan(at));
    static void Layout(){
        var factory=new UsbPortFactory("direct");
        Check(factory.Direct,"P2 unavailable");
        Console.WriteLine("LAYOUT "+JsonSerializer.Serialize(AudioBridge.Layout.ToArray()));
        foreach(int length in new[]{4096,400192,1648192,1649856}){
            var name=@"Local\FD.PCM."+Guid.NewGuid().ToString("N");
            using var map=MemoryMappedFile.CreateNew(name,length);
            using var view=map.CreateViewAccessor(0,length);
            if(length==1649856){
                view.Write(1648192,1L);
                Reject(name);
                for(int j=0;j<13;j++)view.Write(1648192+128*j,0x46445231L);
            }
            if(length==4096){Reject(name);continue;}
            using var host=new NativeMapping(name);
            for(int j=0;j<13;j++){
                Check(view.ReadInt64(j*30784+56)==(length==400192?0:1),"wide");
                if(length==1649856)Check(view.ReadInt64(1648192+128*j)==0x46445232,"handshake");
            }
        }
        static void Reject(string name){
            try{using var host=new NativeMapping(name);}catch(InvalidDataException){return;}
            throw new Exception("invalid layout accepted");
        }
    }
    public static void Child(string name,string mode){
        var factory=new UsbPortFactory(mode);
        Check(factory.Native&&factory.Direct==(mode=="direct"),"incorrect host");
        using var bridge=new HostBridge(name,factory.Direct);
        var ports=Enumerable.Range(0,13).Select(i=>(NativeUsbPort)factory.Create(i,"P2")).ToArray();
        try{
            for(int i=0;i<13;i++){
                ports[i].Start();bridge.Bind(ports[i],i,true);
                Console.WriteLine($"{ports[i].Port} {ports[i].BusId}");
            }
            if(factory.Direct)Check(bridge.References==12,"attached count");
            while(Console.ReadLine() is {} cmd){
                if(cmd=="done")break;
                if(cmd=="cycle"){
                    for(int k=0;k<1000;k++){
                        bridge.Bind(ports[0],0,false);
                        Check(bridge.References==11,"detach");
                        bridge.Bind(ports[0],0,true);
                        Check(bridge.References==12,"reopen");
                    }
                    Console.WriteLine("cycled");continue;
                }
                int ms=int.Parse(cmd);
                var t=Stopwatch.StartNew();
                var baseline=GC.GetTotalPauseDuration();
                var garbage=new byte[16][];
                for(int j=0;j<garbage.Length;j++)garbage[j]=new byte[256*1024];
                GC.KeepAlive(garbage);
                GC.Collect(2,GCCollectionMode.Forced,true,true);
                Thread.Sleep(ms);
                Console.WriteLine(FormattableString.Invariant($"PAUSE,{mode},{ms},{t.Elapsed.TotalMilliseconds:F3},{(GC.GetTotalPauseDuration()-baseline).TotalMilliseconds:F4}"));
            }
            for(int i=0;i<13;i++){
                var p=ports[i];
                Check(SpinWait.SpinUntil(()=>p.Outstanding==0,2000),"queued");
                var s=p.Snapshot();
                Console.WriteLine($"PORT,{mode},{i+1},{s[24]},{s[25]},{s[26]},{s[27]},{s[28]},{s[29]},{s[3]},{s[11]},{s[6]}");
                Check(s[28]==s[29]&&s[18]==0,"outstanding lease");
                if(factory.Direct)Check(s[24]==0&&s[26]==0&&s[27]==0&&s[25]==(i is 6 or 7?0UL:132UL),"P2 path");
                else Check(s[24]>0,"missing adapter");
                bridge.Bind(p,i,false);
            }
            if(factory.Direct)Check(bridge.References==1,"mapping leak");
        }finally{foreach(var p in ports)p.Dispose();}
    }
    static async Task Test(string mode,bool pressure,CancellationToken ct){
        using var core=new AudioBridge();
        string exe=Path.Combine(AppContext.BaseDirectory,"FDMixer.Tests.exe");
        using var child=Process.Start(new ProcessStartInfo(exe,$"--pcm-child {core.Name} {mode}"){
            UseShellExecute=false,RedirectStandardInput=true,RedirectStandardOutput=true,CreateNoWindow=true})!;
        var sockets=new List<TcpClient>();
        async Task<string> Line()=>await child.StandardOutput.ReadLineAsync(ct)??throw new Exception("child exited");
        async Task Exchange(int i,int k){
            var stream=sockets[i].GetStream();
            bool mic=i>=8;
            var ring=core.Rings[i];
            if(k<0){
                var ctrl=new byte[48];Put(ctrl,0,1);Put(ctrl,4,500-k);Put(ctrl,32,-1);
                ctrl[41]=11;ctrl[42]=(byte)(k==-1?1:0);ctrl[44]=1;
                await stream.WriteAsync(ctrl,ct);await stream.ReadExactlyAsync(ctrl,ct);
                Check(Get(ctrl,20)==0,"control");return;
            }
            var request=new byte[mic?208:2128];
            Put(request,0,1);Put(request,4,k+1);Put(request,12,mic?1:0);Put(request,16,1);Put(request,24,1920);Put(request,32,10);
            for(int n=0;n<10;n++){Put(request,request.Length-160+n*16,n*192);Put(request,request.Length-156+n*16,192);}
            var block=new float[960];
            short Sample(int step,int index)=>(short)((index%2==0?1:-1)*(1000+i*1450+step*71+index/2));
            if(k<127){
                for(int j=0;j<960;j++){
                    short value=Sample(k,j);block[j]=value/32768f;
                    if(!mic)BinaryPrimitives.WriteInt16LittleEndian(request.AsSpan(48+j*2),value);
                }
                if(mic)ring.Write(block);
            }
            await stream.WriteAsync(request,ct);
            var reply=new byte[mic?2128:208];await stream.ReadExactlyAsync(reply,ct);
            Check(Get(reply,4)==k+1&&Get(reply,24)==1920,"sequence");
            if(!mic){Array.Clear(block);ring.AddTo(block);}
            int index=mic?(k>=2&&k<129?k-2:-1):(i<6&&k>=1&&k<=127?k-1:-1);
            for(int j=0;j<960;j++){
                var actual=mic?BinaryPrimitives.ReadInt16LittleEndian(reply.AsSpan(48+j*2)):block[j]*32768;
                if(actual!=(index<0?0:Sample(index,j)))throw new Exception($"PCM {mode} channel={i} block={k} sample={j} actual={actual} index={index}");
            }
        }
        try{
            for(int i=0;i<13;i++){
                var pair=(await Line()).Split(' ');
                var c=new TcpClient{NoDelay=true};sockets.Add(c);
                await c.ConnectAsync("127.0.0.1",int.Parse(pair[0]),ct);
                var hello=new byte[40];Put(hello,0,0x01118003);
                System.Text.Encoding.ASCII.GetBytes(pair[1]).CopyTo(hello,8);
                await c.GetStream().WriteAsync(hello,ct);
                await c.GetStream().ReadExactlyAsync(new byte[320],ct);
                await Exchange(i,-1);
            }
            if(mode=="direct"){
                child.StandardInput.WriteLine("cycle");Check(await Line()=="cycled","cycle");
            }
            var timer=Stopwatch.StartNew();
            async Task Pause(){
                if(!pressure)return;
                foreach(int n in new[]{10,40,100,300}){
                    await Task.Delay(80,ct);
                    child.StandardInput.WriteLine(n);Console.WriteLine(await Line());
                }
            }
            async Task Drive(int i){
                for(int k=0;k<132;k++)await Exchange(i,k);
                if(i>=8){
                    Check(core.Rings[i].PollHealth()?.Contains("missingSamples=2880 shortages=1 ")==true&&core.Rings[i].PollHealth()==null,"incremental loss");
                    await Exchange(i,-2);
                    for(int k=0;k<100;k++)core.Rings[i].Write(new float[960]);
                    Check(core.Rings[i].BufferedMs==0&&core.Rings[i].PollHealth()==null,"inactive");
                }
            }
            await Task.WhenAll(Enumerable.Range(0,13).Select(Drive).Append(Pause()));
            child.StandardInput.WriteLine("done");
            for(int i=0;i<13;i++)Console.WriteLine(await Line());
            await child.WaitForExitAsync(ct);
            Check(child.ExitCode==0,"child status");
            Console.WriteLine($"PASS {mode} pressure={pressure} elapsedMs={timer.ElapsedMilliseconds}");
        }finally{
            child.StandardInput.Close();foreach(var c in sockets)c.Dispose();
            if(!child.WaitForExit(2000))child.Kill();
        }
    }
    public static void Run(){
        Layout();
        using var timeout=new CancellationTokenSource(60000);
        foreach(bool pressure in new[]{false,true})
            foreach(string mode in new[]{"rust","direct"})Test(mode,pressure,timeout.Token).GetAwaiter().GetResult();
    }
}
