using System.Runtime.InteropServices;
using System.Security.Cryptography;
namespace FDMixer;

internal sealed class UsbPortFactory
{
    internal const uint Abi=0x10002;
    internal readonly bool Native,Direct;
    internal string Capability=>Direct?"rust-pcm-v2":Native?"rust-adapter-v1":"managed";
    delegate int LayoutFn([Out] uint[] data,uint length);
    internal static readonly string LibraryPath=Path.Combine(Path.GetDirectoryName(typeof(UsbPortFactory).Assembly.Location)!,"flow_rt.dll");
    // Exactly one library per process. Never consult the working directory or PATH.
    static readonly Lazy<nint> Library=new(()=>{
        nint dll=NativeLibrary.Load(LibraryPath);
        try{
            foreach(string op in new[]{"version","layout","open","close","clear","refs","attach","create","run","bind","stats","stop","destroy"})
                NativeLibrary.GetExport(dll,"flow_"+op);
            if(Marshal.GetDelegateForFunctionPointer<VersionFn>(NativeLibrary.GetExport(dll,"flow_version"))()!=Abi)
                throw new BadImageFormatException("flow_rt ABI mismatch");
            var layout=new uint[AudioBridge.Layout.Length];
            var query=Marshal.GetDelegateForFunctionPointer<LayoutFn>(NativeLibrary.GetExport(dll,"flow_layout"));
            if(query(layout,(uint)layout.Length)!=0||!AudioBridge.Layout.SequenceEqual(layout))
                throw new BadImageFormatException("PCM layout mismatch");
            NativeLibrary.SetDllImportResolver(typeof(UsbPortFactory).Assembly,(name,_,_)=>name=="flow_rt"?dll:0);
            return dll;
        }catch{NativeLibrary.Free(dll);throw;}
    });
    delegate uint VersionFn();
    public UsbPortFactory(string? mode=null)
    {
        bool direct=mode=="direct"||mode==null&&Environment.GetEnvironmentVariable("FDR_PCM_BACKEND")!="adapter";
        mode??=Environment.GetEnvironmentVariable("FDR_USB_BACKEND");
        if(mode!="managed"){
            try{
                _=Library.Value;
                var hash=Convert.ToHexString(SHA256.HashData(File.ReadAllBytes(LibraryPath)));
                FlowLog.Host.Write("backend","rust",$"abi={Abi} build={hash} path={LibraryPath}");
                Native=true;Direct=direct;
                FlowLog.Host.Write("pcm","selected",Capability);
                return;
            }catch(Exception e) when(e is DllNotFoundException or EntryPointNotFoundException or BadImageFormatException or IOException or UnauthorizedAccessException){
                FlowLog.Host.Write("backend","fallback",e.Message);
            }
        }
        FlowLog.Host.Write("backend","managed",typeof(UsbPortFactory).Assembly.ManifestModule.ModuleVersionId.ToString());
    }
    public IUsbPort Create(int index,string name)=>Native?new NativeUsbPort(index,name,Direct):new UsbAudio(index,name);
}
