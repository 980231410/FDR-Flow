using System.Text;
using System.Text.Json;
using FDMixer;
using static FDMixer.StateStore;

// The test executable acts as a disposable child UI. Only an in-memory preview
// engine is used, even when the developer has a live audio session.
internal static class IpcCheck
{
    static void Assert(bool ok,string reason) { if(!ok) throw new Exception(reason); }
    static JsonElement Read()
    {
        var msg=Console.In.ReadLineAsync().WaitAsync(TimeSpan.FromSeconds(6)).GetAwaiter().GetResult();
        return JsonSerializer.Deserialize<JsonElement>(msg??throw new EndOfStreamException());
    }
    static void Send(object msg)
    {
        Console.WriteLine(JsonSerializer.Serialize(msg,Json));
        Console.Out.Flush();
    }
    static MixerState Ready()
    {
        Send(new {cmd="ready"});
        var initial=Read();
        Assert(initial.GetProperty("preview").GetBoolean(),"Preview flag missing");
        var state=initial.GetProperty("state").Deserialize<MixerState>(Json)!;
        var scan=Read().GetProperty("scan");
        Assert(scan.GetProperty("devices").GetArrayLength()==0 && scan.GetProperty("ports").GetArrayLength()==0,"Preview enabled devices");
        var levels=Read().GetProperty("levels");
        Assert(levels.GetProperty("thresholds").GetArrayLength()==8 &&
            levels.GetProperty("details").GetProperty("outputs").GetArrayLength()==6,"Unexpected latency telemetry");
        return state;
    }
    public static void Ui()
    {
        Console.InputEncoding=Console.OutputEncoding=new UTF8Encoding(false);
        var state=Ready();
        foreach(bool enabled in new[]{true,false})
        {
            Send(new {cmd="autoStart",enabled});
            Assert(Read().GetProperty("autoStart").GetBoolean()==enabled,"Startup switch did not round-trip");
        }
        Assert(state.Speakers.Length==8 && state.Mixes.Length==5 && state.CloseToTray && state.FastStart,"Unexpected starting state");
        Assert(state.Buffers is {App:{Auto:true,Ms:10},Monitor:{Auto:true,Ms:20},Playback:{Auto:true,Ms:5}},"Unexpected automatic defaults");
        state.Buffers.App=new(30,false);
        state.Buffers.Playback=new(15,false);
        state.Speakers[0].Volume=25;
        state.Speakers[0].Stars[0]=new("预设🎧",Speaker.Flat());
        state.Speakers[2].Sends["stream"]=new(){Volume=56};
        state.RuleEdits["player.exe"]="media";
        Send(new {cmd="state",state});
        state=Ready();
        Assert(state.Buffers is {App:{Auto:false,Ms:30},Playback:{Auto:false,Ms:15}},"Buffer settings lost in transit");
        Assert(state.Speakers[0].Volume==25 && state.Speakers[0].Stars[0]?.Name=="预设🎧" &&
            state.Speakers[2].Sends["stream"].Volume==56 && state.RuleEdits["player.exe"]=="media","State lost in transit");
        Send(new {cmd="state",state=new{speakers=Array.Empty<object>()}});
        var error=Read();
        Assert(error.GetProperty("warning").GetString()!.Length!=0 &&
            error.GetProperty("state").GetProperty("speakers")[0].GetProperty("volume").GetInt32()==25,"Invalid input modified state");
        var revision=error.GetProperty("revision").GetInt64();
        void Patch(int volume,long seq)=>Send(new {cmd="patch",seq,@base=revision,edits=new object[][]{["game","","volume",volume]}});
        Patch(72,1);
        Assert(Read().GetProperty("revision").GetInt64()==revision+1,"patch version missing");
        Patch(50,1);
        Assert(Read().GetProperty("revision").GetInt64()==revision+1,"duplicate patch applied");
        Patch(44,2);
        var conflict=Read();
        Assert(conflict.GetProperty("state").GetProperty("speakers")[0].GetProperty("volume").GetInt32()==72,
            "stale patch overwrote latest edit");
        state.Speakers[0].Volume=74;
        for(int attempt=0;attempt<2;attempt++)
        {
            Send(new {cmd="state",seq=3,@base=revision+1,scripts=0,state});
            var ack=Read();
            Assert(ack.GetProperty("ack").GetInt64()==3&&ack.GetProperty("revision").GetInt64()==revision+2,
                "full state retry was not idempotent");
            state.Speakers[0].Volume=29;
        }
        Assert(Ready().Speakers[0].Volume==74,"duplicate snapshot changed profile");
        Send(new {cmd="inventory"});
        Assert(Read().GetProperty("inventory").GetArrayLength()==0,"Preview enumerated applications");
        Send(new {cmd="close"});
    }

    public static void Run()
    {
        using var identity=System.Security.Principal.WindowsIdentity.GetCurrent();
        using var process=System.Diagnostics.Process.GetCurrentProcess();
        var sid=identity.User!.Value;
        Assert(Program.Identity=="FDMixer."+sid,"Old and new audio engines need the same mutex");
        Assert(Program.PipeName==$"FDRFlow.{process.SessionId}.{sid}","UI commands must never use the old pipe");
        Assert(DeviceLink.Name==$"FD.Device.v1.{process.SessionId}.{sid}","USB host session identity changed");
        string original=Folder;
        var scratch=Path.Combine(AppContext.BaseDirectory,"sandbox-"+Guid.NewGuid().ToString("N"));
        try
        {
            var path=Path.Combine(scratch,"FDMixer","mixer.json");
            Folder=Path.Combine(scratch,"FDRFlow");
            var state=new MixerState{FastStart=false,Monitor="output"};
            state.Speakers[3].Sends["stream"]=new(){Volume=71};
            state.Speakers[0].Stars=[null,null,null,null,new("旧预设",Speaker.Flat())];
            Save(state,path);
            var before=File.ReadAllBytes(path);
            ImportLegacy(scratch);
            var imported=Load();
            Assert(!imported.FastStart && imported.Monitor=="output" && imported.Speakers[3].Sends["stream"].Volume==71,"Legacy import failed");
            Assert(imported.Speakers[0].Stars is {Length:8} slots && slots[4]?.Name=="旧预设" && slots[7]==null,"Legacy EQ slots");
            imported.Speakers[0].Stars[7]=new("八",Speaker.Flat());
            imported.Monitor="new";
            Save(imported);
            ImportLegacy(scratch);
            Assert(Load().Speakers[0].Stars[7]?.Name=="八","Eighth EQ slot lost");
            Assert(Load().Monitor=="new" && before.SequenceEqual(File.ReadAllBytes(path)),"Repeated import overwrote a profile");
            File.Delete(FileName);
            Application.EnableVisualStyles();
            Application.SetCompatibleTextRenderingDefault(false);
            int code=Desktop.Run(preview:true,executable:Environment.ProcessPath!);
            Assert(code==0,"UI process failed with code "+code);
            Assert(!File.Exists(FileName),"Preview persisted a profile");
        }
        finally
        {
            Folder=original;
            if(Directory.Exists(scratch))Directory.Delete(scratch,true);
        }
    }
}
