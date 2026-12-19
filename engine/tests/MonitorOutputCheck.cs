using FDMixer;
using System.Diagnostics;
internal static class MonitorOutputCheck
{
    internal static void Run(Action<bool,string> check){
        IMonitorOutput old=new AudioRing{PlaybackMs=10};
        check(old.Status.PlaybackMs==10&&old.Status.AfterFrames==-1,"legacy monitor estimates");
        if(!File.Exists(Path.Combine(AppContext.BaseDirectory,"flow_rt.dll")))return;
        using var absent=NativeMonitor.Open("FDR-absent-endpoint",-5,1,out int hr);
        check(absent==null&&hr<0,"native rejects missing device without using default");
        using var invalid=NativeMonitor.Open("",0,2,out hr);
        check(invalid==null&&hr<0,"reject invalid monitor request");
    }
    internal static void Reopen(){
        var dev=Snapshot.Scan().Devices.First(d=>d.Default&&!d.Input&&!d.Virtual);
        var pcm=new float[960];
        using var process=Process.GetCurrentProcess();
        int handles=0,threads=0;
        for(int i=-5;i<100;i++){
            if(i==0){process.Refresh();handles=process.HandleCount;threads=process.Threads.Count;}
            using var m=NativeMonitor.Open(dev.Id,i%2==0?-5:10,i,out int hr)??throw new Exception($"open {i} hr={hr:X8}");
            m.Clear();m.Write(pcm);
            if(i%10==0)Thread.Sleep(30);
            if(m.Status.Error!=0)throw new Exception($"event {i}");
        }
        Thread.Sleep(500);process.Refresh();
        Console.WriteLine($"100 reopens, handles {handles}->{process.HandleCount}, threads {threads}->{process.Threads.Count}");
        if(process.HandleCount>handles+10||process.Threads.Count>threads+3)throw new Exception("resource growth");
    }
    internal static void Silence(){
        var dev=Snapshot.Scan().Devices.First(d=>d.Default&&!d.Input&&!d.Virtual);
        var pcm=new float[960];
        using(var probe=AudioPort.Open("p:"+dev.Id,10)){
            if(probe.Buffer is not NativeMonitor)throw new Exception("Native backend was not selected");
        }
        foreach(var mode in new[]{-5,10,15,20,30}){
            using var m=NativeMonitor.Open(dev.Id,mode,1,out int hr)??throw new Exception($"open hr={hr:X8}");
            var t=Stopwatch.StartNew();
            long[] v=new long[40];
            for(int i=0;i<130;i++){
                if(i==0||i==45||i==46)m.Clear();
                if(i<65||i>=85)m.Write(pcm);
                int wait=(i+1)*10-(int)t.ElapsedMilliseconds;
                if(wait>0)Thread.Sleep(wait);
            }
            m.Read(v);
            Console.WriteLine($"{dev.Name} mode={mode} status={m.Status} gen={v[30]} events={v[22]} missing={v[13]} rate={v[27]} channels={v[28]} task={v[24]} lowHr={(uint)v[26]:X8}");
            if(v[3]!=0||v[22]<20||v[30]!=3||v[2]<0||v[2]>v[5]||v[31]>v[5]||v[31]<0||v[8]<1||v[15]==2||v[4]>=9600)
                throw new Exception("monitor event / recovery");
        }
    }
}
