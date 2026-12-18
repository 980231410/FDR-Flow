using FDMixer;
internal static class ProfileCheck
{
    public static void Run(Action<bool,string> check)
    {
        string file=Path.Combine(StateStore.Folder,"recovery.json");
        var state=new MixerState();
        var row=state.Speakers[0];
        row.Sends.Clear();
        row.Stars[7]=new("测试",Speaker.Flat());
        state.Speakers[1].Sends["personal"].Right=21;
        state.RuleEdits["client.exe"]="media";
        StateStore.Save(state,file);
        row.Volume=11;
        StateStore.Save(state,file);
        File.WriteAllText(file,"{");
        var recovered=StateStore.Load(file);
        check(recovered.Speakers[0].Sends.Count==0&&recovered.Speakers[0].Stars[7]?.Name=="测试"&&
              recovered.Speakers[1].Sends["personal"].Right==21&&recovered.RuleEdits["client.exe"]=="media",
              "verified backup preserves disconnected send, L/R, slot eight, overrides");
        StateStore.Save(recovered,file);
        check(File.ReadAllText(file+".bad")=="{"&&StateStore.Load(file+".bak").Speakers[0].Volume==100,"damaged original retained");
        MixerState stale;
        using(var held=File.Open(file,FileMode.Open,FileAccess.ReadWrite,FileShare.None))stale=StateStore.Load(file);
        bool blocked=false;
        try{StateStore.Save(stale,file);}catch(IOException){blocked=true;}
        check(blocked&&StateStore.Load(file).Speakers[0].Stars[7]?.Name=="测试","locked at startup cannot overwrite after unlock");
        string interrupted=file+"-new";
        File.Copy(file,interrupted+".tmp");
        check(StateStore.Load(interrupted).Speakers[0].Stars[7]?.Name=="测试"&&File.Exists(interrupted),"recover flushed first write");
        foreach(string broken in new[]{"","{","{}","{\"schema\":4}","{\"schema\":5}"})
        {
            File.WriteAllText(file,broken);
            File.WriteAllText(file+".bak","{");
            var temporary=StateStore.Load(file);
            bool refused=false;
            try{StateStore.Save(temporary,file);}catch(Exception){refused=true;}
            check(refused&&File.ReadAllText(file)==broken,"unsafe write blocked "+broken);
        }
        var prep=StateStore.SetupState();
        check(prep.WindowsInput==""&&prep.WindowsOutput==""&&Enumerable.Range(0,13).All(i=>!EndpointHub.Requested(prep,i)),"setup cannot take defaults");
        int writes=0;long applied=0;
        var writer=new ProfileWriter(s=>{
            if(Interlocked.Increment(ref writes)==1)throw new IOException("busy");
            Interlocked.Exchange(ref applied,s.DefaultRevision);
        },(_,_)=>{},15);
        writer.Queue(new MixerState{DefaultRevision=1},1,0);
        check(SpinWait.SpinUntil(()=>Volatile.Read(ref applied)==1,2000),"save retries without UI timer");
        writer.Queue(new MixerState{DefaultRevision=2},2);
        writer.Queue(new MixerState{DefaultRevision=3},3);
        check(writer.Finish()&&applied==3&&writer.Saved==3&&writes==3,"exit flushes latest version");
        var first=new Session(1,"client.exe","headphones",SessionPath:@"C:\game\client.exe");
        var second=first with {Pid=2,SessionPath=@"D:\chat\client.exe"};
        state.RuleEdits[first.RuleKey]="game";
        var cards=new PlaybackHistory();
        cards.Observe(first,10);cards.Observe(first with {Pid=4},12);cards.Observe(second,100);
        var visible=cards.Visible(state,100);
        check(visible.Length==2&&visible.Single(x=>x.Name==first.RuleKey).Target=="game"&&
              visible.Single(x=>x.Name==second.RuleKey).Target=="media","two same-name paths, helper processes and inherited filename");
        state.RuleEdits.Remove(first.RuleKey);
        check(cards.Visible(state,100).All(x=>x.Target=="media"),"removing precise rule restores filename override");
        check(Session.Key("client.exe",null)=="client.exe"&&Session.Key("client.exe",first.SessionPath,"Vendor_123!MyApp")==
              Session.Key("client.exe",second.SessionPath,"Vendor_123!MyApp"),"package identity survives upgrade");
        check(AppInventory.Entry(@"C:\A\ZZFlowReview-Win64-Shipping.exe").Hint=="game"&&state.Resolve("obs64.exe")=="smart","predictions match game and monitoring policy");
        foreach(int step in new[]{5,10,15})
        {
            Mixer.Envelope envelope=new();
            envelope.Step(1,false,0);
            float peak=0;
            for(int i=step;i<=60;i+=step)peak=envelope.Step(0,false,i);
            check(peak==1&&Math.Abs(envelope.Step(0,false,90)-MathF.Pow(.91f,3))<.0001f&&envelope.Step(1,true,91)==0,"60 ms peak hold, cadence "+step);
        }
        check(UsbipProbe.Classify(false,false,false,false,0,false)==UsbipProbe.Status.Missing&&
              UsbipProbe.Classify(true,true,true,false,0,false)==UsbipProbe.Status.Incomplete&&
              UsbipProbe.Classify(true,true,false,false,3010,false)==UsbipProbe.Status.Restart&&
              UsbipProbe.Classify(true,true,false,false,0,true)==UsbipProbe.Status.QueryFailed&&
              UsbipProbe.Classify(true,true,false,false,0,false)==UsbipProbe.Status.Waiting&&
              UsbipProbe.Classify(true,true,false,true,-1073740940,false)==UsbipProbe.Status.Ready,"driver readiness states");
        var results=DeviceRemoval.Collect((int n,ref bool reboot,out bool absent)=>{
            if(reboot)throw new Exception("leaked restart");
            reboot=n==1;absent=n==4;return n!=7;
        });
        check(results.Length==13&&results[0].Status=="restart"&&results[3].Status=="absent"&&results[6].Status=="failed"&&
              results[12].Status=="removed"&&DeviceRemoval.ExitCode(results)==8,"independent removal status and failure precedence");
    }
}
