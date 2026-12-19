using System.Runtime.InteropServices;
using Microsoft.Win32.SafeHandles;
namespace FDMixer;

internal sealed unsafe class NativeMonitor:SafeHandleZeroOrMinusOneIsInvalid,IMonitorOutput
{
    const string Lib="flow_rt.dll";
    const int Count=40;
    [DllImport(Lib),DefaultDllImportSearchPaths(DllImportSearchPath.AssemblyDirectory|DllImportSearchPath.System32)] static extern uint flow_version();
    [DllImport(Lib),DefaultDllImportSearchPaths(DllImportSearchPath.AssemblyDirectory|DllImportSearchPath.System32)] static extern uint flow_monitor_abi();
    [DllImport(Lib),DefaultDllImportSearchPaths(DllImportSearchPath.AssemblyDirectory|DllImportSearchPath.System32)] static extern nint flow_monitor_open(char* id,nuint len,int mode,out int hr);
    [DllImport(Lib),DefaultDllImportSearchPaths(DllImportSearchPath.AssemblyDirectory|DllImportSearchPath.System32)] static extern void flow_monitor_write(NativeMonitor h,float* block,nuint n);
    [DllImport(Lib),DefaultDllImportSearchPaths(DllImportSearchPath.AssemblyDirectory|DllImportSearchPath.System32)] static extern void flow_monitor_control(NativeMonitor h,int op,int value);
    [DllImport(Lib),DefaultDllImportSearchPaths(DllImportSearchPath.AssemblyDirectory|DllImportSearchPath.System32)] static extern int flow_monitor_stats(NativeMonitor h,long* stats,nuint count);
    [DllImport(Lib),DefaultDllImportSearchPaths(DllImportSearchPath.AssemblyDirectory|DllImportSearchPath.System32)] static extern int flow_monitor_event(NativeMonitor h,long seq,long* data);
    [DllImport(Lib),DefaultDllImportSearchPaths(DllImportSearchPath.AssemblyDirectory|DllImportSearchPath.System32)] static extern int flow_monitor_close(nint h);
    static readonly Lazy<bool> compatible=new(()=>{
        var path=Path.Combine(Path.GetDirectoryName(typeof(NativeMonitor).Assembly.Location)!,Lib);
        if(!NativeLibrary.TryLoad(path,out var dll))return false;
        try{
            foreach(string op in new[]{"abi","open","write","control","stats","event","close"})
                if(!NativeLibrary.TryGetExport(dll,"flow_monitor_"+op,out _))return false;
            return flow_version()==0x10002&&flow_monitor_abi()==0x10001;
        }finally{NativeLibrary.Free(dll);}
    });
    static readonly bool trace=Environment.GetEnvironmentVariable("FDR_MONITOR_TRACE")=="1";
    long seen,late,missing,lost;
    int generation;
    NativeMonitor():base(true){}
    internal static NativeMonitor? Open(string id,int mode,int gen,out int error){
        error=-1;
        try{
            if(!compatible.Value)return null;
            var m=new NativeMonitor{generation=gen};
            fixed(char* p=id)m.SetHandle(flow_monitor_open(p,(nuint)id.Length,mode,out error));
            if(m.IsInvalid){m.Dispose();return null;}
            return m;
        }catch(Exception e) when(e is DllNotFoundException or BadImageFormatException or EntryPointNotFoundException){error=e.HResult;return null;}
    }
    protected override bool ReleaseHandle(){
        if(flow_monitor_close(handle)!=0){
            try{FlowLog.Core.Write("audio","monitor",$"generation={generation} stopTimeout=1 workerRetained=1");}
            catch(Exception){System.Diagnostics.Trace.WriteLine("WASAPI stop timeout");}
        }
        return true;
    }
    internal void Read(Span<long> v){
        if(v.Length!=Count)throw new ArgumentException();
        fixed(long* p=v)if(flow_monitor_stats(this,p,Count)!=0)throw new InvalidOperationException();
    }
    long Field(int i){Span<long> v=stackalloc long[Count];Read(v);return v[i];}
    public MonitorStats Status{get{
        Span<long> v=stackalloc long[Count];Read(v);
        return new((int)((v[7]+47)/48),v[2]<0?-1:(int)v[2]*2,v[8],v[9]*2,(int)v[11],(int)v[6],(int)v[5],(int)v[31],(int)v[3],(int)v[32]);
    }}
    public ReserveInfo Reserve{get{
        Span<long> v=stackalloc long[Count];Read(v);
        return new(Math.Abs((int)v[1]),(int)v[14],(int)v[15],(int)v[16],(int)v[17],v[18],(int)v[19],v[20]);
    }}
    public int BufferedMs=>(int)(Field(4)/96);
    public double QueueMs=>Field(4)/96d;
    public void Write(ReadOnlySpan<float> samples){
        if(samples.Length!=960)throw new ArgumentException("Expected 10 ms stereo PCM");
        fixed(float* p=samples)flow_monitor_write(this,p,960);
    }
    public void AddTo(Span<float> samples)=>throw new NotSupportedException();
    public void SetQueue(int mode)=>flow_monitor_control(this,1,mode);
    public void Clear()=>flow_monitor_control(this,0,0);
    public bool TryChange(int mode){
        var st=Status;
        if(mode==0||st.Restart!=0||Math.Abs(mode)*48>st.CapacityFrames||Math.Abs(mode)*48<st.PeriodFrames)return false;
        flow_monitor_control(this,2,mode);return true;
    }
    public void Report(){
        Span<long> v=stackalloc long[Count];Read(v);
        if(seen==0||late!=v[10]||missing!=v[13]||lost!=v[9]||v[3]!=0||trace){
            FlowLog.Core.Write("audio","monitor",$"backend=wasapi generation={generation} tid={v[23]} mmcss={v[24]} hr=0x{(uint)v[3]:X8} lowHr=0x{(uint)v[26]:X8} deviceRate={v[27]} channels={v[28]} periodFrames={v[6]} capacityFrames={v[5]} playbackMs={v[7]/48d} queuedMs={v[4]/96d} paddingSamples={2*v[2]} afterFrames={v[31]} late={v[10]-late} missingSamples={2*(v[13]-missing)} droppedTotal={2*v[9]} peakGapMs={v[12]} clockHz={v[25]} qpcHz={v[29]} event={v[22]}");
        }
        if(trace){
            long* row=stackalloc long[10];
            for(long i=Math.Max(seen+1,v[22]-1023);i<=v[22];i++)
                if(flow_monitor_event(this,i,row)==0)
                    FlowLog.Core.Write("audio","wasapi",$"gen={generation} seq={i} wake={row[1]} begin={row[2]} end={row[3]} padding={row[4]} available={row[5]} frames={row[6]} valid={row[7]} clock={row[8]} after={row[9]}");
        }
        seen=v[22];late=v[10];missing=v[13];lost=v[9];
    }
}
