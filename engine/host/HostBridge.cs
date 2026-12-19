using System.Runtime.InteropServices;
using Microsoft.Win32.SafeHandles;
namespace FDMixer;

// A control session owns either one managed view or one native mapping.
// Ports hold their own Rust references while bound.
internal sealed unsafe class NativeMapping:SafeHandleZeroOrMinusOneIsInvalid
{
    [DllImport("flow_rt")] static extern nint flow_open(char* name,uint count);
    [DllImport("flow_rt")] static extern void flow_close(nint handle);
    [DllImport("flow_rt")] static extern void flow_clear(NativeMapping handle,uint index);
    [DllImport("flow_rt")] static extern uint flow_refs(NativeMapping handle);
    internal NativeMapping(string name):base(true){
        fixed(char* p=name)SetHandle(flow_open(p,(uint)name.Length+1));
        if(IsInvalid)throw new InvalidDataException("PCM 映射长度、版本或名称不兼容");
    }
    public uint References=>flow_refs(this);
    internal void Clear(int index)=>flow_clear(this,(uint)index);
    protected override bool ReleaseHandle(){flow_close(handle);return true;}
}
internal sealed class HostBridge:IDisposable
{
    readonly NativeMapping? map;
    readonly AudioBridge? adapter;
    public HostBridge(string name,bool direct){
        if(direct)map=new(name);
        else adapter=new(name);
    }
    public uint References=>map?.References??0;
    public void Clear(int index){
        if(map!=null)map.Clear(index);else adapter!.Rings[index].Clear();
    }
    public void Bind(IUsbPort port,int index,bool enabled){
        enabled&=index is not (6 or 7);
        if(map!=null)port.Attach(enabled?map:null);
        else port.Ring=enabled?adapter!.Rings[index]:null;
    }
    public void Dispose(){adapter?.Dispose();map?.Dispose();}
}
