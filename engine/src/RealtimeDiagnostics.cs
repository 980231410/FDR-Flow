using System.Diagnostics;
using System.Runtime.InteropServices;

namespace FDMixer;

internal static class AudioScheduling
{
    // Process-local comparison modes. Never change system-wide scheduling policy.
    static readonly string? mode=Environment.GetEnvironmentVariable("FDR_SCHED_MODE");
    public static string? TaskFor(char port) => Select(port,mode);
    internal static string? Select(char port,string? group) =>
        group=="baseline" ? null : port=='p' ? "Pro Audio" :
        group=="monitor" ? null : port=='m' ? "Capture" : port=='o' ? "Audio" : null;

    [DllImport("avrt.dll",CharSet=CharSet.Unicode,SetLastError=true)]
    static extern nint AvSetMmThreadCharacteristics(string name,ref uint index);
    [DllImport("avrt.dll")] static extern bool AvRevertMmThreadCharacteristics(nint handle);
    [DllImport("kernel32.dll")] internal static extern uint GetCurrentThreadId();

    static nint Register(string task){
        uint index=0;
        return AvSetMmThreadCharacteristics(task,ref index);
    }
    internal static nint Choose(Func<string,nint> register,out string name){
        name="Pro Audio";
        var result=register(name);
        if(result!=0)return result;
        name="Audio";
        result=register(name);
        if(result==0)name="unavailable";
        return result;
    }
    internal static nint EnterVoice(int source){
        string task=Environment.GetEnvironmentVariable("FDR_VOICE_TASK")=="pro"?"Pro Audio":"Audio";
        var handle=Register(task);
        FlowLog.Core.Write("voice",handle==0?"mmcss-unavailable":"mmcss",$"source={source} task={task} tid={GetCurrentThreadId()}");
        return handle;
    }
    internal static nint Enter(EventJournal log,string role){
        var handle=Choose(Register,out string name);
        log.Write(role,handle==0?"mmcss-unavailable":"mmcss",
            $"task={name} tid={GetCurrentThreadId()} pid={Environment.ProcessId}");
        return handle;
    }
    internal static void Leave(nint h){if(h!=0)AvRevertMmThreadCharacteristics(h);}
}

// One producer per lane. A full queue drops telemetry, never audio.
internal sealed class RealtimeDiagnostics
{
    internal static readonly bool Enabled=Environment.GetEnvironmentVariable("FDR_SCHED_TRACE")=="1";
    internal readonly record struct Point(long At,uint Tid,long A,long B,long C,long D,long E,long F);
    readonly Point[] data;
    long head,tail,lost,window=Stopwatch.GetTimestamp();
    internal RealtimeDiagnostics(int capacity=512) => data=new Point[capacity];
    internal void Push(long a,long b=0,long c=0,long d=0,long e=0,long f=0){
        long pos=head;
        if(pos-Volatile.Read(ref tail)>=data.Length){Interlocked.Increment(ref lost);return;}
        data[pos%data.Length]=new(Stopwatch.GetTimestamp(),AudioScheduling.GetCurrentThreadId(),a,b,c,d,e,f);
        Volatile.Write(ref head,pos+1);
    }
    internal int Drain(out Point last,out long dropped,out long peak){
        var end=Volatile.Read(ref head);
        var seq=tail;
        last=default;peak=0;
        for(var i=seq;i<end;i++){
            last=data[i%data.Length];peak=Math.Max(peak,last.A);
        }
        Volatile.Write(ref tail,end);
        dropped=Interlocked.Exchange(ref lost,0);
        return (int)(end-seq);
    }
    internal void Report(EventJournal log,string role,int port,long generation){
        long since=window;window=Stopwatch.GetTimestamp();
        int count=Drain(out var p,out long drops,out long max);
        if(count==0&&drops==0)return;
        log.Write(role,"schedule",$"port={port} generation={generation} tid={p.Tid} freq={Stopwatch.Frequency} since={since} until={window} points={count} lost={drops} maxA={max} at={p.At} a={p.A} b={p.B} c={p.C} d={p.D} e={p.E} f={p.F}");
    }
}
