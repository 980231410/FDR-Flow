using FDMixer;
internal static class UsbCheck
{
    public static void All()
    {
        using var e=new NAudio.CoreAudioApi.MMDeviceEnumerator();
        var flows=new[]{NAudio.CoreAudioApi.DataFlow.Render,NAudio.CoreAudioApi.DataFlow.Capture};
        var defaults=flows.SelectMany(f=>AudioPolicy.Defaults(e,f).Values).ToArray();
        var s=new MixerState{Listen="off",WindowsOutput=""};
        foreach(var x in s.Speakers){x.Enabled=true;if(x.Mic)x.Device="test-"+x.Id;}
        foreach(var x in s.Mixes)x.Enabled=true;
        var engine=new Engine(s,onlyPid:0);
        using(engine)
        {
            int count=0;
            var timer=System.Diagnostics.Stopwatch.StartNew();
            while(timer.ElapsedMilliseconds<210000)
            {
                var ports=engine.Endpoints;
                var failure=ports.FirstOrDefault(x=>x.Error!=""&&!x.Error.Contains("稍后重试"));
                if(failure!=null)throw new Exception(failure.ToString());
                if(ports.Length>count){count=ports.Length;Console.WriteLine($"Preparing {count} endpoints at {timer.ElapsedMilliseconds} ms");}
                if(ports.Count(p=>p.Id!=""&&p.Enabled&&!p.Busy)==13)break;
                Thread.Sleep(100);
            }
            var devices=Snapshot.Scan().Devices.Where(d=>d.Name.Contains("(FD Mixer ")).ToArray();
            Console.WriteLine($"Detected {devices.Length} endpoints in {timer.ElapsedMilliseconds} ms");
            foreach(var status in engine.Endpoints)
                if(!devices.Any(d=>d.Id==status.Id&&d.Name.StartsWith(status.Name+" (")&&d.Input==status.Key.StartsWith("mix:")))throw new Exception("Missing "+status.Name);
            if(devices.Length!=13||devices.Count(x=>x.Input)!=5)throw new Exception("Wrong endpoint count");
            if(!flows.SelectMany(f=>AudioPolicy.Defaults(e,f).Values).SequenceEqual(defaults))throw new Exception("Defaults changed");
            using(var source=AudioPort.Open("o:"+engine.Endpoints[0].Id))
            using(var mic=AudioPort.Open("m:"+engine.Endpoints[8].Id))
            {
                float[] data=Enumerable.Range(0,960).Select(i=>(float)(.015*Math.Sin(i/2*Math.PI/24))).ToArray();
                float peak=0;
                for(int j=0;j<245;j++)
                {
                    source.Buffer.Write(data);Thread.Sleep(10);
                    var x=new float[960];mic.Buffer.AddTo(x);peak=Math.Max(peak,x.Max());
                }
                Console.WriteLine($"Game -> Personal Mix signal {peak} · {string.Join(" / ",engine.Errors)}");
                if(peak<.001)throw new Exception("Silent end-to-end");
            }
            engine.Update(new MixerState{Listen="off"});
            if(!SpinWait.SpinUntil(()=>engine.Endpoints.Count(x=>x.Id!="")==13&&engine.Endpoints.Count(x=>x.Enabled)==6,9000))throw new Exception("Switch off failed "+string.Join(" ",engine.Errors));
            var aux=engine.Endpoints[4].Id;
            var more=new MixerState{Listen="off"};more.Speakers[4].Enabled=true;
            engine.Update(more);
            if(!SpinWait.SpinUntil(()=>engine.Endpoints[4].Enabled&&engine.Endpoints[4].Id==aux&&Snapshot.Scan().Devices.Any(d=>d.Id==aux),4500))throw new Exception("Switch on failed");
            engine.Update(new MixerState{Listen="off"});
            if(!SpinWait.SpinUntil(()=>!engine.Endpoints[4].Enabled&&!Snapshot.Scan().Devices.Any(d=>d.Id==aux),4500))throw new Exception("Switch off failed again");
            Console.WriteLine("pass · 13 present, 6 active, Aux1 enabled and disabled with stable ID");
        }
        if(engine.DisabledOnExit!=13)throw new Exception("Incomplete disable verification: "+engine.DisabledOnExit);
        Console.WriteLine("pass · verified 13 disabled in Windows before releasing mixer");
        if(!SpinWait.SpinUntil(()=>!Snapshot.Scan().Devices.Any(d=>d.Name.Contains("(FD Mixer ")),120000))throw new Exception("Remaining endpoints");
        if(!flows.SelectMany(f=>AudioPolicy.Defaults(e,f).Values).SequenceEqual(defaults))throw new Exception("Defaults changed");
        Console.WriteLine("pass · 8 outputs, 5 inputs, defaults, signal and shutdown");
    }
    public static void Run()=>All();
}
