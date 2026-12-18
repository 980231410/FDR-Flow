using System.Diagnostics;
namespace FDMixer;

// Fixed 50 us bins. Snapshots are taken outside the callback thread.
internal sealed class Timing
{
    readonly long[] bins=new long[401];
    long over,maximum;
    public void Add(long ticks)
    {
        int i=(int)Math.Min(400,Math.Max(0,ticks)*20000/Stopwatch.Frequency);
        Interlocked.Increment(ref bins[i]);
        if(ticks>Stopwatch.Frequency/100)Interlocked.Increment(ref over);
        long prior;
        while(ticks>(prior=Volatile.Read(ref maximum))&&Interlocked.CompareExchange(ref maximum,ticks,prior)!=prior){}
    }
    public (long Count,long Over10,double P50,double P95,double P99,double Max) Snapshot()
    {
        var copy=(long[])bins.Clone();
        long total=copy.Sum();
        double Percent(int p)
        {
            if(total==0)return 0;
            long left=(total*p+99)/100;
            for(int i=0;i<400;i++)if((left-=copy[i])<=0)return (i+1)/20d;
            return 20;
        }
        return(total,Volatile.Read(ref over),Percent(50),Percent(95),Percent(99),Volatile.Read(ref maximum)*1000d/Stopwatch.Frequency);
    }
}
internal static class AudioTiming
{
    public static readonly Timing Wake=new(),Input=new(),Effects=new(),Mix=new(),Output=new(),Frame=new(),
        Dispatch=new(),Worker=new(),RingWait=new(),RingHeld=new();
    public static void Warm()=>Wake.Add(0);
}
