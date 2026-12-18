namespace FDMixer;

// The UI publishes immutable snapshots. One worker coalesces and retries even in tray mode.
internal sealed class ProfileWriter(Action<MixerState> write,Action<long,string?> report,int retryMs=5000)
{
    readonly object gate=new();
    System.Threading.Timer? timer;
    MixerState? pending;
    long revision;
    bool busy,closing;
    public long Saved;
    public void Queue(MixerState state,long version,int delay=220)
    {
        lock(gate)
        {
            timer??=new System.Threading.Timer(_=>Run());
            pending=state;revision=version;
            if(!busy)timer.Change(delay,Timeout.Infinite);
        }
    }
    void Run()
    {
        MixerState snapshot;long version;
        lock(gate)
        {
            if(busy||pending==null)return;
            busy=true;snapshot=pending;version=revision;
        }
        string? error=null;
        try{write(snapshot);}catch(Exception e){error=e.Message;}
        lock(gate)
        {
            if(error==null)
            {
                Interlocked.Exchange(ref Saved,version);
                if(version==revision)pending=null;
            }
            busy=false;
            if(pending!=null&&!closing)timer!.Change(error==null?0:retryMs,Timeout.Infinite);
            Monitor.PulseAll(gate);
        }
        report(version,error);
    }
    public bool Finish()
    {
        lock(gate)
        {
            closing=true;
            timer?.Dispose();
            while(busy)Monitor.Wait(gate);
        }
        Run();
        lock(gate)return pending==null;
    }
}
