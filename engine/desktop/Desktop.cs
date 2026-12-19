using System.IO.Pipes;
using System.Runtime.InteropServices;
using System.Text.Json;
using static FDMixer.StateStore;

namespace FDMixer;

internal static class Desktop
{
    public static int Run(bool preview=false,string? executable=null,bool trayOnly=false)
    {
        var path=executable??Path.Combine(AppFiles.Root,"UI","FlowUI.exe");
        if(!File.Exists(path))throw new FileNotFoundException("缺少 FDR Flow 界面组件",path);
        using var window=new MainWindow(preview,path,trayOnly);
        Application.Run(window);
        return window.Result;
    }

    public static async Task ServeAsync(MainWindow app,CancellationToken token)
    {
        while(!token.IsCancellationRequested)
        {
            try
            {
                await using var pipe=new NamedPipeServerStream(Program.PipeName,PipeDirection.InOut,1,PipeTransmissionMode.Byte,PipeOptions.Asynchronous|PipeOptions.CurrentUserOnly);
                await pipe.WaitForConnectionAsync(token);
                using var timeout=CancellationTokenSource.CreateLinkedTokenSource(token);
                timeout.CancelAfter(2500);
                using var read=new StreamReader(pipe,leaveOpen:true);
                using var write=new StreamWriter(pipe,leaveOpen:true){AutoFlush=true};
                var args=JsonSerializer.Deserialize<string[]>(await read.ReadLineAsync(timeout.Token)??"[]")??[];
                try
                {
                    bool update=args.SequenceEqual(["--exit-for-update"]);
                    if(args.Length==0)app.BringUp();
                    else if(!update)app.ApplyCommand(args);
                    await write.WriteLineAsync("ok");
                    if(update) { FlowLog.Core.Write("update","requested");app.BeginInvoke(app.Quit); return; }
                }
                catch(Exception e){await write.WriteLineAsync(e.Message);}
            }
            catch(Exception e) when(e is IOException or OperationCanceledException or JsonException) { }
        }
    }
}

// Only a hidden top-level message window and a native tray menu live in the
// core. Closing the Slint window unloads the UI process, including its renderer.
internal sealed class MainWindow : Form
{
    readonly System.Windows.Forms.Timer timer=new(){Interval=50};
    readonly float[] peaks=new float[16];
    long nextPulse;
    readonly CancellationTokenSource stop=new();
    readonly bool preview;
    readonly string executable;
    readonly NotifyIcon? tray;
    readonly Icon? trayIcon;
    readonly TrayMenu? menu;
    Engine? engine;
    MixerState state;
    UiSession? session;
    Device[]? lastDevices;
    Point? trayPosition;
    AppCard[]? lastCards;
    PortStatus[]? lastPorts;
    string? lastError;
    Meters? lastLevels;
    long revision,lastSequence,scriptRevision;
    readonly ProfileWriter writer;
    readonly Dictionary<(string Kind,string Id),long> scripted=new();
    void ValidateBase(JsonElement message)
    {
        long basis=message.GetProperty("base").GetInt64();
        if(message.TryGetProperty("scripts",out var known))
        {
            if(known.GetInt64()<0||known.GetInt64()>scriptRevision)throw new InvalidDataException("设备命令版本无效");
            basis=checked(basis+scriptRevision-known.GetInt64());
        }
        if(basis!=revision)throw new InvalidDataException("配置已更改，已重新同步");
    }
    void QueueSave(int delay=220)
    {
        if(!preview)writer.Queue(state,revision,delay);
    }
    bool quitting,reopen,checking,openAfterCheck;
    async Task<bool> Driver(bool interactive)
    {
        if(preview||engine!=null)return true;
        if(checking){openAfterCheck|=interactive;return false;}
        checking=true;
        try
        {
            do
            {
                if(tray!=null)tray.Text="FDR Flow · 正在检查 USB/IP";
                var status=await Task.Run(()=>UsbipProbe.Inspect());
                if(quitting)return false;
                if(status==UsbipProbe.Status.Ready)
                {
                    if(tray!=null)tray.Text="FDR Flow";
                    return true;
                }
                if(tray!=null)tray.Text="FDR Flow · 等待驱动，双击处理";
                if(!interactive)return false;

                string reason=status switch {
                    UsbipProbe.Status.Missing=>"未安装 USB/IP，请重新运行 FDR Flow 安装程序。安装完成后重试。",
                    UsbipProbe.Status.Incomplete=>"USB/IP 文件或服务不完整，或服务已禁用。请修复驱动。",
                    UsbipProbe.Status.Waiting=>"USB/IP 控制器正在启动，请稍后重试。",
                    _=>"无法查询 USB/IP 控制器，请检查驱动和权限。"
                };
                if(MessageBox.Show(reason,"FDR Flow",MessageBoxButtons.RetryCancel,MessageBoxIcon.Warning)!=DialogResult.Retry)return false;
            }while(!quitting);
            return false;
        }
        finally
        {
            checking=false;
            if(openAfterCheck&&!quitting){openAfterCheck=false;BeginInvoke(BringUp);}
        }
    }
    public int Result { get; private set; }

