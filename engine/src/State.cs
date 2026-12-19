using System.Text.Json;
using System.Text.Json.Serialization;


namespace FDMixer;

public record Band(double Freq, double Gain = 0, double Q = 1.15);
public record Preset(string Name, Band[] Bands);
public record Rule(string Pattern, string Target);
public class Level
{
    public int Volume { get; set; } = 100;
    public bool Mute { get; set; }
    [JsonIgnore] public float Gain => Mute ? 0 : Volume / 100f;
}

public sealed class SendLevel : Level
{
    internal SendLevel Copy()=>(SendLevel)MemberwiseClone();
    public int Left { get; set; } = 100;
    public int Right { get; set; } = 100;
    public bool Expanded { get; set; }
    [JsonIgnore] public bool Audible => Gain > 0 && (Left > 0 || Right > 0);
}

public class Speaker : Level
{
    public bool Mirror { get; set; }
    public string Alias { get; set; } = "";
    internal Speaker Copy()=>(Speaker)MemberwiseClone();
    public required string Id { get; set; }
    public bool Enabled { get; set; }
    public string Device { get; set; } = "";
    public string DeviceName { get; set; } = "";
    public string Endpoint { get; set; } = "";
    public bool Fx { get; set; } = true;
    public bool Eq { get; set; }
    public bool Ai { get; set; }
    public string DenoiseMode {get;set;}="performance";
    internal static string Mode(string? mode)=>mode=="quality"?"quality":"performance";
    [JsonIgnore] public bool PhysicalMic=>Mic&&!string.IsNullOrWhiteSpace(Device);
    public bool Echo {get;set;}
    public bool Gate { get; set; }
    public bool Auto { get; set; }
    public int Threshold { get; set; } = -36;
    public int Strength { get; set; } = 75;
    public Band[] Bands { get; set; } = Flat();
    public Preset?[] Stars { get; set; } = new Preset?[8];
    public Dictionary<string, SendLevel> Sends { get; set; } = [];
    [JsonIgnore] public bool Mic => Id.StartsWith("mic");
    [JsonIgnore] public bool Active => Enabled && (!Mic || Device.Length != 0);
    public static Band[] Flat() => new double[] {32,64,125,250,500,1000,2000,4000,8000,16000}.Select(f => new Band(f)).ToArray();
}

public class Mix
{
    public string Alias { get; set; } = "";
    internal Mix Copy()=>(Mix)MemberwiseClone();
    public required string Id { get; set; }
    public bool Enabled { get; set; }
    public string Endpoint { get; set; } = "";
}

public record BufferSetting(int Ms=10, bool Auto=true)
{
    // Negative mode carries the automatic floor, positive mode is a fixed target.
    public int Mode(int floor)=>Auto ? -floor : Ms;
}

public sealed class AudioBuffers
{
    public string Profile {get;set;}="low";
    internal int InputMode=>App.Mode(Profile switch{"stable"=>30,"balanced"=>20,_=>10});
    internal int MonitorMode=>Monitor.Mode(Profile=="stable"?30:20);
    internal int PlaybackMode=>Playback.Mode(Profile=="low"?5:10);
    public BufferSetting App {get; set;}=new();
    public BufferSetting Capture {get; set;}=new();
    public BufferSetting Mic {get; set;}=new();
    public BufferSetting Monitor {get; set;}=new(20);
    public BufferSetting Recording {get; set;}=new(20);
    public BufferSetting Playback {get; set;}=new(5);

    internal void Normalize()
    {
        static BufferSetting Queue(BufferSetting? v,int floor)=>v is { Ms:10 or 20 or 30 or 40 } ? v : new(floor);
        if(Profile is not ("low" or "balanced" or "stable"))Profile="low";
        App=Queue(App,10);
        Mic=Queue(Mic,10);
        Monitor=Queue(Monitor,20);
        Recording=Queue(Recording,20);
        if(Capture is not {Ms:10 or 20 or 30})Capture=new();
        if(Playback is not {Ms:5 or 10 or 15 or 20 or 30})Playback=new(5);
    }
}

