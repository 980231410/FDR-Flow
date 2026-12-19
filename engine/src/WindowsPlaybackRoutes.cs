using System.Runtime.InteropServices;

namespace FDMixer;

internal interface IPlaybackRoutes:IDisposable
{
    string Read(uint pid,int role);
    void Write(uint pid,int role,string id);
}

// Only the preference getter may signal an unset role as FILE_NOT_FOUND.
// Do not map a missing process, failed write, COM activation or journal I/O
// error to "use the system default".
internal sealed class WindowsPlaybackRoutes:IPlaybackRoutes
{
    internal const string Prefix=@"\\?\SWD#MMDEVAPI#";
    internal const string Suffix="#{e6327cad-dcec-4949-ae8a-991e976a79d2}";
    internal static bool HasPreference(int hr)
    {
        if(hr is unchecked((int)0x80070002) or unchecked((int)0x80070490))return false;
        Marshal.ThrowExceptionForHR(hr);
        return true;
    }
    const string ClassName="Windows.Media.Internal.AudioPolicyConfig";
    [DllImport("combase.dll",CharSet=CharSet.Unicode)] static extern int WindowsCreateString(string value,int length,out IntPtr text);
    [DllImport("combase.dll")] static extern int WindowsDeleteString(IntPtr text);
    [DllImport("combase.dll")] static extern IntPtr WindowsGetStringRawBuffer(IntPtr text,out int length);
    [DllImport("combase.dll")] static extern int RoGetActivationFactory(IntPtr name,ref Guid iid,out IntPtr obj);
    [DllImport("combase.dll")] static extern int RoInitialize(int flags);
    [DllImport("combase.dll")] static extern void RoUninitialize();
    delegate int GetRoute(IntPtr factory,uint pid,int flow,int role,out IntPtr device);
    delegate int SetRoute(IntPtr factory,uint pid,int flow,int role,IntPtr device);
    IntPtr factory;
    bool initialized;
    T Method<T>(int slot) where T:Delegate =>
        Marshal.GetDelegateForFunctionPointer<T>(Marshal.ReadIntPtr(Marshal.ReadIntPtr(factory),IntPtr.Size*slot));
    void Ensure()
    {
        if(factory!=IntPtr.Zero)return;
        if(!initialized)
        {
            Marshal.ThrowExceptionForHR(RoInitialize(1));
            initialized=true;
        }
        Guid iid=new("ab3d4648-e242-459f-b02f-541c70306324");
        Marshal.ThrowExceptionForHR(WindowsCreateString(ClassName,ClassName.Length,out var name));
        try { Marshal.ThrowExceptionForHR(RoGetActivationFactory(name,ref iid,out factory)); }
        finally { WindowsDeleteString(name); }
    }
    public string Read(uint pid,int role)
    {
        Ensure();
        int hr=Method<GetRoute>(26)(factory,pid,0,role,out var handle);
        try
        {
            if(!HasPreference(hr)||handle==IntPtr.Zero)return "";
            var ptr=WindowsGetStringRawBuffer(handle,out int n);
            return Marshal.PtrToStringUni(ptr,n)??"";
        }
        finally { if(handle!=IntPtr.Zero)WindowsDeleteString(handle); }
    }
    public void Write(uint pid,int role,string id)
    {
        Ensure();
        if(id.StartsWith("{"))id=Prefix+id+Suffix;
        IntPtr text=IntPtr.Zero;
        if(id!="") Marshal.ThrowExceptionForHR(WindowsCreateString(id,id.Length,out text));
        try {Marshal.ThrowExceptionForHR(Method<SetRoute>(25)(factory,pid,0,role,text));}
        finally {WindowsDeleteString(text);}
    }
    public void Dispose()
    {
        if(factory!=IntPtr.Zero) Marshal.Release(factory);
        if(initialized) RoUninitialize();
    }
}
