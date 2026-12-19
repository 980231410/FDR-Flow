using System.Diagnostics;
using System.IO.Pipes;
using System.Text.Json;
namespace FDMixer;

internal sealed class EndpointHub:IDisposable
{
    public static string Usbip=>Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles),"USBip","usbip.exe");
    public static string Key(int i)=>i<8?"speaker:"+MixerState.Inputs[i]:"mix:"+MixerState.Outputs[i-8];
    public static string Name(int i,MixerState s)
    {
        var alias=i<8?s.Speakers[i].Alias:s.Mixes[i-8].Alias;
        if(alias.Length!=0)return alias;
        if(i>=8)return Cap(MixerState.Outputs[i-8])+" Mix";
        if(i<6)return Cap(MixerState.Inputs[i]);
        return s.Speakers[i].DeviceName is {Length:>0} n?n:"麦克风 "+(i-5);
    }
    static string Cap(string id)=>char.ToUpperInvariant(id[0])+id[1..];
    public static bool Requested(MixerState s,int i)=>i<8?s.Speakers[i].Active:s.Mixes[i-8].Enabled;
    readonly AudioBridge bridge=new();
    public ISampleBuffer[] Rings=>bridge.Rings;
    public volatile string DefaultError="";
    public volatile PortStatus[] Status=[];
    readonly System.Collections.Concurrent.ConcurrentDictionary<string,byte> retryKeys=new();
    public void Retry(string key)
    {
        if(Status.Any(p=>p.Key==key&&p.Retryable&&!p.Busy)&&retryKeys.TryAdd(key,0))changed.Set();
    }
    readonly CancellationTokenSource cancel=new();
    readonly AutoResetEvent changed=new(false);
    readonly Thread worker;
    readonly TaskCompletionSource stopped=new(TaskCreationOptions.RunContinuationsAsynchronously);
    Task? shutdown;
    volatile MixerState state;
    public int DisabledOnExit {get;private set;}
    public int HostPid {get;private set;}
    bool hostStopping;
    public List<string> ShutdownErrors {get;}=[];
    readonly bool prepareOnly;
    public EndpointHub(MixerState initial,bool prepareOnly=false)
    {
        this.prepareOnly=prepareOnly;
        state=initial;
        worker=new Thread(()=>{
            try { Manage();stopped.TrySetResult(); }
            catch(Exception ex){stopped.TrySetException(ex);}
        }){IsBackground=true,Name="FD · Device link"};
        worker.Start();
    }
    public void Update(MixerState next){state=next;changed.Set();}
    public Task StopAsync()
    {
        lock(changed)return shutdown??=Task.Run(FinishAsync);
    }
    public void Dispose()=>StopAsync().WaitAsync(TimeSpan.FromSeconds(24)).GetAwaiter().GetResult();
    async Task FinishAsync()
    {
        cancel.Cancel();changed.Set();
        try {await stopped.Task;}
        catch(Exception ex){ShutdownErrors.Add("设备宿主 · "+ex.Message);}
        bridge.Dispose();changed.Dispose();cancel.Dispose();
        if(!state.FastStart)
        {
            try
            {
                // A previously running 0.5.0 host ignores KeepAlive. Stop it
                // via the idle command only after releasing our pipe.
                if(!hostStopping&&StopHost()==1)ShutdownErrors.Add("设备宿主未确认停止");
                if(HostPid>0)
                {
                    using var host=Process.GetProcessById(HostPid);
                    if(!host.WaitForExit(14000))ShutdownErrors.Add("设备宿主尚未退出");
                }
            }
            catch(ArgumentException){} // Already exited.
            catch(Exception ex){ShutdownErrors.Add("停止设备宿主 · "+ex.Message);}
        }
    }
    static NamedPipeClientStream Client()=>new(".",DeviceLink.Name,PipeDirection.InOut,PipeOptions.CurrentUserOnly|PipeOptions.Asynchronous);
    [System.Runtime.InteropServices.DllImport("kernel32.dll")]
    static extern bool GetNamedPipeServerProcessId(Microsoft.Win32.SafeHandles.SafePipeHandle pipe,out int id);
    static int HostProcess(NamedPipeClientStream pipe)=>GetNamedPipeServerProcessId(pipe.SafePipeHandle,out var id)?id:-1;
    internal static int StopHost()
    {
        using var client=Client();
        try{client.Connect(900);}catch(TimeoutException){return 2;}
        using var writer=new StreamWriter(client,leaveOpen:true){AutoFlush=true};
        using var reader=new StreamReader(client,leaveOpen:true);
        var pid=HostProcess(client);
        writer.WriteLine(JsonSerializer.Serialize(new DeviceCommand("stop")));
        try{
            if(reader.ReadLineAsync().WaitAsync(TimeSpan.FromSeconds(3)).GetAwaiter().GetResult()!="ok")return 1;
            // "ok" only acknowledges the request. Wait for transport teardown.
            using var host=Process.GetProcessById(pid);
            return host.WaitForExit(14000)?0:1;
        }
        catch(ArgumentException){return 0;}
        catch(TimeoutException){return 1;}
    }
    static NamedPipeClientStream Connect(CancellationToken token)
    {
        var client=Client();
        try
        {
            try { client.ConnectAsync(25,token).GetAwaiter().GetResult(); }
            catch(TimeoutException)
            {
                string file=Path.Combine(AppFiles.Root,"Devices","FDDeviceHost.exe");
                if(!File.Exists(file))throw new FileNotFoundException("缺少 Devices 下的 FDDeviceHost.exe");
                using var process=Process.Start(new ProcessStartInfo(file){
                    CreateNoWindow=true,UseShellExecute=false,WorkingDirectory=Path.GetDirectoryName(file)!,
                    RedirectStandardInput=true,RedirectStandardOutput=true,RedirectStandardError=true
                });
                client.ConnectAsync(8000,token).GetAwaiter().GetResult();
            }
            return client;
        }
        catch {client.Dispose();throw;}
    }
    void Manage()
    {
        while(!cancel.IsCancellationRequested)
        {
            try
            {
                EnsureDriver(cancel.Token);
                using var pipe=Connect(cancel.Token);
                bridge.Reoffer();
                using var read=new StreamReader(pipe,leaveOpen:true);
                using var write=new StreamWriter(pipe,leaveOpen:true){AutoFlush=true};
                long generation=-1;
                void Exchange(DeviceCommand request)
                {
                    using var timeout=new CancellationTokenSource(request.Action=="release"?8000:12000);
                    write.WriteLineAsync(JsonSerializer.Serialize(request).AsMemory(),timeout.Token).GetAwaiter().GetResult();
                    var line=read.ReadLineAsync(timeout.Token).AsTask().GetAwaiter().GetResult();
                    if(line==".")return;
                    var reply=JsonSerializer.Deserialize<HostReply>(line??throw new IOException("设备宿主已断开"))!;
                    if(reply.Generation<generation&&request.Action!="release")return;
                    generation=reply.Generation;
                    if(request.Action=="open")FlowLog.Core.Write("pcm","capability",$"pid={reply.Pid} backend={reply.Pcm??"legacy-unknown"}");
                    HostPid=reply.Pid;
                    DefaultError=reply.Error??"";
                    if(reply.Ports!=null)Status=reply.Ports;
                    if(request.Action=="release")
                    {
                        DisabledOnExit=reply.Disabled;
                        hostStopping=reply.Retained==false;
                        if(!string.IsNullOrWhiteSpace(reply.Error))ShutdownErrors.Add(reply.Error);
                    }
                }
                DeviceRequest[]? previous=null;
                MixerState? prior=null;
                while(!cancel.IsCancellationRequested)
                {
                    DeviceRequest[]? update=null;
                    var s=state;
                    if(s!=prior)
                    {
                        var desired=Enumerable.Range(0,13).Select(i=>new DeviceRequest(Key(i),Name(i,s),Requested(s,i))).ToArray();
                        if(previous==null||!previous.SequenceEqual(desired))update=desired;
                        previous=desired;
                    }
                    bool retry=prior!=null&&s.DefaultRevision!=prior.DefaultRevision;
                    var preferences=retry||prior==null||s.WindowsInput!=prior.WindowsInput||s.EffectiveWindowsOutput!=prior.EffectiveWindowsOutput||
                        !s.Priority.SequenceEqual(prior.Priority)?new DefaultRequest(s.EffectiveWindowsOutput,s.WindowsInput,s.Priority,retry?s.ExplicitDefault:""):null;
                    Exchange(prior==null?new("open",bridge.Name,update,s.FastStart,preferences,prepareOnly):new("poll",null,update,s.FastStart,preferences));
                    foreach(var key in retryKeys.Keys)
                        if(retryKeys.TryRemove(key,out _))Exchange(new("poll",RetryKey:key));
                    prior=s;
                    changed.WaitOne(Status.Any(p=>p.Busy)?50:500);
                }
                // A user can exit immediately after toggling the setting,
                // before the next poll picks it up.
                if(prior!=null)
                {
                    var last=state;
                    Exchange(new("release",KeepAlive:last.FastStart,
                        Defaults:prepareOnly?null:new DefaultRequest(last.Monitor,"",last.Priority)));
                }
            }
            catch(Exception ex)
            {
                if(cancel.IsCancellationRequested)
                {
                    if(ex is not OperationCanceledException||HostPid!=0)ShutdownErrors.Add("设备宿主 · "+ex.Message);
                    return;
                }
                UsbipProbe.Invalidate();
                Status=[new(Key(0),"","Game",ex.Message+"，正在重连")];
                cancel.Token.WaitHandle.WaitOne(1600);
            }
        }
    }
    public static MixerState Effective(MixerState s,PortStatus[] current)
    {
        if(current.Length==0)return s;
        var copy=s.CopyRows();
        copy.RuleEdits=new(s.RuleEdits);
        copy.AssignedAt=new(s.AssignedAt);
        for(int i=0;i<8;i++)copy.Speakers[i]=s.Speakers[i].Copy();
        copy.Mixes=Array.ConvertAll(s.Mixes,m=>m.Copy());
        for(int i=0;i<13;i++)
        {
            var id=current.FirstOrDefault(x=>x.Key==Key(i)&&x.Enabled&&Requested(s,i))?.Id??"";
            if(i<8)copy.Speakers[i].Endpoint=id;else copy.Mixes[i-8].Endpoint=id;
        }
        return copy;
    }
    static void EnsureDriver(CancellationToken token)
    {
        token.ThrowIfCancellationRequested();
        var status=UsbipProbe.Inspect();
        if(status!=UsbipProbe.Status.Ready)throw new IOException("USB/IP 控制器未就绪 · "+status);
    }
}
