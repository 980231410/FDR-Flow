using System.Diagnostics;
using System.Text;
using System.Text.Json;
using System.Threading.Channels;

namespace FDMixer;

// One private pipe pair per Slint window. Only this writer can touch child stdin.
// Queue writes on a worker, since Windows anonymous pipe handles can block even
// on WriteAsync. Telemetry can skip a sample while the reader is busy.
internal sealed class UiSession : IDisposable
{
    readonly Process process;
    readonly Channel<string> queue=Channel.CreateBounded<string>(16);
    readonly Task writer;
    public bool Peaks=true, Visible=true;
    string? latestPeak;
    public void PostPeaks(float[] values)
    {
        // One marker at most. Replacing its payload cannot displace a command.
        if(Interlocked.Exchange(ref latestPeak,JsonSerializer.Serialize(new {peaks=values},StateStore.Json))==null
            && !queue.Writer.TryWrite(""))latestPeak=null;
    }
    bool disconnected;
    public bool Ready { get; set; }
    public bool Closing { get; set; }
    public bool CanRefresh => Ready && !Closing && !disconnected && queue.Reader.Count<2;
    public UiSession(string path,Point? position=null)
    {
        var utf8=new UTF8Encoding(false);
        var launch=new ProcessStartInfo(path) {
            WorkingDirectory=AppFiles.Root, UseShellExecute=false, CreateNoWindow=true,
            RedirectStandardInput=true, RedirectStandardOutput=true,
            StandardInputEncoding=utf8, StandardOutputEncoding=utf8
        };
        launch.ArgumentList.Add("--host");
        if(position is {} pt)launch.ArgumentList.Add($"--restore={pt.X},{pt.Y}");
        process=Process.Start(launch)??throw new IOException("无法启动 FDR Flow 界面");
        var input=process.StandardInput;
        writer=Task.Run(async ()=>{
            try
            {
                using(input)
                {
                    input.NewLine="\n";
                    input.AutoFlush=true;
                    await foreach(string line in queue.Reader.ReadAllAsync())
                    {
                        var message=line.Length==0?Interlocked.Exchange(ref latestPeak,null):line;
                        if(message!=null)input.WriteLine(message);
                    }
                }
            }
            catch(IOException) { }
            catch(ObjectDisposedException) { }
            finally { queue.Writer.TryComplete(); }
        });
    }
    public void Send(object payload)
    {
        if(disconnected)return;
        if(!queue.Writer.TryWrite(JsonSerializer.Serialize(payload,StateStore.Json)))
        {
            // A stuck reader must never make the mixer or its control pipe stall.
            Disconnect();
        }
    }
    public async Task<int> ReadAsync(Action<string> receive)
    {
        try
        {
            var stdout=process.StandardOutput;
            while(await stdout.ReadLineAsync() is {} line)
            {
                if(disconnected||Closing)break;
                receive(line);
            }
            Disconnect();
            await process.WaitForExitAsync().WaitAsync(TimeSpan.FromSeconds(3));
            return process.ExitCode;
        }
        catch(Exception ex) when(ex is IOException or InvalidOperationException or TimeoutException)
        {
            return 1;
        }
    }
    public bool RequestClose()
    {
        try { return process.CloseMainWindow(); }
        catch(InvalidOperationException) { return false; }
    }
    void Disconnect()
    {
        disconnected=true;
        queue.Writer.TryComplete();
    }
    public void Dispose()
    {
        if(!Closing) Send(new {quit=true});
        Disconnect();
        writer.Wait(300);
        process.Dispose();
    }
}
