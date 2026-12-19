using System.Diagnostics;
namespace FDMixer;

// Fixed 50 us bins. Snapshots are taken outside the callback thread.
internal sealed class Timing
{
    static readonly int[] Tail=[30,40,60,100,150,200,300,500,750,1000,1500,2000];
    readonly long[] bins=new long[401+Tail.Length];
    long over,maximum;
    public void Add(long ticks)
    {
        int i=(int)Math.Min(400,Math.Max(0,ticks)*20000/Stopwatch.Frequency);
        if(i==400)while(i<bins.Length-1 && ticks*1000>Tail[i-400]*Stopwatch.Frequency)i++;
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
            for(int i=400;i<copy.Length-1;i++)if((left-=copy[i])<=0)return Tail[i-400];
            return Volatile.Read(ref maximum)*1000d/Stopwatch.Frequency;
        }
        return(total,Volatile.Read(ref over),Percent(50),Percent(95),Percent(99),Volatile.Read(ref maximum)*1000d/Stopwatch.Frequency);
    }
}
internal static class AudioTiming
{
    public static readonly Timing Wake=new(),Input=new(),Effects=new(),Mix=new(),Output=new(),Frame=new(),
        Preparation=new(),Dispatch=new(),Worker=new(),RingWait=new(),RingHeld=new();
    public static void Warm()=>Wake.Add(0);
}
