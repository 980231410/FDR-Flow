using Microsoft.Win32;
using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Security.Principal;

namespace FDMixer;

// Uninstall only. No user-supplied paths, device IDs or display names are accepted.
internal static class DeviceRemoval
{
    const string EnumRoot=@"SYSTEM\CurrentControlSet\Enum\";
    const string AudioRoot=@"SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\";
    const string DeviceInstance="{b3f8fa53-0004-438e-9003-51a46e139bfc},2";
    const string DeviceLabel="{b3f8fa53-0004-438e-9003-51a46e139bfc},6";
    const int NoSuchDevinst=unchecked((int)0xe000020b);
    [StructLayout(LayoutKind.Sequential)]
    struct DeviceInfo
    {
        public int Size;
        public Guid ClassGuid;
        public uint Instance;
        public IntPtr Reserved;
    }
    [DllImport("setupapi.dll",SetLastError=true)]
    static extern IntPtr SetupDiCreateDeviceInfoList(IntPtr classGuid,IntPtr parent);
    [DllImport("setupapi.dll",SetLastError=true,CharSet=CharSet.Unicode)]
    static extern bool SetupDiOpenDeviceInfoW(IntPtr set,string instance,IntPtr parent,uint flags,ref DeviceInfo data);
    [DllImport("setupapi.dll")]
    static extern bool SetupDiDestroyDeviceInfoList(IntPtr set);
    [DllImport("newdev.dll",SetLastError=true)]
    static extern bool DiUninstallDevice(IntPtr parent,IntPtr set,ref DeviceInfo data,uint flags,out bool reboot);

    static bool Remove(string id,ref bool restart)
    {
        using var entry=Registry.LocalMachine.OpenSubKey(EnumRoot+id);
        if(entry==null)return true;
        entry.Close();
        var set=SetupDiCreateDeviceInfoList(IntPtr.Zero,IntPtr.Zero);
        if(set==new IntPtr(-1))return false;
        try
        {
            var info=new DeviceInfo{Size=Marshal.SizeOf<DeviceInfo>()};
            if(!SetupDiOpenDeviceInfoW(set,id,IntPtr.Zero,0,ref info))
                return Marshal.GetLastWin32Error()==NoSuchDevinst;
            if(!DiUninstallDevice(IntPtr.Zero,set,ref info,0,out bool reboot))return false;
            restart|=reboot;
            return true;
        }
        finally {SetupDiDestroyDeviceInfoList(set);}
    }

    // Match the same VID, hexadecimal PID and decimal USB serial as UsbAudio.
    // A composite interface and its software audio endpoints share this container.
    static bool RemovePort(int n,ref bool restart,out bool absent)
    {
        string usb=FormattableString.Invariant($@"USB\VID_FFFF&PID_FD{n:X2}");
        string root=usb+FormattableString.Invariant($@"\FDMIXER-{n:D2}");
        string model=FormattableString.Invariant($"FD Mixer {n:D2} ");
        string device=usb+"&MI_00";
        using var node=Registry.LocalMachine.OpenSubKey(EnumRoot+root);
        absent=node==null;
        var container=node?.GetValue("ContainerID") as string;
        if(node!=null&&(!Guid.TryParse(container,out var serialGroup)||serialGroup==Guid.Empty))return false;
        node?.Close();
        var instances=new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        using(var interfaces=Registry.LocalMachine.OpenSubKey(EnumRoot+device))
        foreach(var instance in interfaces?.GetSubKeyNames()??[])
        {
            using var key=interfaces!.OpenSubKey(instance);
            string? group=key?.GetValue("ContainerID") as string;
            if(!Guid.TryParse(group,out var guid)||guid==Guid.Empty)continue;
            if(container!=null&&!string.Equals(container,group,StringComparison.OrdinalIgnoreCase))continue;
            if(key?.GetValue("FriendlyName") is not string name||!name.StartsWith(model,StringComparison.Ordinal))continue;
            if(container==null)return false;
            instances.Add(device+@"\"+instance);
        }

        string flow=n<=8?"Render":"Capture";
        string prefix=n<=8?"{0.0.0.00000000}.":"{0.0.1.00000000}.";
        var endpoints=new List<string>();
        using(var audio=Registry.LocalMachine.OpenSubKey(AudioRoot+flow))
        foreach(var key in audio?.GetSubKeyNames()??[])
        {
            if(!Guid.TryParseExact(key,"B",out _))continue;
            using var properties=audio!.OpenSubKey(key+@"\Properties");
            if(properties?.GetValue(DeviceLabel) is not string name||!name.StartsWith(model,StringComparison.Ordinal))continue;
            if(properties.GetValue(DeviceInstance) is not string parent||!parent.StartsWith("{1}.",StringComparison.Ordinal))continue;
            if(!instances.Contains(parent[4..]))continue;
            endpoints.Add(key);
        }
        // Let Windows unregister device nodes and their associated interfaces first.
        bool ok=true;
        foreach(var key in endpoints)ok&=Remove(@"SWD\MMDEVAPI\"+prefix+key,ref restart);
        foreach(var instance in instances)ok&=Remove(instance,ref restart);
        ok&=Remove(root,ref restart);
        if(!ok||restart)return ok;
        // Clean only an orphaned audio registration still pointing at the same
        // verified USB interface. Never take ownership or change registry ACLs.
        foreach(var key in endpoints)
        {
            string path=AudioRoot+flow+@"\"+key;
            using var properties=Registry.LocalMachine.OpenSubKey(path+@"\Properties");
            if(properties==null)continue;
            if(properties.GetValue(DeviceInstance) is not string parent||!parent.StartsWith("{1}.",StringComparison.Ordinal)||
                !instances.Contains(parent[4..]) || properties.GetValue(DeviceLabel) is not string label||
                !label.StartsWith(model,StringComparison.Ordinal)){ok=false;continue;}
            properties.Close();
            Registry.LocalMachine.DeleteSubKeyTree(path,false);
        }
        return ok;
    }

    public static int Run()
    {
        using var identity=WindowsIdentity.GetCurrent();
        if(!new WindowsPrincipal(identity).IsInRole(WindowsBuiltInRole.Administrator))return 5;
        using var gate=new Mutex(true,@"Local\"+Program.Identity,out bool first);
        if(!first)return 3;
        // No removal while another instance or another session still owns the devices.
        foreach(var host in Process.GetProcessesByName("FDDeviceHost"))
        using(host)if(!host.HasExited)return 3;
        var results=Collect(RemovePort);
        foreach(var result in results)
            FlowLog.Cleanup.Write("remove",result.Status,result.Reason,result.Port.ToString("D2"));
        return ExitCode(results);
    }
    internal delegate bool RemoveOne(int port,ref bool restart,out bool absent);
    internal record Outcome(int Port,string Status,string Reason);
    internal static int ExitCode(Outcome[] results)=>results.Any(x=>x.Status=="failed")?8:results.Any(x=>x.Status=="restart")?3010:0;
    internal static Outcome[] Collect(RemoveOne remove)
    {
        var results=new Outcome[13];
        for(int n=1;n<=13;n++)
        {
            bool restart=false;
            try
            {
                bool ok=remove(n,ref restart,out bool absent);
                results[n-1]=new(n,!ok?"failed":restart?"restart":absent?"absent":"removed",ok?"":"设备归属、移除或残留复核失败");
            }
            catch(Exception e) when(e is not OutOfMemoryException){results[n-1]=new(n,"failed",e.Message);}
        }
        return results;
    }
}
