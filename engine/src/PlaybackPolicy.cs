using System.Diagnostics;
using System.Text;
using Microsoft.Win32;
using System.Runtime.InteropServices;
using System.Text.Json;

namespace FDMixer;

// Windows 11 application preferences, render flow only. Never changes session gains.
internal sealed class PlaybackPolicy : IDisposable
{
    internal const string Prefix=WindowsPlaybackRoutes.Prefix, Suffix=WindowsPlaybackRoutes.Suffix;
    readonly IPlaybackRoutes routes;
    internal PlaybackPolicy(IPlaybackRoutes? api=null)=>routes=api??new WindowsPlaybackRoutes();
    public void Dispose()=>routes.Dispose();
    public string Read(uint pid,int role)=>routes.Read(pid,role);
    internal void Write(uint pid,int role,string id)=>routes.Write(pid,role,id);
    [DllImport("kernel32.dll")]
    static extern Microsoft.Win32.SafeHandles.SafeProcessHandle OpenProcess(uint access,bool inherit,uint pid);
    [DllImport("kernel32.dll",CharSet=CharSet.Unicode,ExactSpelling=true)]
    static extern int GetApplicationUserModelId(Microsoft.Win32.SafeHandles.SafeProcessHandle process,ref uint size,StringBuilder id);
    [DllImport("kernel32.dll",CharSet=CharSet.Unicode,ExactSpelling=true,SetLastError=true)]
    static extern bool QueryFullProcessImageNameW(Microsoft.Win32.SafeHandles.SafeProcessHandle process,uint flags,StringBuilder name,ref uint size);
    internal static string? ProcessImage(uint pid)
    {
        using var handle=OpenProcess(0x1000,false,pid); // PROCESS_QUERY_LIMITED_INFORMATION
        if(handle.IsInvalid)return null;
        var text=new StringBuilder(512);
        uint size=(uint)text.Capacity;
        if(QueryFullProcessImageNameW(handle,0,text,ref size))return text.ToString();
        if(Marshal.GetLastPInvokeError()!=122)return null;
        size=32768;
        text.EnsureCapacity((int)size);
        return QueryFullProcessImageNameW(handle,0,text,ref size)?text.ToString():null;
    }
    // Desktop Core Audio session IDs may contain a DOS or NT executable path.
    // Only accept an exact basename and a reversible local drive mapping.
    internal static string? SessionImage(string? id,string exe)
    {
        if(string.IsNullOrEmpty(id)||string.IsNullOrEmpty(exe))return null;
        int start=id.IndexOf('|')+1;
        int end=id.LastIndexOf(@"\"+exe,StringComparison.OrdinalIgnoreCase);
        if(start==0||end<start)return null;
        end+=exe.Length+1;
        if(end<id.Length&&id[end]!='%'&&id[end]!='|')return null;
        string path=id[start..end];
        if(path.StartsWith(@"\Device\",StringComparison.OrdinalIgnoreCase))
        {
            var nt=new StringBuilder(1024);
            foreach(var drive in Environment.GetLogicalDrives())
            {
                nt.Clear();
                if(QueryDosDevice(drive[..2],nt,nt.Capacity)>0&&path.StartsWith(nt+@"\",StringComparison.OrdinalIgnoreCase))
                    return drive[..2]+path[nt.Length..];
            }
            return null;
        }
        return path.Length>=4&&char.IsAsciiLetter(path[0])&&path[1]==':'&&path[2]=='\\'&&
            Same(Path.GetFileName(path),exe)?path:null;
    }
    internal static string? Identity(uint pid)
    {
        using var handle=OpenProcess(0x1000,false,pid);
        if(handle.IsInvalid)return null;
        var id=new StringBuilder(512);
        uint size=(uint)id.Capacity;
        return GetApplicationUserModelId(handle,ref size,id)==0&&id.Length>0?id.ToString():null;
    }
    readonly string? hostIdentity=Identity((uint)Environment.ProcessId);
    record Change(string Path,int Role,string Before,string Applied,string? Previous=null,StoredOutput? Original=null,string? AppId=null);
    internal record StoredOutput(string? Device,string? Container);
    [DllImport("kernel32.dll",CharSet=CharSet.Unicode)]
    static extern uint QueryDosDevice(string name,StringBuilder target,int capacity);
    // The audio service will no longer accept a PID once the last instance has exited.
    // Match the exact NT executable path, never a hash or process name alone.
    static RegistryKey? Preference(string path,bool writable,string? appId)
    {
        if(path.Length<4||path[1]!=':'||!Path.IsPathFullyQualified(path))return null;
        var drive=new StringBuilder(1024);
        if(QueryDosDevice(path[..2],drive,drive.Capacity)==0)return null;
        string nt=drive+path[2..];
        using var root=Registry.CurrentUser.OpenSubKey(@"Software\Microsoft\Multimedia\Audio\DefaultEndpoint");
        if(root==null)return null;
        foreach(var name in root.GetSubKeyNames())
        {
            using var candidate=root.OpenSubKey(name);
            if(!Same(candidate?.GetValue("") as string,appId??nt))continue;
            return root.OpenSubKey(name,writable);
        }
        return null;
    }
    internal static StoredOutput? Stored(string path,int role,string? appId=null)
    {
        using var key=Preference(path,false,appId);
        var slot=$"{role:D3}_000";
        if(key==null)return new(null,null);
        var device=key.GetValue(slot);
        var container=key.GetValue(slot+"_p");
        return (device is null or string)&&(container is null or string)?new(device as string,container as string):null;
    }
    static void RestoreClosed(Change c)
    {
        if(c.Original is not {} original||c.Role is <0 or >1||
            !Same(original.Device??"",c.Before)||!c.Applied.StartsWith(Prefix+"{0.0.0."))return;
        using var key=Preference(c.Path,true,c.AppId);
        if(key==null)return;
        var slot=$"{c.Role:D3}_000";
        if(!Same(key.GetValue(slot) as string,c.Applied))return;
        // Only undo our two render values. Never erase an app key or a capture preference.
        void Put(string name,string? value)
        {
            if(value==null)key.DeleteValue(name,false);
            else key.SetValue(name,value,RegistryValueKind.String);
        }
        Put(slot+"_p",original.Container);
        Put(slot,original.Device);
        // Keep the journal until the live Windows policy cache can also be checked.
    }
    internal static string? RouteImage(Session app,IEnumerable<Session> sessions,string? image)
    {
        var path=image??sessions.FirstOrDefault(s=>s.Pid==app.Pid&&s.SessionPath!=null)?.SessionPath;
        return path!=null&&Same(Path.GetFileName(path),app.Name)?path:null;
    }
    readonly string journal=Path.Combine(StateStore.Folder,"playback-restore.json");
    List<Change>? changes;
    readonly Dictionary<(string,int),string> external=[];
    readonly Dictionary<uint,(string Endpoint,long Time,long Last)> attempts=[];
    readonly Dictionary<string,string> hints=new(StringComparer.OrdinalIgnoreCase);
    internal static Session PausedSession(string path,string? appId,string hint)=>
        new(0,Path.GetFileName(path),"",Hint:hint,SessionPath:path,ApplicationId:appId);

    // Only resample suspected bypasses. Reconcile Windows preferences once confirmed.
    internal bool CheckPending(Session[] apps,long now)
    {
        bool confirmed=false;
        foreach(var (pid,a) in attempts.ToArray()){
            var streams=apps.Where(x=>x.Pid==pid).ToArray();
            confirmed|=RouteMismatch(pid,streams,a.Endpoint,now);
        }
        return confirmed;
    }
    internal bool HasPendingCheck=>attempts.Count!=0;
    readonly Dictionary<(string,int),(uint Pid,long Until)> settling=[];
    public bool Pending=>changes?.Count>0;
    void Save()
    {
        Directory.CreateDirectory(StateStore.Folder);
        File.WriteAllText(journal+".tmp",JsonSerializer.Serialize(changes));
        File.Move(journal+".tmp",journal,true);
    }
    static bool Same(string? a,string? b)=>string.Equals(a,b,StringComparison.OrdinalIgnoreCase);
    readonly Dictionary<string,uint> lastOwner=new(StringComparer.OrdinalIgnoreCase);
    internal static string Key(string path,string? appId)=>string.IsNullOrEmpty(appId)?path+"\0":"\0"+appId;
    static string Key(Change c)=>Key(c.Path,c.AppId);
    // Process IDs aren't durable. Only consider instances of the same image and
    // package. Chromium utilities often reject policy calls with E_INVALIDARG.
    uint[] LiveInstances(Change entry,bool recovering=false)
    {
        var key=Key(entry);
        var ids=new List<uint>();
        lastOwner.TryGetValue(key,out uint preferred);
        foreach(var p in Process.GetProcessesByName(Path.GetFileNameWithoutExtension(entry.Path)))
        using(p)
        {
            uint pid=(uint)p.Id;
            if(pid==Environment.ProcessId||!Same(ProcessImage(pid),entry.Path)||!Same(Identity(pid),entry.AppId))continue;
            if(pid==preferred)ids.Insert(0,pid);else ids.Add(pid);
        }
        // Packaged helpers share the same endpoint preference. Restore through
        // a surviving instance only when its exact AUMID and session match.
        if(recovering && !string.IsNullOrEmpty(entry.AppId)){
            if(Same(hostIdentity,entry.AppId))ids.Insert(0,(uint)Environment.ProcessId);
            using var self=Process.GetCurrentProcess();
            int session=self.SessionId;
            foreach(var other in Process.GetProcesses())
            using(other){
                uint pid=(uint)other.Id;
                if(ids.Contains(pid)||!Same(Identity(pid),entry.AppId))continue;
                try {if(other.SessionId==session)ids.Add(pid);}
                catch(InvalidOperationException){}
                catch(System.ComponentModel.Win32Exception){}
            }
        }
        return ids.ToArray();
    }

    internal readonly record struct Preferences(uint Pid,string Console,string Multimedia)
    {
        public string this[int role]=>role==0?Console:Multimedia;
    }
    // Read both *before* the first write. A role change can make a client
    // migrate its stream or spawn a replacement audio process immediately.
    internal Preferences ReadPair(IReadOnlyList<uint> candidates)
    {
        for(int i=0;i<candidates.Count;i++)
        {
            var pid=candidates[i];
            try {return new(pid,Read(pid,0),Read(pid,1));}
            catch(Exception e) when(i+1<candidates.Count && e.HResult==unchecked((int)0x80070057)) { }
        }
        throw new InvalidOperationException("找不到可用音频进程");
    }

    void Commit(uint pid,int role,string target)
    {
        Write(pid,role,target);
        if(!Same(Read(pid,role),target))throw new IOException("Windows 未确认输出设备");
    }

    // Keep the on-disk recovery format compatible with 0.1.4.
    // A disabled endpoint may temporarily read as an empty preference.
    // Keep packaged-app records until the endpoint is observable again.
    readonly HashSet<string> deferred=new(StringComparer.OrdinalIgnoreCase);
    public void Restore(List<string> errors)
    {
        changes??=File.Exists(journal)?JsonSerializer.Deserialize<List<Change>>(File.ReadAllText(journal))??[]:[];
        if(!Pending)return;
        int count=changes.Count;
        foreach(var group in changes.GroupBy(Key,StringComparer.OrdinalIgnoreCase).ToArray())
        {
            try
            {
                var ids=LiveInstances(group.First(),recovering:true);
                if(ids.Length==0)
                {
                    foreach(var c in group)RestoreClosed(c);
                    continue;
                }
                var app=group.First();
                if(app.AppId!=null && routes is WindowsPlaybackRoutes){
                    var prefs=ReadPair(ids);
                    using var devices=new NAudio.CoreAudioApi.MMDeviceEnumerator();
                    bool unavailable=false;
                    foreach(var item in group){
                        if(item.Role is <0 or >1||prefs[item.Role]!=""||!item.Applied.StartsWith(Prefix)||!item.Applied.EndsWith(Suffix))continue;
                        try {
                            using var d=devices.GetDevice(item.Applied[Prefix.Length..^Suffix.Length]);
                            unavailable|=d.State!=NAudio.CoreAudioApi.DeviceState.Active;
                        }catch(Exception ex) when(ex is COMException or ArgumentException){ unavailable=true; }
                    }
                    if(unavailable){deferred.Add(group.Key);continue;}
                }
                deferred.Remove(group.Key);
                if(Switch(app.Path,app.AppId,ids,null) is {} error)errors.Add(error);
            }
            catch(Exception ex){errors.Add(Failure(Path.GetFileName(group.First().Path),"恢复输出",ex));}
        }
        if(changes.Count!=count)Save();
    }

    string? Stage(string path,string? appId,Preferences prefs,int role,string? next)
    {
        string key=Key(path,appId);
        uint pid=prefs.Pid;
        var entry=changes!.FirstOrDefault(c=>c.Role==role&&Same(Key(c),key));
        if(entry==null&&next==null)return null;
        var current=prefs[role];
        if(entry!=null&&!Same(current,entry.Applied)&&!Same(current,entry.Previous))
        {
            // During enumeration Windows can clear one role just after
            // acknowledging both. Only repair that short-lived split once.
            if(settling.Remove((key,role),out var recent)&&recent.Pid==pid&&
                Environment.TickCount64<=recent.Until&&current==""&&entry.Before==""&&
                Same(next,entry.Applied)&&Same(prefs[1-role],entry.Applied))
            {
                return entry.Applied;
            }
            changes!.Remove(entry);
            external[(key,role)]=next??"";
            return null;
        }
        if(next==null)
        {
            return Same(current,entry!.Before)?null:entry.Before;
        }
        if(external.TryGetValue((key,role),out var excluded))
        {
            if(Same(next,excluded))return null;
            external.Remove((key,role));
        }
        if(Same(current,next))return null;
        var original=entry==null?Stored(path,role,appId):entry.Original;
        // Journal before changing Windows. Keep a previously pinned output
        // even if the getter could not resolve its disconnected endpoint.
        string before=entry?.Before??(current==""&&original?.Device is {Length:>0} stored?stored:current);
        var updated=new Change(path,role,before,next,current,original,appId);
        if(entry!=null)changes!.Remove(entry);
        changes!.Add(updated);
        return next;
    }
    internal bool RouteMismatch(uint pid,IEnumerable<Session> sessions,string? endpoint,long now)
    {
        if(string.IsNullOrEmpty(endpoint)||sessions.Any(s=>(s.Audible&&Same(s.Device,endpoint))||AppRouting.IsMonitoringApp(s.Name))||!sessions.Any(s=>s.Audible))
        {
            attempts.Remove(pid);
            return false;
        }
        var start=attempts.TryGetValue(pid,out var a)&&a.Endpoint==endpoint&&now-a.Last<1000 ? a.Time : now;
        attempts[pid]=(endpoint,start,now);
        return now-start>=2400;
    }
    readonly HashSet<string> mismatches=new(StringComparer.OrdinalIgnoreCase);
    public bool Mismatch(string name)=>mismatches.Contains(name)||
        (!Path.IsPathFullyQualified(name)&&mismatches.Any(k=>Same(Path.GetFileName(k),name)));

    static string Failure(string app,string operation,Exception error)
    {
        var detail=error.HResult switch
        {
            unchecked((int)0x80070005)=>"Windows 拒绝访问",
            unchecked((int)0x80070057)=>"音频进程已变化或不接受分流",
            unchecked((int)0x80070002)=>"目标或记录不可用",
            _=>error.Message
        };
        return $"{app} · {operation}失败，{detail} (0x{error.HResult:X8})";
    }

    internal string? Switch(string path,string? appId,uint[] ids,string? endpoint)
    {
        string key=Key(path,appId);
        if(endpoint==null&&!changes!.Any(c=>Same(key,Key(c))))return null;
        string? next=endpoint==null?null:Prefix+endpoint+Suffix;
        string stage="读取播放偏好";
        try
        {
            var pair=ReadPair(ids);
            lastOwner[key]=pair.Pid;
            if(next!=null&&Same(pair.Console,next)&&Same(pair.Multimedia,next)&&
                !changes!.Any(c=>Same(Key(c),key)&&(!Same(c.Applied,next)||c.Previous!=null)))return null;
            var before=changes!.Where(c=>Same(Key(c),key)).ToArray();
            var writes=new string?[2];
            int attempted=-1;
            try
            {
                stage="保存播放偏好";
                for(int role=0;role<2;role++)writes[role]=Stage(path,appId,pair,role,next);
                if(!before.SequenceEqual(changes!.Where(c=>Same(Key(c),key))))Save();
                for(int role=0;role<2;role++)
                {
                    if(writes[role] is not {} value)continue;
                    stage=next==null?"恢复输出":role==0?"切换普通输出":"切换多媒体输出";
                    attempted=role;
                    Commit(pair.Pid,role,value);
                }
                bool dirty=false;
                for(int role=0;role<2;role++)
                {
                    int i=changes!.FindIndex(c=>c.Role==role&&Same(Key(c),key));
                    if(i<0)continue;
                    if(next==null){changes.RemoveAt(i);dirty=true;continue;}
                    if(writes[role]==null&&changes[i].Previous==null)continue;
                    settling[(key,role)]=(pair.Pid,Environment.TickCount64+1400);
                    changes[i]=changes[i] with {Previous=null};
                    dirty=true;
                }
                if(dirty)Save();
            }
            catch(Exception failure)
            {
                // Roll back only writes we still own. Retain the staged journal on uncertainty.
                try
                {
                    for(int r=attempted;r>=0;r--)
                        if(writes[r] is {} value&&Same(Read(pair.Pid,r),value))
                            Commit(pair.Pid,r,pair[r]);
                }
                catch(Exception rollback)
                {
                    throw new IOException(failure.Message+"，回退待重试 · "+rollback.Message);
                }
                changes!.RemoveAll(c=>Same(Key(c),key));
                changes.AddRange(before);
                if(attempted>=0)Save();
                throw;
            }
            return null;
        }
        catch(Exception ex) when(ex is not OutOfMemoryException)
        {
            return Failure(Path.GetFileName(path),stage,ex);
        }
    }

    sealed record Client(string Path,string? AppId,uint Pid,Session[] Streams);
    internal static uint[] Candidates(IEnumerable<Session> streams)=>streams
        .OrderByDescending(s=>s.Audible).Select(s=>s.Pid).Distinct().ToArray();

    public void Reconcile(Snapshot scan,MixerState state,List<string> errors,bool exit=false)
    {
        mismatches.Clear();
        if(exit||changes==null)Restore(errors);
        else if(deferred.Count>0){
            foreach(var group in changes.Where(c=>deferred.Contains(Key(c))).GroupBy(Key,StringComparer.OrdinalIgnoreCase).ToArray()){
                if(!group.All(c=>scan.Devices.Any(d=>Same(Prefix+d.Id+Suffix,c.Applied))))continue;
                var c=group.First();
                var ids=LiveInstances(c,recovering:true);
                if(ids.Length>0&&Switch(c.Path,c.AppId,ids,null) is {} issue)errors.Add(issue);
                else deferred.Remove(group.Key);
            }
        }
        if(exit)return;
        long now=Environment.TickCount64;
        foreach(var key in settling.Where(x=>x.Value.Until<now).Select(x=>x.Key).ToArray())settling.Remove(key);
        var direct=state.DirectOutput(state.Fallback,scan.Devices);
        var smart=Snapshot.SmartOutput(scan.Devices,state.Priority)?.Id;
        string? Physical(string target)=>target=="smart"?smart:target==state.Fallback?direct:null;
        string? Destination(Session app)
        {
            var target=state.Route(app.Name,hint:app.Hint,key:app.RuleKey).Target;
            var row=state.Speakers.FirstOrDefault(x=>x.Active&&!x.Mic&&x.Id==target);
            return Physical(target)??(row!=null&&row.Endpoint!=""&&
                scan.Devices.Any(d=>Same(d.Id,row.Endpoint)&&d.Virtual&&!d.Input)?row.Endpoint:null);
        }
        var active=new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        var notices=new Dictionary<string,string>(StringComparer.OrdinalIgnoreCase);
        var clients=new List<Client>();
        foreach(var pid in attempts.Keys.Where(p=>!scan.Apps.Any(a=>a.Pid==p)).ToArray())attempts.Remove(pid);
        foreach(var sessions in scan.Apps.GroupBy(x=>x.Pid))
        {
            var app=sessions.First();
            if(app.Pid==Environment.ProcessId||app.Pid==0)continue;
            var path=RouteImage(app,sessions,ProcessImage(app.Pid));
            if(path==null)
            {
                if(RouteMismatch(app.Pid,sessions,Destination(app),now))
                {
                    mismatches.Add(app.RuleKey);
                    notices[app.RuleKey]=app.Name+" · 无法核实程序路径，请在应用内选择目标设备";
                }
                continue;
            }
            var appId=Identity(app.Pid);
            if(hostIdentity!=null&&Same(hostIdentity,appId))continue;
            clients.Add(new(path,appId,app.Pid,sessions.ToArray()));
        }

        // Multiple renderers may use one application preference. Do not let
        // a stale session claim the whole path before the active one is tried.
        foreach(var group in clients.GroupBy(c=>Key(c.Path,c.AppId),StringComparer.OrdinalIgnoreCase))
        {
            active.Add(group.Key);
            deferred.Remove(group.Key);
            var streams=group.SelectMany(c=>c.Streams).ToArray();
            var ids=Candidates(streams);
            var app=streams.First(x=>x.Pid==ids[0]);
            var client=group.First(c=>c.Pid==app.Pid);
            if(app.SessionPath!=null&&!Same(app.SessionPath,client.Path))continue;
            app=app with {SessionPath=client.Path,ApplicationId=client.AppId};
            if(app.Hint.Length>0)hints[group.Key]=app.Hint;
            var endpoint=Destination(app);
            var failure=Switch(client.Path,client.AppId,ids,endpoint);
            if(failure!=null)
            {
                attempts.Remove(app.Pid);
                if(streams.Any(s=>s.Audible))mismatches.Add(app.RuleKey);
                notices[app.RuleKey]=failure;
            }
            else if(RouteMismatch(app.Pid,streams,endpoint,now))
            {
                mismatches.Add(app.RuleKey);
                var device=scan.Devices.FirstOrDefault(d=>Same(d.Id,endpoint))?.Name;
                notices[app.RuleKey]=$"{app.Name} 仍在其他设备播放，请在应用内选择“{device}”或默认设备";
            }
        }

        // The last audio session may close while its application stays alive.
        foreach(var group in changes!.GroupBy(Key,StringComparer.OrdinalIgnoreCase).ToArray())
        {
            if(active.Contains(group.Key)||deferred.Contains(group.Key))continue;
            var c=group.First();
            var name=Path.GetFileName(c.Path);
            var pausedOutput=hostIdentity!=null&&Same(hostIdentity,c.AppId)?null:Destination(PausedSession(c.Path,c.AppId,hints.GetValueOrDefault(group.Key,"")));
            if(pausedOutput!=null&&group.All(x=>Same(Prefix+pausedOutput+Suffix,x.Applied)))continue;
            var ids=LiveInstances(c);
            if(ids.Length>0&&Switch(c.Path,c.AppId,ids,pausedOutput) is {} error)notices[name]=error;
        }
        if(hints.Count>0){
            foreach(var c in changes!)active.Add(Key(c));
            foreach(var key in hints.Keys)
                if(!active.Contains(key))hints.Remove(key);
        }
        errors.AddRange(notices.Values);
    }
}
