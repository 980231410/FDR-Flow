using System.Reflection;
using System.Text.Json;
using System.Threading.Channels;

namespace FDMixer;

// Called only from control/management threads. PCM callbacks use counters.
internal static class FlowLog
{
    static readonly string folder=Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),"FDRFlow");
    static readonly Lazy<EventJournal> core=new(()=>new(folder,"error"));
    static readonly Lazy<EventJournal> host=new(()=>new(folder,"host"));
    static readonly Lazy<EventJournal> setup=new(()=>new(folder,"setup-devices"));
    static readonly Lazy<EventJournal> cleanup=new(()=>new(folder,"cleanup"));
    public static EventJournal Core=>core.Value;
    public static EventJournal Host=>host.Value;
    public static EventJournal Setup=>setup.Value;
    public static EventJournal Cleanup=>cleanup.Value;
    public static void Finish()
    {
        try{
            var jobs=new[]{core,host,setup,cleanup}.Where(x=>x.IsValueCreated).Select(x=>x.Value.Complete()).ToArray();
            Task.WaitAll(jobs,350);
        }catch(Exception){}
    }
}

internal sealed class EventJournal
{
    readonly record struct Event(DateTimeOffset At,string Stage,string Result,string Device,string Detail,int? Code,long? Ms);
    readonly record struct Group(Event First,Event Last,int Count);
    sealed class Batch(Event first){public readonly Event First=first;public Event Last=first;public int Count=1;}
    readonly object gate=new();
    Batch? tail;
    readonly Channel<Batch> queue=Channel.CreateBounded<Batch>(new BoundedChannelOptions(512){SingleReader=true});
    readonly Dictionary<(string,string,int?,string),Group> pending=new();
    readonly string path,component;
    static readonly string session=Guid.NewGuid().ToString("N");
    static readonly string version=typeof(EventJournal).Assembly.GetCustomAttribute<AssemblyInformationalVersionAttribute>()?.InformationalVersion??"";
    static readonly string home=Environment.GetFolderPath(Environment.SpecialFolder.UserProfile);
    readonly long limit;
    readonly Task job;
    // Only the journal worker owns the stream. Reuse it across a burst,
    // release it on idle, rotation and shutdown.
    FileStream? output;
    void CloseOutput(){
        var f=output;output=null;
        try{f?.Dispose();}catch(IOException){Failures++;}
    }
    int lost;
    long retry;
    internal int Failures;
    internal EventJournal(string folder,string name,long maxBytes=2*1024*1024)
    {
        path=Path.Combine(folder,name+".log");
        component=name;
        limit=maxBytes;
        job=Task.Run(Work);
    }
    internal Task Complete(){queue.Writer.TryComplete();return job;}
    internal void Write(string stage,string result,string detail="",string device="",int? code=null,long? ms=null)
    {
        lock(gate){
            var e=new Event(DateTimeOffset.Now,stage,result,device,detail,code,ms);
            if(result=="failed"&&tail is {} b&&b.First.Result==result&&b.First.Stage==stage&&b.First.Device==device&&b.First.Code==code&&(e.At-b.First.At).TotalSeconds<30){
                b.Last=e;b.Count++;return;
            }
            tail=new(e);
            if(!queue.Writer.TryWrite(tail)){tail=null;Interlocked.Increment(ref lost);}
        }
    }
    async Task Work()
    {
        try{
            using var timer=new PeriodicTimer(TimeSpan.FromSeconds(1));
            var tick=timer.WaitForNextTickAsync().AsTask();
            var available=queue.Reader.WaitToReadAsync().AsTask();
            while(true)
            {
                await Task.WhenAny(available,tick);
                if(tick.IsCompleted){
                    Expire(DateTimeOffset.Now);
                    CloseOutput();
                    tick=timer.WaitForNextTickAsync().AsTask();
                }
                if(!available.IsCompleted)continue;
                if(!await available)break;
                for(int i=0;i<512&&queue.Reader.TryRead(out var batch);i++){
                    lock(gate){if(tail==batch)tail=null;}
                    Accept(batch.First);
                    if(batch.Count>1)Accept(batch.Last,batch.Count-1);
                }
                available=queue.Reader.WaitToReadAsync().AsTask();
            }
            Expire(DateTimeOffset.MaxValue);
            int skipped=Interlocked.Exchange(ref lost,0);
            if(skipped>0)Emit(new(DateTimeOffset.Now,"journal","dropped","",skipped.ToString(),null,null));
        }catch(Exception){Failures++;}
        finally{CloseOutput();}
    }
    void Accept(Event e,int count=1)
    {
        var key=(e.Stage,e.Device,e.Code,e.Result);
        if(e.Result=="recovered")Expire(e.At,e.Stage,e.Device);
        if(pending.TryGetValue(key,out var group)){
            if((e.At-group.First.At).TotalSeconds<30){
                pending[key]=new(group.First,e,group.Count+count);return;
            }
            Flush(group);
        }
        if(pending.Count>=128)Expire(DateTimeOffset.MaxValue);
        if(e.Result=="failed")pending[key]=new(e,e,count);
        Emit(e);
    }
    void Expire(DateTimeOffset now,string? stage=null,string? device=null)
    {
        if(pending.Count==0)return;
        foreach(var (key,g) in pending.ToArray())
            if(stage==null?(now-g.First.At).TotalSeconds>=30:g.First.Stage==stage&&g.First.Device==device){
                Flush(g);pending.Remove(key);
            }
    }
    void Flush(Group g){if(g.Count>1)Emit(g.Last,g.Count,g.First.At);}
    void Emit(Event e,int count=1,DateTimeOffset? first=null)
    {
        if(Environment.TickCount64<retry){Interlocked.Increment(ref lost);return;}
        int skipped=Interlocked.Exchange(ref lost,0);
        try {
            var detail=e.Detail;
            if(home.Length>0)detail=detail.Replace(home,"%USERPROFILE%",StringComparison.OrdinalIgnoreCase);
            if(detail.Length>512)detail=detail[..512];
            var line=JsonSerializer.SerializeToUtf8Bytes(new{time=e.At,session,version,component,device=e.Device,stage=e.Stage,
                result=e.Result,ms=e.Ms,code=e.Code,detail,count,first,skipped});
            if(line.Length+1>limit){Interlocked.Add(ref lost,skipped+1);return;}
            if(output!=null&&output.Position+line.Length+1<=limit){
                output.Write(line);output.WriteByte(10);return;
            }
            CloseOutput();
            Directory.CreateDirectory(Path.GetDirectoryName(path)!);
            var f=new FileInfo(path);
            if(f.Exists&&f.Length+line.Length+2>limit){
                // Do not rotate old, pre-limit logs into the bounded set.
                if(File.Exists(path+".1"))File.Move(path+".1",path+".2",true);
                if(f.Length<=limit)File.Move(path,path+".1",true);
                else {
                    using var old=new FileStream(path,FileMode.Open,FileAccess.ReadWrite,FileShare.None);
                    old.Seek(-limit,SeekOrigin.End);
                    while(old.Position<old.Length&&old.ReadByte()!=10){}
                    using(var history=new FileStream(path+".1",FileMode.Create,FileAccess.Write,FileShare.None))
                        old.CopyTo(history);
                    old.SetLength(0);
                }
            }
            output=new FileStream(path,FileMode.OpenOrCreate,FileAccess.ReadWrite,FileShare.Read);
            if(output.Length>0){
                output.Seek(-1,SeekOrigin.End);
                if(output.ReadByte()!=10)output.WriteByte(10);
            }
            output.Write(line);output.WriteByte(10);
        }catch(Exception){
            CloseOutput();Failures++;Interlocked.Add(ref lost,skipped+1);
            retry=Environment.TickCount64+1000;
        }
    }
}
