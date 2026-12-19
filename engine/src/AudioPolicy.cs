using System.Runtime.InteropServices;
using NAudio.CoreAudioApi;
namespace FDMixer;
internal static class AudioPolicy
{
    [ComImport,InterfaceType(ComInterfaceType.InterfaceIsIUnknown),Guid("F8679F50-850A-41CF-9C72-430F290290C8")]
    interface IPolicyConfig
    {
        void Mix();void Format();void Reset();void SetFormat();void Period();void SetPeriod();
        void GetMode();void SetMode();void GetProperty();
        void SetProperty([MarshalAs(UnmanagedType.LPWStr)]string device,int store,ref Key key,ref Variant value);
        void SetDefault([MarshalAs(UnmanagedType.LPWStr)]string device,Role role);
        void SetEndpointVisibility([MarshalAs(UnmanagedType.LPWStr)]string device,[MarshalAs(UnmanagedType.Bool)]bool enabled);
    }
    public static void Enable(string id,bool enabled)
    {
        var policy=Create();
        try {policy.SetEndpointVisibility(id,enabled);}
        finally {Marshal.FinalReleaseComObject(policy);}
    }
    [StructLayout(LayoutKind.Sequential)]struct Key{public Guid id;public uint pid;}
    [StructLayout(LayoutKind.Explicit,Size=24)]struct Variant{[FieldOffset(0)]public short type;[FieldOffset(8)]public nint str;}
    static IPolicyConfig Create()=>(IPolicyConfig)Activator.CreateInstance(Type.GetTypeFromCLSID(new Guid("870af99c-171d-4f9e-af0d-e63df40c2bc9"))!)!;
    public static void Rename(string id,string name)
    {
        var policy=Create();
        var v=new Variant{type=31,str=Marshal.StringToCoTaskMemUni(name)};
        try {
            var k=new Key{id=new("a45c254e-df1c-4efd-8020-67d146a850e0"),pid=2};
            policy.SetProperty(id,0,ref k,ref v);
        }
        finally {Marshal.FreeCoTaskMem(v.str);Marshal.FinalReleaseComObject(policy);}
    }
    public static Dictionary<Role,string> Defaults(MMDeviceEnumerator e,DataFlow flow)
    {
        Dictionary<Role,string> result=[];
        foreach(var role in new[]{Role.Console,Role.Multimedia,Role.Communications})
            if(e.TryGetDefaultAudioEndpoint(flow,role,out var d))using(d)result[role]=d.ID;
        // MMDeviceEnumerator may return a per-application override. Never use
        // it as evidence for writing or restoring a machine-wide default.
        if(flow==DataFlow.Render && result.Count>0){
            using var routes=new WindowsPlaybackRoutes();
            foreach(var role in new[]{Role.Console,Role.Multimedia}){
                if(!result.TryGetValue(role,out var id))continue;
                try {
                    var value=routes.Read((uint)Environment.ProcessId,(int)role);
                    if(IsOverride(id,value))result.Remove(role);
                } catch(COMException){ /* older Windows without application policy */ }
            }
        }
        return result;
    }
    internal static bool IsOverride(string id,string value)=>
        string.Equals(value,WindowsPlaybackRoutes.Prefix+id+WindowsPlaybackRoutes.Suffix,StringComparison.OrdinalIgnoreCase);
    public static void SetDefault(string id,Role role)
    {
        var policy=Create();
        try {policy.SetDefault(id,role);}
        finally {Marshal.FinalReleaseComObject(policy);}
    }
    public static void RestoreBatch(MMDeviceEnumerator e,DataFlow flow,Dictionary<Role,string> before,PortStatus[] ports,string? allowed=null)
    {
        foreach(var (role,id) in Defaults(e,flow))
        {
            if(id==allowed && role!=Role.Communications)continue;
            if(!ports.Any(p=>p.Id==id))
            {
                using var actual=e.GetDevice(id);
                if(!actual.DeviceFriendlyName.StartsWith("FD Mixer ",StringComparison.OrdinalIgnoreCase))before[role]=id;
                continue;
            }
            if(before.TryGetValue(role,out var old)&&old!=id&&!ports.Any(p=>p.Id==old))RestoreRole(e,old,role);
        }
    }
    public static void Restore(MMDeviceEnumerator e,DataFlow flow,Dictionary<Role,string> before,string created)
    {
        foreach(var (role,id) in Defaults(e,flow))
            if(id==created&&before.TryGetValue(role,out var old)&&old!=id)RestoreRole(e,old,role);
    }
    static void RestoreRole(MMDeviceEnumerator e,string old,Role role)
    {
        using var prior=e.GetDevice(old);
        if(prior.State==DeviceState.Active&&!prior.DeviceFriendlyName.StartsWith("FD Mixer ",StringComparison.OrdinalIgnoreCase))
        {
            SetDefault(old,role);
        }
    }
}
