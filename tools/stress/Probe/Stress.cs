using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Threading;

static partial class Check {
    [DllImport("kernel32.dll")] static extern bool GetSystemTimes(out long i,out long k,out long u);
    [DllImport("kernel32.dll")] static extern nint GetCurrentThread();
    [DllImport("kernel32.dll")] static extern nuint SetThreadAffinityMask(nint h,nuint m);
    [DllImport("kernel32.dll")] static extern uint SetThreadExecutionState(uint m);
    static volatile bool halt;
    static int pinned;
    static double store;
    static (long idle,long all) Cpu(){if(!GetSystemTimes(out long i,out long k,out long u))throw new Exception("GetSystemTimes");return(i,k+u);}
    static int Load(int seconds,int target){

        int n=Environment.ProcessorCount;
        if(n<1||n>64)throw new Exception("Unexpected CPU topology");
        var hard=Stopwatch.StartNew();
        var threads=new List<Thread>();
        void Add(int index){
            var th=new Thread(()=>{
                if(index<n&&SetThreadAffinityMask(GetCurrentThread(),(nuint)(1UL<<index))!=0)Interlocked.Increment(ref pinned);
                double x=1+index*.001;
                while(!halt&&hard.ElapsedMilliseconds<seconds*1000L+45000){
                    for(int i=0;i<32768;i++)x=Math.Sqrt(1.001+x);
                    Volatile.Write(ref store,x);
                }
            }){IsBackground=true,Priority=ThreadPriority.Normal,Name="FDR load "+index};threads.Add(th);th.Start();
        }
        long utc()=> DateTimeOffset.UtcNow.ToUnixTimeMilliseconds();
        Thread.CurrentThread.Priority=ThreadPriority.AboveNormal;
        SetThreadExecutionState(0x80000001);
        try{
            for(int i=0;i<n;i++)Add(i);
            var sw=Stopwatch.StartNew();
            var prev=Cpu();var first=prev;
            int ready=0;bool measuring=false;long start=0;
            int idx=0;double[] sub=new double[4];int steps=0;
            long next=250,begin=0,lastTick=0;
            while(!halt){
                if(File.Exists("STOP.txt")){Say(new{stopped=utc()});return 7;}
                long wait=next-sw.ElapsedMilliseconds;if(wait>0)Thread.Sleep((int)wait);
                var p=Cpu();
                if(p.all<=prev.all)throw new InvalidOperationException("CPU timer");
                var at=sw.ElapsedMilliseconds;
                Say(new{sample=utc(),interval=at-lastTick,run=measuring,idle=p.idle-prev.idle,total=p.all-prev.all});
                lastTick=at;
                sub[steps%4]=100.0*(1.0-(double)(p.idle-prev.idle)/(p.all-prev.all));prev=p;
                next+=250;steps++;
                if(steps%4!=0)continue;
                long u=utc(),tick=sw.ElapsedMilliseconds;
                double pct=100.0*(1.0-(double)(p.idle-first.idle)/(p.all-first.all));
                if(sub.Min()<target&&threads.Count<n*2)Add(threads.Count);
                if(!measuring){
                    Say(new{ramp=u,pct,pinned,workers=threads.Count,sub});
                    ready=(pct>=target&&sub.Min()>=target&&pinned==n)?ready+1:0;
                    if(hard.ElapsedMilliseconds>35000)return 8;
                    if(ready>=3){
                        measuring=true;start=u;begin=tick;
                        Say(new{start,end=start+seconds*1000L,pinned});
                    }
                }else{
                    ++idx;
                    Say(new{idx,unix=u,elapsed=tick-begin,workers=threads.Count,pinned,pct,sub,idle=p.idle-first.idle,total=p.all-first.all});
                    if(idx==seconds){
                        halt=true;
                        Say(new{finish=u,duration=tick-begin,idx});
                        return 0;
                    }
                }
                first=p;
            }
            return 12;
        }finally{
            halt=true;
            foreach(var th in threads)th.Join(100);
            SetThreadExecutionState(0x80000000);
        }
    }
}
