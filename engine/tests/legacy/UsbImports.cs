using System.Diagnostics;
using System.Text.RegularExpressions;
using System.Text.Json;

namespace FDMixer;

// The controller slot can change on every import. Never derive it from the mixer index.
internal sealed class UsbImports
{
    internal record Lease(int Model,int Tcp,string Bus);
    readonly Dictionary<string,Lease> leases=new();
    readonly string path=Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
        "FDRFlow",$"imports-{Process.GetCurrentProcess().SessionId}.json");
    readonly object gate=new();
    bool loaded;

    internal static Dictionary<int,Lease> Parse(string text)
    {
        Dictionary<int,Lease> result=new();
        foreach(var block in Regex.Split(text,@"(?im)(?=^Port\s+\d+:)"))
        {
            var port=Regex.Match(block,@"(?i)^Port\s+(\d{1,5}):");
            var model=Regex.Match(block,@"(?i)\(ffff:fd(0[1-9a-d])\)");
            var remote=Regex.Match(block,@"(?im)^\s*->\s*usbip://127\.0\.0\.1:(\d{1,5})/(7-[0-9a-f]{20})\s*$");
            if(!port.Success||!model.Success||!remote.Success)continue;
            var slot=int.Parse(port.Groups[1].Value);
            if(slot>0)result.Add(slot,new(Convert.ToInt32(model.Groups[1].Value,16),
                int.Parse(remote.Groups[1].Value),remote.Groups[2].Value.ToUpperInvariant()));
        }
        return result;
    }

    static string Run(string args,int timeout)
    {
        using var proc=Process.Start(new ProcessStartInfo(DeviceLink.Usbip,args){
            CreateNoWindow=true,UseShellExecute=false,RedirectStandardOutput=true,RedirectStandardError=true
        })??throw new IOException("USB/IP 未启动");
        var output=proc.StandardOutput.ReadToEndAsync();
        var error=proc.StandardError.ReadToEndAsync();
        if(!proc.WaitForExit(timeout)){
            try{proc.Kill();}catch(InvalidOperationException){}
            throw new TimeoutException(args);
        }
        if(proc.ExitCode!=0)throw new IOException(args+" "+error.GetAwaiter().GetResult());
        return output.GetAwaiter().GetResult()+"\n"+error.GetAwaiter().GetResult();
    }

    void Save()
    {
        try{
            Directory.CreateDirectory(Path.GetDirectoryName(path)!);
            if(leases.Count==0){File.Delete(path);return;}
            File.WriteAllText(path+".tmp",JsonSerializer.Serialize(leases.Values));
            File.Move(path+".tmp",path,true);
        }catch(Exception e){FlowLog.Host.Write("imports","save-failed",e.Message);}
    }

    internal void Remember(IUsbPort unit,int i)
    {
        lock(gate){
            leases[unit.BusId]=new(i+1,unit.Port,unit.BusId);
            Save();
        }
    }

    // The session mutex belongs to this host, and recovery precedes its first attach.
    internal void Recover()
    {
        lock(gate){
            if(loaded)return;
            loaded=true;
            if(!File.Exists(path))return;
            try{
                foreach(var item in JsonSerializer.Deserialize<Lease[]>(File.ReadAllText(path))??[])
                    if(item!=null && Valid(item))leases[item.Bus]=item;
            }catch(Exception e){FlowLog.Host.Write("imports","load-failed",e.Message);}
            Retire(afterClose:true,recovering:true);
        }
    }

    internal static bool Valid(Lease l)=>l.Model is >=1 and <=13 && l.Tcp is >=1024 and <=65535 &&
        l.Bus is {Length:22} && Regex.IsMatch(l.Bus,@"\A7-[0-9A-F]{20}\z");

    // --once covers initial attach failure only. A lost stream can schedule
    // retries AFTER the controller stops listing its device.
    internal static string StopArgs(Lease l)=>Valid(l)
        ? $"-d -t {l.Tcp} attach -r 127.0.0.1 -b {l.Bus} --stop"
        : throw new InvalidDataException("无效的 USB/IP 连接记录");

    internal static int StoppedCount(string output)=>
        Regex.Match(output,@"\b(\d+) request\(s\) stopped") is {Success:true} m &&
        int.TryParse(m.Groups[1].Value,out int count)?count:-1;

    static bool Cancel(Lease item)
    {
        try{
            var n=StoppedCount(Run(StopArgs(item),1200));
            if(n!=0)FlowLog.Host.Write("reattach",n>0?"cancelled":"unknown",$"count={n} tcp={item.Tcp}",item.Bus);
            return n>=0;
        }catch(Exception e){FlowLog.Host.Write("reattach","failed",e.Message,item.Bus);return false;}
    }

    static HashSet<string> CancelBatch(Lease[] items)
    {
        var done=new HashSet<string>();
        var timer=Stopwatch.StartNew();
        Parallel.ForEach(items,new ParallelOptions{MaxDegreeOfParallelism=4},l=>{
            if(timer.ElapsedMilliseconds<900 && Cancel(l))lock(done)done.Add(l.Bus);
        });
        return done;
    }

    // An earlier shutdown may have timed out. The audio endpoint finally
    // disappearing can be much later than Recover(), so cancel again here.
    internal void BeforeImport(int index)
    {
        Lease[] previous;
        lock(gate)previous=leases.Values.Where(l=>l.Model==index+1).ToArray();
        if(previous.Length==0)return;
        var ports=Parse(Run("port",1200));
        if(previous.Any(l=>ports.Values.Contains(l)))throw new IOException("旧 USB/IP 连接尚未释放");
        var done=CancelBatch(previous);
        lock(gate){
            foreach(var key in done)leases.Remove(key);
            Save();
        }
    }

    internal void Retire(bool afterClose=false,bool recovering=false)
    {
        lock(gate){
            if(leases.Count==0)return;
            var watch=Stopwatch.StartNew();
            bool Owned(Lease l)=>leases.TryGetValue(l.Bus,out var stored)&&stored==l;
            try{
                // Do not queue more detach operations after closing TCP. A slow
                // unplug can schedule its retry only after its slot is gone.
                if(!afterClose || recovering)CancelBatch(leases.Values.ToArray());
                var ports=(!afterClose || recovering)?Parse(Run("port",1200)):new Dictionary<int,Lease>();
                foreach(var (slot,item) in ports.Where(x=>Owned(x.Value))){
                    if(watch.ElapsedMilliseconds>=(afterClose?1200:3800))break;
                    try{
                        if(Parse(Run("port",900)).GetValueOrDefault(slot)!=item)continue;
                        Run("detach -p "+slot,1500);
                        FlowLog.Host.Write("detach","requested",item.Bus,slot.ToString(),ms:watch.ElapsedMilliseconds);
                    }catch(Exception e){
                        FlowLog.Host.Write("detach","failed",e.Message,slot.ToString());
                        if(e is TimeoutException)break;
                    }
                }
                // Never forget a lease before the local sockets have closed.
                if(!afterClose)return;
                // The controller releases the slot before the unplug callback
                // completes. Require a settled snapshot and a second cancellation.
                var deadline=recovering?2300:6500;
                Dictionary<int,Lease> current;
                do{
                    current=Parse(Run("port",1000));
                    if(!current.Values.Any(Owned))break;
                    Thread.Sleep(120);
                }while(watch.ElapsedMilliseconds<deadline);
                var absent=leases.Values.Where(l=>!current.Values.Contains(l)).ToArray();
                var done=CancelBatch(absent);
                if(absent.Length>0){
                    Thread.Sleep(300);
                    current=Parse(Run("port",1000));
                    var settled=absent.Where(l=>!current.Values.Contains(l)).ToArray();
                    done.IntersectWith(CancelBatch(settled));
                }
                foreach(var key in done)leases.Remove(key);
                Save();
                FlowLog.Host.Write("imports",leases.Count==0?"released":"pending",leases.Count.ToString(),ms:watch.ElapsedMilliseconds);
            }catch(Exception e){FlowLog.Host.Write("imports","unconfirmed",e.Message);}
        }
    }
}