public class MixerState
{
    internal MixerState CopyRows()
    {
        var copy=(MixerState)MemberwiseClone();
        copy.Speakers=(Speaker[])Speakers.Clone();
        return copy;
    }
    public AudioBuffers Buffers {get;set;}=new();
    public static readonly string[] Inputs = ["game","chat","media","browser","aux1","aux2","mic1","mic2"];
    public static readonly string[] Outputs = ["personal","stream","aux1","aux2","aux3"];
    public Speaker[] Speakers { get; set; } = Inputs.Select((id,i) => new Speaker { Id = id, Enabled = i < 4 || i == 6, Fx = false }).ToArray();
    public Mix[] Mixes { get; set; } = Outputs.Select((id,i) => new Mix { Id = id, Enabled = i < 2 }).ToArray();
    public string Monitor { get; set; } = "smart";
    public long DefaultRevision {get;set;}
    public string ExplicitDefault {get;set;}="";
    public string WindowsOutput { get; set; } = "monitor";
    public string WindowsInput { get; set; } = "";
    public string Listen { get; set; } = "personal";
    public string[] Priority { get; set; } = [];
    public int Schema { get; set; } = 4;
    public long ProfileRevision {get;set;}
    public bool CloseToTray {get;set;}=true;
    public bool FastStart {get;set;}=true;
    public Dictionary<string,string> RuleEdits {get;set;}=[];
    public Dictionary<string,long> AssignedAt {get;set;}=[];
    public MixerState(){ConnectUnrouted();}
    public void ConnectUnrouted(){
        foreach(var x in Speakers.Take(6))if(x.Sends.Count==0)x.Sends["personal"]=new();
    }
    public string Fallback { get; set; } = "monitor";
    public Rule[] Rules { get; set; } = [];


    public void Normalize()
    {
        if(Schema>4||ProfileRevision is <0 or long.MaxValue)throw new InvalidDataException("不支持的配置版本");
        (Buffers??=new()).Normalize();
        if(RuleEdits==null||AssignedAt==null)throw new InvalidDataException("应用规则无效");
        if (!Speakers.Select(s=>s.Id).SequenceEqual(Inputs) || !Mixes.Select(m=>m.Id).SequenceEqual(Outputs))
            throw new InvalidDataException("设备列表无效");
        static string Clean(string? name)=>name is {Length:<=64} && !name.Any(char.IsControl) ? name.Trim() : "";
        foreach(var m in Mixes)m.Alias=Clean(m.Alias);
        foreach (var s in Speakers)
        {
            s.Alias=Clean(s.Alias);
            s.Mirror &= s.Mic;
            s.Volume = Math.Clamp(s.Volume,0,100);
            s.DenoiseMode=Speaker.Mode(s.DenoiseMode);
            s.Strength = Math.Clamp(s.Strength,0,100);
            s.Threshold = Math.Clamp(s.Threshold,-60,-10);
            if (s.Stars is {Length:5}) s.Stars=[..s.Stars,null,null,null];
            if (s.Stars is not {Length:8} || !Valid(s.Bands) || s.Stars.Any(p=>p!=null && !Valid(p.Bands)))
                throw new InvalidDataException("均衡器参数无效");
            if(s.Sends.Keys.Any(id=>!Outputs.Contains(id)))throw new InvalidDataException("发送目标不存在");
            foreach (var r in s.Sends.Values)
            {
                r.Volume = Math.Clamp(r.Volume,0,100);
                r.Left = Math.Clamp(r.Left,0,100);
                r.Right = Math.Clamp(r.Right,0,100);
            }
            if (s.Device == null || s.Endpoint == null || s.DeviceName == null) throw new InvalidDataException();
        }
        if (Rules.Any(r => string.IsNullOrWhiteSpace(r.Pattern) || r.Pattern.Length > 120) ||
            Priority == null || Monitor == null || Mixes.Any(x=>x.Endpoint==null))
            throw new InvalidDataException("配置无效");
        if (!Mixes.Any(m=>m.Enabled && m.Id==Listen) && Listen!="off")
            Listen=Mixes.FirstOrDefault(m=>m.Enabled)?.Id ?? "off";
        if (Fallback is not ("smart" or "monitor") && !(Fallback?.StartsWith("physical:",StringComparison.Ordinal)??false)) Fallback="smart";
        WindowsOutput??="";
        WindowsInput??="";
        if(WindowsInput.StartsWith("mix:")&&!Mixes.Any(m=>m.Enabled&&"mix:"+m.Id==WindowsInput))
            WindowsInput="";
        if(RuleEdits.Values.Any(x=>x!="unassigned"&&x!="smart"&&!Inputs.Take(6).Contains(x)))
            throw new InvalidDataException("无效的应用通道");
        foreach(var row in Speakers)row.Endpoint="";
        foreach(var col in Mixes)col.Endpoint="";
    }
    internal static bool Valid(Band[] b) => b.Length == 10 && b.All(x => x.Freq is >=20 and <=20000 && x.Gain is >=-12 and <=12 && x.Q is >=0.1 and <=12);
    public string Resolve(string exe)=>this.Route(exe).Target;
    [JsonIgnore] public string EffectiveWindowsOutput => WindowsOutput=="monitor"?Monitor:WindowsOutput;
    public string? DirectOutput(string target, Device[] online) {
        var smart=Snapshot.SmartOutput(online,Priority)?.Id;
        if(target=="monitor")return Output(online)?.Id??smart;
        if(target.StartsWith("physical:",StringComparison.Ordinal))return online.FirstOrDefault(d=>!d.Input&&!d.Virtual&&d.Id==target[9..])?.Id??smart;
        return target=="smart"?smart:null;
    }
    public Device? Output(Device[] devices)
    {
        var choices=devices.Where(d=>!d.Input && !d.Virtual && !Speakers.Any(s=>s.Endpoint==d.Id)
            && !Mixes.Any(m=>m.Endpoint==d.Id)).ToArray();
        if (Monitor!="smart") return choices.FirstOrDefault(d=>d.Id==Monitor);
        return Snapshot.SmartOutput(choices,Priority);
    }
}

