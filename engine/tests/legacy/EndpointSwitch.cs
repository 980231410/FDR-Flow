namespace FDMixer;

// The pipe thread only schedules or observes these jobs. Each job owns its COM handles.
internal sealed class EndpointSwitch(int limit)
{
    readonly SemaphoreSlim slots=new(limit);
    public Task<string> Schedule(string id,Action<CancellationToken> confirm,CancellationToken token)
        =>Task.Run(async ()=>
        {
            await slots.WaitAsync(token).ConfigureAwait(false);
            try
            {
                token.ThrowIfCancellationRequested();
                confirm(token);
                return id;
            }
            finally {slots.Release();}
        },token);

    internal static void Confirm(Func<bool> ready,Action request,CancellationToken token,int timeout=1800)
    {
        if(ready())return;
        request();
        long deadline=Environment.TickCount64+timeout;
        while(!ready())
        {
            token.ThrowIfCancellationRequested();
            if(Environment.TickCount64>=deadline)throw new IOException("Windows 未完成设备状态切换");
            if(token.WaitHandle.WaitOne(30))token.ThrowIfCancellationRequested();
        }
    }
}
