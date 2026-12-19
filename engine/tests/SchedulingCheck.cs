using FDMixer;
using System.Diagnostics;

internal static class SchedulingCheck
{
    public static void Run(Action<bool,string> check)
    {
        check(AudioScheduling.Select('p',null)=="Pro Audio" &&
              AudioScheduling.Select('m',null)=="Capture" &&
              AudioScheduling.Select('o',null)=="Audio" &&
              AudioScheduling.Select('m',"monitor")==null &&
              AudioScheduling.Select('p',"baseline")==null,"audio scheduling groups");
        int calls=0;
        nint result=AudioScheduling.Choose(t=>{calls++;return 1;},out string name);
        check(calls==1&&result==1&&name=="Pro Audio","single MMCSS registration");
        result=AudioScheduling.Choose(t=>t=="Audio"?2:0,out name);
        check(result==2&&name=="Audio","MMCSS fallback");
        result=AudioScheduling.Choose(t=>0,out name);
        check(result==0&&name=="unavailable","MMCSS unavailable");
        var diag=new RealtimeDiagnostics(2);
        diag.Push(600);diag.Push(30);diag.Push(3);
        check(diag.Drain(out var last,out var lost,out var peak)==2&&lost==1&&last.A==30&&peak==600&&last.Tid!=0,"trace overflow bounded");
        for(int i=0;i<100;i++){
            diag.Push(i);
            if(diag.Drain(out last,out lost,out peak)!=1||lost!=0||peak!=i)throw new Exception("wrap");
        }
        check(diag.Drain(out _,out lost,out _)==0&&lost==0,"trace drain and reuse");
        foreach(int ms in new[]{5,30,100,300,600,2300}){
            var h=new Timing();
            h.Add(Stopwatch.Frequency*ms/1000);
            var snap=h.Snapshot();
            check(snap.P99>=ms&&snap.P99<=ms*1.3&&Math.Abs(snap.Max-ms)<.01,"timing tail "+ms);
        }
    }
}