    public MainWindow(bool preview,string executable,bool trayOnly=false)
    {
        writer=new(s=>Save(s),(v,error)=>{
            if(quitting||IsDisposed)return;
            try{BeginInvoke(new Action(()=>{
                if(error==null){if(session is {Ready:true,Closing:false})session.Send(new {saved=v});}
                else if(session is {Ready:true,Closing:false})session.Send(new {warning="配置保存失败，将自动重试。"+error});
                else tray?.ShowBalloonTip(3500,"配置保存失败，将自动重试",error,ToolTipIcon.Warning);
            }));}catch(InvalidOperationException){}
        });
        this.preview=preview;
        this.executable=executable;
        Text="FDR Flow · 音频引擎";
        ShowInTaskbar=false;
        Opacity=0;
        FormBorderStyle=FormBorderStyle.None;
        state=preview?new MixerState():StateStore.Load();
        revision=writer.Saved=state.ProfileRevision;
        if(!preview)
        {
            Icon=Icon.ExtractAssociatedIcon(Application.ExecutablePath);
            menu=new TrayMenu(BringUp,Quit);
            using var stream=typeof(MainWindow).Assembly.GetManifestResourceStream("FDRFlow.Tray.ico")
                ?? throw new InvalidOperationException("Missing tray icon");
            trayIcon=new Icon(stream,SystemInformation.SmallIconSize);
            tray=new NotifyIcon { Text="FDR Flow",Icon=trayIcon,ContextMenuStrip=menu,Visible=true };
            tray.DoubleClick+=(_,_)=>BringUp();
        }
        Shown+=async (_,_)=>{
            Hide();
            if(!preview)_=Desktop.ServeAsync(this,stop.Token);
            if(!trayOnly)BringUp();
            else if(!preview && await Driver(false)&&!quitting){engine=new Engine(state){ProjectCards=false};timer.Interval=1000;timer.Start();}
        };
        timer.Tick+=(_,_)=>{
            if(!preview&&tray!=null&&engine!=null&&Environment.TickCount64>=nextPulse)
            {
                var status=engine.Endpoints;
                var text=status.Any(p=>p.Error!="")?"FDR Flow · 设备异常，打开设置查看":
                    status.Length<13||status.Any(p=>p.Busy)?"FDR Flow · 正在连接设备":"FDR Flow";
                if(tray.Text!=text)tray.Text=text;
            }
            if(session is {CanRefresh:true,Peaks:true,Visible:true} ui && engine!=null && engine.ReadPeaks(peaks))
                ui.PostPeaks(peaks);
            if(Environment.TickCount64<nextPulse)return;
            nextPulse=Environment.TickCount64+190;
            Pulse();
        };
        FormClosing+=(_,e)=>{
            if(shutdownComplete)return;
            e.Cancel=true;
            if(!quitting)Shutdown();
        };
    }