public static class StateStore
{
    public static readonly JsonSerializerOptions Json = new(JsonSerializerDefaults.Web);
    public static string Folder {get; internal set;} = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),"FDRFlow");
    public static string FileName => Path.Combine(Folder,"mixer.json");
    // Read the old profile once. Never share the route journal or write to FD Mixer.
    internal static void ImportLegacy(string? legacyRoot=null)
    {
        if(File.Exists(FileName)||File.Exists(FileName+".bak")||File.Exists(FileName+".bad")||File.Exists(FileName+".tmp"))return;
        legacyRoot ??= Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData);
        var source=Path.Combine(legacyRoot,"FDMixer","mixer.json");
        try{Save(File.Exists(source)?Read(source):new MixerState());}
        catch(Exception e) when(Recoverable(e)){Warning="未能迁移或创建配置，已保留原文件。"+e.Message;}
    }
    public static MixerState Load(string? path=null)
    {
        path=Path.GetFullPath(path??FileName);
        lock(writer)
        {
            blocked.Remove(path);
            return LoadCore(path);
        }
    }
    static readonly HashSet<string> blocked=new(StringComparer.OrdinalIgnoreCase);
    static MixerState LoadCore(string path)
    {
        if(!File.Exists(path)&&!File.Exists(path+".bak")&&!File.Exists(path+".bad"))
        {
            if(!File.Exists(path+".tmp"))return new();
            try
            {
                var candidate=Read(path+".tmp");
                File.Move(path+".tmp",path);
                Warning="已从中断的首次保存恢复配置。";
                return candidate;
            }
            catch(Exception e) when(Recoverable(e)){blocked.Add(path);Warning="首次写入未完成，已保留临时配置。"+e.Message;return new();}
        }
        try{return Read(path);}
        catch(Exception e) when(Recoverable(e))
        {
            if(e is not NotSupportedException)
            {
                try{
                    var previous=Read(path+".bak");
                    if(e is UnauthorizedAccessException || (e is IOException && e is not FileNotFoundException))
                    {
                        blocked.Add(path);
                        Warning="配置被占用，已载入备份。请解除占用后重启再修改设置。";
                        return previous;
                    }
                    Warning="主配置不可用，已载入上次有效备份。"+e.Message;
                    return previous;
                }catch(Exception other) when(Recoverable(other)){}
            }
            blocked.Add(path);
            Warning="正在使用临时设置，原配置不会被覆盖。请恢复 mixer.json 或移走损坏的配置后重启。"+e.Message;
            return new();
        }
    }
    public static string Warning {get;private set;}="";
    static bool Recoverable(Exception e)=>e is JsonException or IOException or UnauthorizedAccessException or InvalidDataException or NotSupportedException or FormatException or InvalidOperationException or NullReferenceException or ArgumentException;
    static MixerState Read(string path)
    {
        using var doc=JsonDocument.Parse(File.ReadAllBytes(path));
        var root=doc.RootElement;
        if(root.TryGetProperty("schema",out var version))
        {
            if(version.GetInt32()>4)throw new NotSupportedException("配置来自新版 FDR Flow，请升级程序。");
            if(version.GetInt32()==4&&(!root.TryGetProperty("speakers",out var rows)||!root.TryGetProperty("mixes",out _)||
                rows.EnumerateArray().Any(x=>!x.TryGetProperty("sends",out _)||!x.TryGetProperty("bands",out _))))
                throw new InvalidDataException("配置缺少通道、发送或频段");
        }
        else if(!root.EnumerateObject().Any())throw new InvalidDataException("空配置");
        var state=doc.Deserialize<MixerState>(Json) ?? throw new InvalidDataException();
        // Profiles predating Windows routing and tray support keep their original behaviour.
        if(!doc.RootElement.TryGetProperty("windowsOutput",out _))state.WindowsOutput="";
        if(!doc.RootElement.TryGetProperty("closeToTray",out _))state.CloseToTray=false;
        if(!doc.RootElement.TryGetProperty("schema",out var v) || v.GetInt32()<2)
        {
            if(state.Fallback=="game") state.Fallback="media";
            state.Schema=2;

        }
        if(!doc.RootElement.TryGetProperty("schema",out var schema)||schema.GetInt32()<4)
        {
            state.ConnectUnrouted();
        }
        if(doc.RootElement.TryGetProperty("assign",out var assignments)&&assignments.ValueKind==JsonValueKind.Object)
        {
            long n=1;
            foreach(var pair in assignments.EnumerateObject())
            {
                var key=pair.Name.ToLowerInvariant();
                state.RuleEdits[key]=pair.Value.GetString()??"unassigned";
                state.AssignedAt.TryAdd(key,n++);
            }
        }
        if(root.TryGetProperty("speakers",out var original)&&original.ValueKind==JsonValueKind.Array){
            int i=0;
            foreach(var entry in original.EnumerateArray()){
                if(i>=state.Speakers.Length)break;
                var mic=state.Speakers[i++];
                if(mic.PhysicalMic&&mic.Ai&&!entry.TryGetProperty("denoiseMode",out _))mic.DenoiseMode="quality";
            }
        }
        // 0.5.x populated every unused slot with voice presets, including echo cancellation.
        foreach(var row in state.Speakers.Where(x=>x.Mic&&x.Device==""))
            row.Echo=row.Ai=row.Gate=false;
        state.Schema=4;
        state.Normalize();
        return state;
    }
    public static void Save(MixerState state,string? path=null)
    {
        path ??= FileName;
        lock(writer)
        {
            if(blocked.Contains(Path.GetFullPath(path)))throw new IOException("配置未安全载入，请检查配置文件后重启。");
            Directory.CreateDirectory(Path.GetDirectoryName(Path.GetFullPath(path))!);
            var tmp=path+".tmp";
            bool valid=false,damaged=false;
            if(File.Exists(path))
            {
                try{Read(path);valid=true;}
                catch(Exception e) when(Recoverable(e)&&e is not (IOException or UnauthorizedAccessException or NotSupportedException))
                {
                    Read(path+".bak"); // Fail closed when neither copy can be trusted.
                    File.Copy(path,path+".bad",true);
                    damaged=true;
                }
            }
            else if(File.Exists(path+".bak")||File.Exists(path+".bad"))Read(path+".bak");
            else if(File.Exists(tmp))File.Move(tmp,path+".bad");
            using(var f=new FileStream(tmp,FileMode.Create,FileAccess.Write,FileShare.None))
            {
                JsonSerializer.Serialize(f,state,Json);f.Flush(true);
            }
            Read(tmp);
            if(valid)File.Replace(tmp,path,path+".bak");
            else File.Move(tmp,path,damaged);
            if(path==FileName)Warning="";
        }
    }
    static readonly object writer=new();
    internal static MixerState SetupState()
    {
        var state=new MixerState{WindowsInput="",WindowsOutput="",Listen="off"};
        foreach(var row in state.Speakers)row.Enabled=false;
        foreach(var bus in state.Mixes)bus.Enabled=false;
        return state;
    }
}
