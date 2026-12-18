using System.IO.Pipes;

using System.Text.Json;
using static FDMixer.StateStore;

namespace FDMixer;

internal static class Program
{
    internal static readonly string Identity="FDMixer."+System.Security.Principal.WindowsIdentity.GetCurrent().User!.Value;
    public static string Command(MixerState s,string[] args)
    {
        if(args.Length==4 && args[0] is ("--device" or "--endpoint") && args[3] is "on" or "off")
        {
            bool enable=args[3]=="on";
            string id=args[2].ToLowerInvariant();
            if(args[1]=="speaker")
            {
                var row=s.Speakers.Single(x=>x.Id==id);
                if(row.Mic&&enable&&row.Device=="")throw new ArgumentException("请先在混音页选择物理麦克风");
                row.Enabled=enable;
            }
            else if(args[1]=="mix") s.Mixes.Single(x=>x.Id==id).Enabled=enable;
            else throw new ArgumentException("speaker / mix");
        }
        else throw new ArgumentException("无效的设备命令");
        s.Normalize();
        return "ok";
    }
    // The legacy mutex protects the *same* USB/IP endpoints. Commands, however,
    // must only ever be sent to an FDR Flow process owned by the current user.
    internal static readonly string PipeName=ControlPipe();
    static string ControlPipe()
    {
        // Unlike the Local\ mutex, named pipes span desktop sessions. A second
        // logon must not redirect commands to a different session's window.
        using var process=System.Diagnostics.Process.GetCurrentProcess();
        using var user=System.Security.Principal.WindowsIdentity.GetCurrent();
        return $"FDRFlow.{process.SessionId}.{user.User!.Value}";
    }
    static int Forward(string[] args)
    {
        using var pipe=new NamedPipeClientStream(".",PipeName,PipeDirection.InOut,PipeOptions.CurrentUserOnly);
        try { pipe.Connect(2500); }
        catch(TimeoutException) { throw new InvalidOperationException("音频设备正在被占用。请先退出 FD Mixer，或稍候再试。"); }
        using var writer=new StreamWriter(pipe,leaveOpen:true){AutoFlush=true};
        using var reader=new StreamReader(pipe,leaveOpen:true);
        writer.WriteLine(JsonSerializer.Serialize(args));
        var result=reader.ReadLineAsync().WaitAsync(TimeSpan.FromSeconds(5)).GetAwaiter().GetResult();
        if(result!="ok")throw new InvalidOperationException(result);
        return 0;
    }
    [STAThread] static int Main(string[] args)
    {
        bool preview=args.SequenceEqual(["--preview-host"]);
        try
        {
            if(preview)
            {
                ApplicationConfiguration.Initialize();
                return Desktop.Run(preview:true);
            }
            if(args.SequenceEqual(["--uninstall-fd-devices"])) return DeviceRemoval.Run();
            try{Directory.CreateDirectory(Folder);}catch(Exception e) when(e is IOException or UnauthorizedAccessException){}
            if(args.SequenceEqual(["--diagnose"])) { Diagnostics.Run(); return 0; }
            using var gate=new Mutex(true,@"Local\"+Identity,out bool first);
            if(args.SequenceEqual(["--stop-device-host"]))return first?EndpointHub.StopHost():3;
            if(args.SequenceEqual(["--prepare-devices"]))return first?DeviceSetup.Prepare():3;
            if(args.SequenceEqual(["--release-uninstall-host"]))return first?DeviceSetup.StopInstalledHost(sharedDevices:true):3;
            if(args.SequenceEqual(["--release-setup-host"]))return first?DeviceSetup.StopInstalledHost():3;
            bool trayOnly=args.SequenceEqual(["--tray"]);
            if(!first) return trayOnly?0:Forward(args);
            if(args.SequenceEqual(["--exit-for-update"])){FlowLog.Core.Write("update","idle");return 0;}
            ImportLegacy();
            LoginStartup.Migrate();
            if(args.Length!=0 && !trayOnly)
            {
                var s=Load();
                Command(s,args);
                s.ProfileRevision++;
                Save(s);
                if(args[0]!="--endpoint"||args[3]!="on")return 0;
            }
            ApplicationConfiguration.Initialize();

            return Desktop.Run(trayOnly:trayOnly);
        }
        catch(Exception e)
        {
            if(!preview)FlowLog.Core.Write("startup","failed",e.Message,code:e.HResult);
            if(args.Length==0) MessageBox.Show(e.Message,"FDR Flow");
            return 1;
        }
        finally{FlowLog.Finish();}
    }
}