    [DllImport("user32.dll",CharSet=CharSet.Unicode)]
    static extern int RegisterWindowMessage(string name);
    static readonly int UpdateRequest=RegisterWindowMessage("FDRFlow.Windows.x64.CloseForUpdate");
    protected override void WndProc(ref Message m)
    {
        if(UpdateRequest!=0 && m.Msg==UpdateRequest)
        {
            m.Result=new IntPtr(1);
            if(!quitting) BeginInvoke(Quit);
            return;
        }
        base.WndProc(ref m);
    }
    public void Quit(){if(!quitting)Close();}
    bool shutdownComplete;
    async void Shutdown()
    {
        if(quitting)return;
        quitting=true;
        timer.Stop();
        timer.Dispose();
        stop.Cancel();
        // Let the Slint close callback submit the final edits while the message loop runs.
        await Task.Yield();
        if(session is { Ready:true,Closing:false } ui)
        {
            if(!ui.RequestClose())ui.Send(new {flushClose=true});
            long until=Environment.TickCount64+1500;
            while(!ui.Closing&&Environment.TickCount64<until)await Task.Delay(15);
            if(!ui.Closing)
            {
                Result=11;
                tray?.ShowBalloonTip(3000,"FDR Flow","界面未确认退出，最后的编辑可能尚未提交。",ToolTipIcon.Warning);
            }
        }
        stop.Dispose();

        session?.Dispose();
        session=null;
        var saving=Task.Run(writer.Finish);
        if(await Task.WhenAny(saving,Task.Delay(2500))!=saving||!await saving)
        {
            Result=11;
            tray?.ShowBalloonTip(3000,"FDR Flow","最后一次配置保存未完成，已保留上次有效版本。",ToolTipIcon.Warning);
        }
        if(engine!=null)
        {
            var finish=engine.StopAsync();
            if(await Task.WhenAny(finish,Task.Delay(24000))!=finish)
            {
                Result=12;
                tray?.ShowBalloonTip(4000,"FDR Flow","音频恢复超时，正在后台完成。请稍后再试更新。",ToolTipIcon.Warning);
            }
            try {await finish;if(engine.RestoreFailed)Result=13;}
            catch(Exception ex){Result=13;System.Diagnostics.Trace.WriteLine(ex);}
        }
        tray?.Dispose();
        trayIcon?.Dispose();
        menu?.Dispose();
        shutdownComplete=true;
        Close();
    }

