using NAudio.CoreAudioApi;

namespace FDMixer;

// The host owns the overrides so it can also relinquish them on a broken pipe.
// Console and Multimedia are ordinary defaults. Communications is independent.
internal sealed class WindowsDefaults(DataFlow flow,string? folder=null)
{
    static readonly Role[] roles=[Role.Console,Role.Multimedia];
    sealed record Entry(string Original,string Target,string Prior);
    readonly string journal=Path.Combine(folder??Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),"FDRFlow"),"defaults-"+flow+".json");
    Dictionary<Role,Entry> owned=[];
    bool loaded;
    void Load()
    {
        if(loaded)return;
        if(File.Exists(journal))
            owned=System.Text.Json.JsonSerializer.Deserialize<Dictionary<Role,Entry>>(File.ReadAllText(journal))
                ??throw new InvalidDataException("默认设备恢复记录无效");
        loaded=true;
    }
    void Record(Role role,Entry? value)
    {
        var copy=new Dictionary<Role,Entry>(owned);
        if(value==null)copy.Remove(role);else copy[role]=value;
        Directory.CreateDirectory(Path.GetDirectoryName(journal)!);
        if(copy.Count==0)File.Delete(journal);
        else
        {
            File.WriteAllText(journal+".tmp",System.Text.Json.JsonSerializer.Serialize(copy));
            File.Move(journal+".tmp",journal,true);
        }
        owned=copy;
    }
    readonly HashSet<Role> manual=[];
    string choice="";
    public string? VirtualTarget {get;private set;}
    public bool Active=>choice!=""||owned.Count!=0;

    public void Select(string next,bool force=false)
    {
        if(choice==next&&!force)return;
        choice=next;
        manual.Clear();
    }

    public void Sync(MMDeviceEnumerator devices,Device[] online,PortStatus[] ports,
        string[] priority,List<string> errors)
    {
        bool input=flow==DataFlow.Capture;
        VirtualTarget=null;
        string? target=null;
        if(choice!="")
        {
            if(!input&&choice=="smart")target=Snapshot.SmartOutput(online,priority)?.Id;
            else if(input&&choice.StartsWith("mix:",StringComparison.Ordinal))
            {
                var mic=ports.FirstOrDefault(p=>p.Key==choice&&p.Enabled&&!p.Busy&&p.Error=="");
                if(mic!=null&&online.Any(d=>d.Id==mic.Id&&d.Input))VirtualTarget=target=mic.Id;
            }
            else target=online.FirstOrDefault(d=>d.Input==input&&!d.Virtual&&d.Id==choice)?.Id;
        }
        Reconcile(online,target,()=>AudioPolicy.Defaults(devices,flow),AudioPolicy.SetDefault,errors);
    }

    // Only an explicit normal release commits the physical monitor. A broken
    // connection still uses Restore, as does preparation during installation.
    internal void FinishOutput(Device[] online,DefaultRequest monitor,Func<Dictionary<Role,string>> read,
        Action<string,Role> write,List<string> errors)
    {
        if(flow!=DataFlow.Render)throw new InvalidOperationException();
        Select("",true);
        var target=monitor.Output=="smart" ? Snapshot.SmartOutput(online,monitor.Priority)?.Id :
            online.FirstOrDefault(d=>!d.Input&&!d.Virtual&&d.Id==monitor.Output)?.Id;
        Reconcile(online,target,read,write,errors,commit:target!=null);
    }

    internal void Reconcile(Device[] online,string? target,Func<Dictionary<Role,string>> read,
        Action<string,Role> write,List<string> errors,bool commit=false)
    {
        Load();
        bool Available(string id)=>online.Any(d=>d.Id==id&&d.Input==(flow==DataFlow.Capture));
        var current=read();
        foreach(var role in roles)
        {
            if(manual.Contains(role))continue;
            try
            {
                owned.TryGetValue(role,out var entry);
                if(!current.TryGetValue(role,out var actual))
                {
                    if(entry!=null||target!=null)errors.Add($"默认设备暂不可读 · {flow} {role}");
                    continue;
                }
                if(!commit&&entry!=null&&actual!=entry.Target&&actual!=entry.Prior)
                {
                    if(Available(entry.Target))
                    {
                        // Respect a later external selection.
                        Record(role,null);
                        manual.Add(role);
                        continue;
                    }
                    // Windows picked a fallback when the target disappeared.
                    if(target==null)
                    {
                        if(actual==entry.Original)Record(role,null);
                        else errors.Add($"设备已断开，保留当前默认选择 · {flow} {role}");
                        continue;
                    }
                }
                var next=target??entry?.Original;
                if(next==null)continue;
                if(!Available(next)){errors.Add($"原默认设备不可用 · {flow} {role}");continue;}
                if(actual!=next)
                {
                    if(target!=null)
                        Record(role,new(entry?.Original??actual,next,actual));
                    write(next,role);
                    if(!read().TryGetValue(role,out var confirmed)||confirmed!=next)
                        throw new IOException("系统尚未确认切换，正在重试");
                }
                if(target==null||commit)
                    Record(role,null);
                else if(entry==null||entry.Target!=next||entry.Prior!=next)
                    Record(role,new(entry?.Original??actual,next,next));
            }
            catch(Exception ex){errors.Add($"默认设备 {flow} {role} · {ex.Message}");}
        }
    }

    public void Restore(MMDeviceEnumerator devices,List<string> errors)
    {
        Select("");
        manual.Clear();
        VirtualTarget=null;
        try
        {
            Load();
            if(flow==DataFlow.Render && owned.Count!=0){
                // Older builds could record a Flow speaker as the physical
                // baseline. It can already be disabled when this host starts.
                foreach(var pair in owned.ToArray()){
                    try {
                        using var device=devices.GetDevice(pair.Value.Original);
                        if(device.DeviceFriendlyName.StartsWith("FD Mixer ",StringComparison.OrdinalIgnoreCase))
                            Record(pair.Key,null);
                    }catch(System.Runtime.InteropServices.COMException){ /* disconnected: retain the recovery entry */ }
                }
            }
            if(owned.Count!=0)Sync(devices,Snapshot.Scan().Devices,[],[],errors);
        }
        catch(Exception ex){errors.Add("恢复 Windows 默认设备 · "+ex.Message);}
        manual.Clear();
    }
}
