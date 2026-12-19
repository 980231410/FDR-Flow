using System.Runtime.InteropServices;
using Microsoft.Win32.SafeHandles;
namespace FDMixer;

internal sealed unsafe class NativeUsbPort:IUsbPort
{
    [StructLayout(LayoutKind.Sequential)]
    struct Init{
        internal uint Size,Version,Number,Timeout;
        internal ulong Generation;
        internal byte* Info;
        internal uint Length,Direct;
    }
    delegate int Callback(ulong generation,ulong epoch,uint seq,uint op,byte* data,uint size,ulong late);
    [DllImport("flow_rt")]static extern nint flow_create(ref Init init,out uint port);
    [DllImport("flow_rt")]static extern int flow_run(Owner port,Callback cb);
    [DllImport("flow_rt")]static extern void flow_bind(Owner port,ulong epoch);
    [DllImport("flow_rt")]static extern int flow_stats(Owner port,ulong* data,uint count,uint reset);
    [DllImport("flow_rt")]static extern void flow_stop(Owner port);
    [DllImport("flow_rt")]static extern void flow_destroy(nint port);
    sealed class Owner:SafeHandleZeroOrMinusOneIsInvalid{
        internal Owner(nint p):base(true)=>SetHandle(p);
        protected override bool ReleaseHandle(){flow_destroy(handle);return true;}
    }
    static long serial;
    readonly ulong generation=(ulong)Interlocked.Increment(ref serial);
    readonly object lifecycle=new(),pcm=new();
    readonly Owner handle;
    [DllImport("flow_rt")]static extern int flow_attach(Owner port,nint map,ulong epoch);
    readonly bool direct;
    NativeMapping? current;
    public void Attach(NativeMapping? map){
        lock(lifecycle){
            if(disposed||ReferenceEquals(current,map))return;
            if(!direct)throw new InvalidOperationException();
            bool held=false;
            try{
                map?.DangerousAddRef(ref held);
                if(flow_attach(handle,map?.DangerousGetHandle()??0,++epoch)!=0){
                    flow_stop(handle);
                    throw new IOException("PCM 解绑超时，已隔离旧映射并停止端口");
                }
                current=map;
            }finally{if(held)map!.DangerousRelease();}
        }
    }
    internal ulong[] Snapshot(){
        lock(lifecycle){
            var data=new ulong[32];
            fixed(ulong* s=data)if(flow_stats(handle,s,32,0)!=0)throw new IOException();
            return data;
        }
    }
    readonly int number;
    bool disposed,active;
    ulong epoch;
    ISampleBuffer? ring;
    public string BusId{get;}
    public int Port{get;}
    public Task Lifetime{get;private set;}=Task.CompletedTask;
    public string Failure{get;private set;}="";
    public NativeUsbPort(int index,string name,bool direct=false){
        this.direct=direct;
        var id=new UsbIdentity(index,name);
        BusId=id.BusId;number=index+1;
        var packed=id.Packed();
        fixed(byte* ptr=packed){
            var init=new Init{Size=(uint)sizeof(Init),Version=UsbPortFactory.Abi,Number=(uint)number,
                Timeout=DeviceHost.DriverLimitMs+10000,Generation=generation,Info=ptr,Length=(uint)packed.Length,Direct=direct?1u:0u};
            handle=new(flow_create(ref init,out var port));
            if(handle.IsInvalid)throw new IOException("USB/IP 本地监听初始化失败");
            Port=(int)port;
        }
    }
    public ISampleBuffer? Ring{
        get{lock(pcm)return ring;}
        set{
            lock(lifecycle){
                if(disposed)return;
                lock(pcm){
                    if(direct)throw new InvalidOperationException("Use native attachment");
                    if(ReferenceEquals(ring,value))return;
                    ring=value;
                    flow_bind(handle,value==null?0:++epoch);
                    if(number>=9)value?.Streaming(active);
                }
            }
        }
    }
    int Transfer(ulong gen,ulong binding,uint seq,uint op,byte* data,uint size,ulong late){
        try{
            if(gen!=generation||size>131072)return 4;
            lock(pcm){
                if(op>=2){active=op==3;ring?.Clear();ring?.Streaming(active);return 0;}
                if(binding!=epoch||ring==null)return 0;
                if(late>2000)ring.UsbTiming((long)late);
                var bytes=new Span<byte>(data,(int)size);
                if(op==1){
                    if(!active){active=true;ring.Streaming(true);}
                    UsbAudio.EncodePcm(bytes,ring);
                }else UsbAudio.DecodePcm(bytes,ring);
                return 0;
            }
        }catch(Exception){return -1;}
    }
    public void Start(){
        lock(lifecycle){
            ObjectDisposedException.ThrowIf(disposed,this);
            if(started)throw new InvalidOperationException();
            started=true;
            Lifetime=Task.Factory.StartNew(()=>{
                try{
                    int code=flow_run(handle,Transfer);
                    if(code!=0)Failure=$"USB/IP native status {code}";
                }catch(Exception ex){Failure=ex.Message;}
                finally{
                    lock(pcm){active=false;ring?.Streaming(false);}
                }
            },CancellationToken.None,TaskCreationOptions.LongRunning,TaskScheduler.Default);
        }
    }
    bool started;
    int Stat(int i){
        lock(lifecycle){
            if(disposed)return 0;
            ulong* s=stackalloc ulong[32];
            return flow_stats(handle,s,32,0)==0?(int)s[i]:0;
        }
    }
    public bool Connected=>Stat(0)!=0;
    public bool Streaming=>Stat(1)!=0;
    public int Outstanding=>Stat(2);
    public int HighWater=>Stat(3);
    public void Report(){
        lock(lifecycle){
            if(disposed)return;
            ulong* s=stackalloc ulong[32];
            if(flow_stats(handle,s,32,1)!=0||s[0]==0&&s[12]==0)return;
            if(!RealtimeDiagnostics.Enabled&&s[6]==0&&s[4]<5000&&s[8]<5000&&s[11]<5000&&s[18]==0&&s[17]!=0)return;
            FlowLog.Host.Write("audio","usb",$"port={number} backend=rust direct={(direct?1:0)} callbacks={s[24]} pcmPackets={s[25]} alloc={s[26]} frees={s[27]} rents={s[28]} returns={s[29]} generation={generation} tid={s[16]} mmcss={s[17]} arrivalUs={s[4]} bodyUs={s[5]} resets={s[6]} debtUs={s[7]} deliveryUs={s[8]} workUs={s[9]} sendUs={s[10]} deadlineUs={s[11]} pending={s[2]} highWater={s[3]} requests={s[12]} unbound={s[13]} severe={s[14]} adjust={s[15]} poolFull={s[18]} canceled={s[19]} reconfigs={s[20]} resetUs={s[21]} gapFrames={s[22]} recoveryUs={s[23]} streaming={s[1]}",BusId);
        }
    }
    public void Dispose(){
        lock(lifecycle){
            if(disposed)return;
            disposed=true;
            flow_stop(handle);
            try{Lifetime.GetAwaiter().GetResult();}
            finally{if(current!=null)flow_attach(handle,0,++epoch);current=null;lock(pcm)ring=null;handle.Dispose();}
        }
    }
}