    public async void BringUp()
    {
        if(quitting)return;
        if(session!=null)
        {
            if(session.Closing)reopen=true;
            else session.Send(new {show=true});
            return;
        }
        try
        {
            if(!await Driver(true)||quitting)return;
            var ui=session=new UiSession(executable,trayPosition);
            int code=await ui.ReadAsync(line=>Receive(ui,line));
            if(quitting)return;
            if(!preview){timer.Interval=1000;timer.Start();}
            session=null;
            if(engine!=null)engine.ProjectCards=false;
            ui.Dispose();
            if(preview || !ui.Ready || (ui.Closing&&!state.CloseToTray))
            {
                Result=!ui.Ready?1:code;
                if(!preview && !ui.Ready)
                    MessageBox.Show("界面未能启动，请检查 UI 文件夹是否完整。","FDR Flow");
                Quit();
                return;
            }
            if(!ui.Closing)
                tray?.ShowBalloonTip(3000,"FDR Flow","界面意外退出，混音仍在运行。双击托盘图标可重新打开。",ToolTipIcon.Warning);
            if(reopen){reopen=false;BringUp();}
        }
        catch(Exception ex)
        {
            if(quitting)return;
            Result=1;
            if(!preview)MessageBox.Show(ex.Message,"FDR Flow");
            Quit();
        }
    }
    void Receive(UiSession ui,string line)
    {
        if(ui!=session)return;
        try
        {
            using var doc=JsonDocument.Parse(line);
            var message=doc.RootElement;
            var cmd=message.GetProperty("cmd").GetString();
            if(quitting&&cmd is not ("state" or "patch" or "close"))return;
            if(!ui.Ready && cmd is not ("ready" or "close" or "quit"))
                throw new InvalidDataException("界面尚未就绪");
            switch(cmd)
            {
                case "ready":
                    if(!preview)engine??=new Engine(state);
                    if(engine!=null)engine.ProjectCards=true;
                    ui.Ready=true;
                    lastSequence=0;
                    ui.Send(new {state,preview,revision,scripts=scriptRevision,saved=Interlocked.Read(ref writer.Saved),warning=preview?"":StateStore.Warning,telemetryVersion=1,patchVersion=1,autoStart=!preview && LoginStartup.Enabled()});
                    lastDevices=null;
                    lastLevels=null;
                    Array.Clear(peaks);
                    Pulse(force:true);
                    if(!preview){timer.Interval=50;timer.Start();}
                    break;
                case "retryPort":
                    engine?.Retry(message.GetProperty("key").GetString()??"");
                    break;
                case "display":
                    bool restore=!ui.Visible;
                    ui.Visible=message.GetProperty("visible").GetBoolean();
                    if(engine!=null)engine.ProjectCards=ui.Visible;
                    ui.Peaks=ui.Visible&&message.GetProperty("peaks").GetBoolean();
                    if(ui.Peaks)Array.Fill(peaks,-1f);
                    if(restore&&ui.Visible){lastLevels=null;lastDevices=null;Pulse(true);}
                    break;
                case "autoStart":
                    var enabled=message.GetProperty("enabled").GetBoolean();
                    if(!preview)LoginStartup.Set(enabled);
                    ui.Send(new {autoStart=enabled});
                    break;
                case "patch":
                    var sequence=message.GetProperty("seq").GetInt64();
                    if(sequence<=lastSequence){ui.Send(new {ack=sequence,revision});break;}
                    ValidateBase(message);
                    if(message.TryGetProperty("scripts",out var applied))
                        foreach(var edit in message.GetProperty("edits").EnumerateArray())
                            if(scripted.GetValueOrDefault(("speaker",edit[0].GetString()!))>applied.GetInt64()||
                               scripted.GetValueOrDefault(("mix",edit[1].GetString()!))>applied.GetInt64())
                                throw new InvalidDataException("编辑期间该通道已切换，已恢复最新状态");
                    state=ParameterPatch.Apply(state,message.GetProperty("edits"));
                    state.ProfileRevision=++revision;
                    engine?.UpdateParameters(state);
                    lastSequence=sequence;
                    QueueSave();
                    ui.Send(new {ack=sequence,revision});
                    break;
                case "state":
                    if(message.TryGetProperty("seq",out var sent)&&sent.GetInt64()<=lastSequence){ui.Send(new {ack=sent.GetInt64(),revision});break;}
                    if(message.TryGetProperty("base",out _))ValidateBase(message);
                    var data=message.GetProperty("state");
                    if(!data.TryGetProperty("speakers",out _)||!data.TryGetProperty("mixes",out _))
                        throw new InvalidDataException("必须提供完整的通道配置");
                    var next=data.Deserialize<MixerState>(Json)??throw new InvalidDataException();
                    if(message.TryGetProperty("scripts",out var seen))
                    {
                        foreach(var (key,rev) in scripted)
                        {
                            if(rev<=seen.GetInt64())continue;
                            if(key.Kind=="speaker")next.Speakers.Single(x=>x.Id==key.Id).Enabled=state.Speakers.Single(x=>x.Id==key.Id).Enabled;
                            else next.Mixes.Single(x=>x.Id==key.Id).Enabled=state.Mixes.Single(x=>x.Id==key.Id).Enabled;
                        }
                    }
                    next.Normalize();
                    state=next;
                    state.ProfileRevision=++revision;
                    engine?.Update(state);
                    QueueSave();
                    if(message.TryGetProperty("seq",out var seq))ui.Send(new {ack=lastSequence=seq.GetInt64(),revision});
                    break;
                case "inventory":LoadApps(ui);break;
                case "browse":
                    if(preview)break;
                    using(var file=new OpenFileDialog{Filter="应用程序|*.exe",CheckFileExists=true})
                        if(file.ShowDialog(this)==DialogResult.OK && ui==session)
                            ui.Send(new {extra=AppInventory.Entry(file.FileName)});
                    break;
                case "close":
                    if(message.TryGetProperty("x",out var x)&&x.TryGetInt32(out var left)&&
                       message.TryGetProperty("y",out var y)&&y.TryGetInt32(out var top))trayPosition=new Point(left,top);
                    ui.Closing=true;
                    if(!quitting&&!preview){timer.Interval=1000;timer.Start();}
        
                    break;
                case "quit":
                    ui.Closing=true;
                    BeginInvoke(Quit);
                    break;
                default:throw new InvalidDataException("不支持的界面命令");
            }
        }
        catch(Exception e) { ui.Send(new {state,revision,scripts=scriptRevision,warning=e.Message}); }
    }
    // Accessed only on the desktop synchronization context. No process
    // handles or preferences are cached with the static inventory.
    Task<AppInfo[]>? scanning;
    AppInfo[]? installed;
    long nextScan,inventoryRequest;
    async void LoadApps(UiSession ui)
    {
        try
        {
            long request=++inventoryRequest;
            void Send(AppInfo[] apps){
                if(request==inventoryRequest&&session==ui&&!ui.Closing)
                    ui.Send(new {inventory=apps.Select(x=>x with {Prediction=state.Route(x.Exe,hint:x.Hint,predict:true).Target}).ToArray()});
            }
            if(preview){Send([]);return;}
            if(installed!=null){
                Send(installed);
                if(Environment.TickCount64<nextScan)return;
            }
            var task=scanning??=Task.Run(AppInventory.Scan);
            try {
                var apps=await task;
                if(request!=inventoryRequest)return;
                installed=apps;
                nextScan=Environment.TickCount64+60000;
                Send(apps);
            } finally {if(scanning==task)scanning=null;}
        }
        catch(Exception ex){if(session==ui)ui.Send(new {warning=ex.Message});}
    }
    public void ApplyCommand(string[] args)
    {
        if(quitting)throw new InvalidOperationException("程序正在退出");
        var next=JsonSerializer.Deserialize<MixerState>(JsonSerializer.Serialize(state,Json),Json)!;
        Program.Command(next,args);
        scripted[(args[1],args[2].ToLowerInvariant())]=++scriptRevision;
        state=next;
        state.ProfileRevision=++revision;
        engine?.Update(next);
        QueueSave(0);
        if(session is {Ready:true,Closing:false})session.Send(new {state,revision,scripts=scriptRevision,script=args});
    }
    void Pulse(bool force=false)
    {

        var ui=session;
        if(ui==null || (!force && (!ui.Visible||!ui.CanRefresh)))return;
        if(preview)
        {
            ui.Send(new {scan=new {devices=Array.Empty<Device>(),apps=Array.Empty<AppCard>(),ports=Array.Empty<PortStatus>()},error=""});
            ui.Send(new {levels=new {thresholds=state.Speakers.Select(s=>s.Threshold),details=new DelayDetails(0,new InputDelay?[8],new OutputDelay?[6])}});
            return;
        }
        if(engine==null)return;
        var devices=engine.Snapshot.Devices;
        var levels=engine.Levels();
        string error=levels.Error??string.Join(" / ",engine.Errors);
        var apps=engine.Cards;
        var ports=engine.Endpoints;
        if(error!=lastError || Changed(devices,lastDevices) || Changed(apps,lastCards) || Changed(ports,lastPorts))
        {
            ui.Send(new {scan=new {devices,apps,ports},error});
            lastPorts=ports;
            lastDevices=devices;
            lastError=error;
            lastCards=apps;
        }
        if(!ui.Visible)return;
        if(lastLevels==null || Changed(levels.Thresholds,lastLevels.Thresholds) ||
             Changed(levels.Details.Inputs,lastLevels.Details.Inputs) ||
             Changed(levels.Details.Outputs,lastLevels.Details.Outputs))
        {
            ui.Send(new {levels=new {levels.Thresholds,levels.Details}});
            lastLevels=levels;
        }
    }
    static bool Changed<T>(T[] values,T[]? previous)=>previous==null ||
        (!ReferenceEquals(values,previous) && !values.AsSpan().SequenceEqual(previous));
}
