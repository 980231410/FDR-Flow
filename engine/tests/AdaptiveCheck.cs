using FDMixer;
using System.Diagnostics;

internal static class AdaptiveCheck
{
    public static void Run(Action<bool,string> check)
    {
        RecoveryCheck.Run(check);
        var prefs=new MixerState();
        prefs.Normalize();
        var cfg=prefs.Buffers;
        check(cfg.App.Mode(10)==-10 && cfg.Capture.Mode(10)==-10 && cfg.Mic.Mode(10)==-10 &&
            cfg.Monitor.Mode(20)==-20 && cfg.Recording.Mode(20)==-20 && cfg.Playback.Mode(5)==-5,"default latency settings");
        cfg.Monitor=new(40,false);
        cfg.Capture=new(40,false);
        cfg.Playback=new(15,false);
        string profile=Path.Combine(StateStore.Folder,"buffers.json");
        StateStore.Save(prefs,profile);
        cfg=StateStore.Load(profile).Buffers;
        check(cfg.Monitor.Mode(20)==40 && cfg.Playback.Mode(5)==15 && cfg.Capture.Mode(10)==-10,"persist buffer overrides and validate capture");
        var profiles=new AudioBuffers();
        check(profiles.InputMode==-10&&profiles.MonitorMode==-20&&profiles.PlaybackMode==-5,"low latency defaults");
        profiles.Profile="stable";
        check(profiles.InputMode==-30&&profiles.MonitorMode==-30&&profiles.PlaybackMode==-10,"explicit stable profile");
        profiles.App=new(40,false);profiles.Profile="low";
        check(profiles.InputMode==40&&profiles.PlaybackMode==-5,"manual queue survives profile change");
        using(var local=new AudioBridge())
        using(var host=new AudioBridge(local.Name)){
            var pcm=new float[960];
            for(int k=0;k<25;k++)local.Rings[8].Write(pcm);
            host.Rings[8].Clear();
            local.Rings[8].Write(pcm);
            check(local.Rings[8].BufferedMs==10&&local.Rings[8].PollHealth()==null,"full clear admits the first new block");
            host.Rings[9].Streaming(false);
            for(int k=0;k<100;k++)local.Rings[9].Write(pcm);
            check(local.Rings[9].BufferedMs==0&&local.Rings[9].PollHealth()==null,"idle recording has no false overflow");
            host.Rings[9].Streaming(true);
            for(int k=0;k<4;k++)local.Rings[9].Write(pcm);
            for(int k=0;k<6;k++)host.Rings[9].AddTo(pcm);
            check(local.Rings[9].PollHealth()?.Contains("missingSamples=2880 shortages=1 ")==true&&local.Rings[9].PollHealth()==null,"recording shortage reaches controller exactly once");
            var tx=host.Rings[2];var rx=local.Rings[2];rx.SetQueue(-30);
            var tone=new float[960];var data=new float[960];
            for(int j=0;j<960;j+=2){tone[j]=.125f;tone[j+1]=-.125f;}
            for(int k=0;k<100;k++){
                var writer=host.Rings[4];var wrapReader=local.Rings[4];
                wrapReader.Clear();
                for(int j=0;j<25;j++)writer.Write(pcm);
                wrapReader.Clear();wrapReader.Clear();
                for(int j=0;j<4;j++)writer.Write(tone);
                Array.Clear(data);
                wrapReader.AddTo(data);
                if(data[480]!=.125f||data[481]!=-.125f)throw new Exception("stale queue data or stereo swap");
            }
            check(true,"stereo markers survive full clears across wraparound");
            Array.Clear(data);
            int bad=0;
            for(int tick=0;tick<5050;tick++){
                int cycle=tick%50;
                int burst=cycle switch{20 or 21 or 22=>0,23=>4,_=>1};
                for(int j=0;j<burst;j++)tx.Write(tone);
                Array.Clear(data);rx.AddTo(data);
                if(tick>5&&!data.SequenceEqual(tone))bad++;
            }
            check(bad==0,"101 repeated 30 ms USB supply stalls without audible gaps or L/R changes");
            for(int k=0;k<12;k++){Array.Clear(data);rx.AddTo(data);}
            check(rx.PollHealth()?.Contains("shortages=1 ")==true,"report dry input before the monitor");
            tx.Write(tone);Array.Clear(data);rx.AddTo(data);
            check(data[0]==0&&data[^1]==-.125f,"restart with first supplied frame and ramp");
        }
        foreach(int pause in new[]{10,20,30,40,60,100,150,250,300})
        foreach(int refill in new[]{0,1,2}){
            using var local=new AudioBridge();
            using var peer=new AudioBridge(local.Name);
            var rx=local.Rings[0];var tx=peer.Rings[0];rx.SetQueue(-30);
            var waveform=new float[960];var result=new float[960];
            int seq=0,backlog=0,rebuild=-1;float prevFrame=0;
            bool ordered=true;
            for(int tick=0;tick<900;tick++){
                int count=1;
                if(tick>=10 && tick<10+pause/10){backlog++;count=0;}
                else if(backlog>0 && refill!=0){
                    int send=refill==1?backlog:1;count+=send;backlog-=send;
                }
                for(int b=0;b<count;b++){
                    for(int k=0;k<960;k+=2){waveform[k]=++seq/500000f;waveform[k+1]=-waveform[k];}
                    tx.Write(waveform);
                }
                Array.Clear(result);rx.AddTo(result);
                if(tick>=3){
                    for(int k=0;k<960;k+=2)
                        ordered&=result[k]==-result[k+1]&&float.IsFinite(result[k]);
                    if(result[480]>0){ordered&=result[480]>prevFrame;prevFrame=result[480];}
                    else if(pause<=30||tick>=10+pause/10+1) ordered=false;
                }
                if(tick>=10+pause/10&&rx.BufferedMs>=25&&rebuild<0)rebuild=(tick-10-pause/10)*10;
            }
            if(pause==300&&refill==0)Console.WriteLine($"Rebuild to 25ms: {rebuild}ms");
            check(ordered && rebuild>=0 && rebuild<=8000,$"stereo {pause} ms stall, replenishment {refill}");
        }
        // Two continuously playing applications, with back-to-back loading stalls.
        // Compare the old one-frame slew to the new policy on identical input.
        static int StressPair(bool fast,int period){
            int missing=0;
            var state=new QueueRecovery[2];var count=new int[2];
            var block=new float[960];var ring=new float[24000];
            Array.Fill(ring,.25f);
            for(int tick=0;tick<period*4+50;tick++){
                bool paused=tick>=50&&(tick-50)%period<4;
                for(int lane=0;lane<2;lane++){
                    if(!paused)count[lane]+=960;
                    int got=state[lane].Take(count[lane],960,-30,10*tick,appInput:fast);
                    if(tick>5)missing+=960-got;
                    Array.Clear(block);
                    if(got>0)count[lane]-=got+state[lane].Mix(ring,0,count[lane],block.AsSpan(0,got));
                }
            }
            return missing;
        }
        foreach(int period in new[]{50,100,300,500,1500}){
            int baseline=StressPair(false,period),candidate=StressPair(true,period);
            Console.WriteLine($"Dual channel spacing {period*10} ms: {baseline/192.0:F1} -> {candidate/192.0:F1} ms missing per channel");
            check(candidate<=baseline,"no regression on repeated stalls "+period);
        }
        for(int offset=0;offset<2000;offset+=10){
            var test=new PlaybackBudget();test.Start(10,10,0);
            for(int t=3000;t<=10200+offset;t+=10){
                int relative=t-offset;
                if(relative is 3990 or 7090 or 10190)continue;
                test.Observe(t,false,relative is 4000 or 7100 or 10200,true);
            }
            if(test.Target!=15)throw new Exception($"callback offset {offset}");
            test.Observe(40200+offset,false,false,true);
            if(test.Target!=10)throw new Exception("stable recovery");
        }
        check(true,"stable callback protection across 200 offsets with continuous normal playback");
        var sparse=new PlaybackBudget();sparse.Start(10,10,0);
        foreach(long time in new long[]{4000,7100,10200}) sparse.Observe(time,false,true,true);
        check(sparse.Target==15,"stable sparse callback protection");
        sparse.Observe(39000,false,false,true);
        check(sparse.Target==15,"stable callback hold");
        sparse.Observe(40200,false,false,true);
        check(sparse.Target==10,"stable callback recovery");
        var recovery=new QueueRecovery();
        check(recovery.Take(960,960,-10,0)==0 && recovery.Take(1920,960,-10,10)==960,"app starts at 10 ms");
        recovery.Take(0,960,-10,100);
        recovery.Take(0,960,-10,110);
        check(recovery.TargetMs==10,"a single stalled producer counts once");
        recovery.Take(1920,960,-10,120);
        recovery.Take(0,960,-10,140);
        check(recovery.TargetMs==20 && recovery.Take(1920,960,-10,160)==960,"resume immediately after repeated stalls");
        recovery.Take(2880,960,-10,170);
        recovery.Take(2880,960,-10,15170);
        check(recovery.TargetMs==10 && recovery.Take(2880,960,40,15180)==960,"recover floor, allow runtime manual change");
        for(int i=0;i<5;i++){ recovery.Take(4800,960,40,16000+i*30);recovery.Take(0,960,40,16010+i*30); }
        check(recovery.TargetMs==40 && recovery.Take(1920,960,-10,17000)==960,"return from fixed queue to automatic");
        using(var bridge=new AudioBridge())
        using(var peer=new AudioBridge(bridge.Name))
        {
            var tmp=new float[960];
            for(int i=0;i<3;i++)
            {
                peer.Rings[0].Write(tmp);bridge.Rings[8].Write(tmp);
                bridge.Rings[0].AddTo(tmp);peer.Rings[8].AddTo(tmp);
            }
            check(bridge.Rings[0].BufferedMs==10 && bridge.Rings[8].BufferedMs==20,"independent input and recording floors");
            bridge.Rings[8].SetQueue(40);
            bridge.Rings[8].Write(tmp);
            peer.Rings[8].AddTo(tmp);
            check(bridge.Rings[8].BufferedMs==20,"host continues reading when reserve increases");
        }
        // Continuous non-silent 440 Hz with stereo polarity inverted. Begin
        // with the 100 ms FIFO seen in the field, then inject clock drift.
        var music=new AudioRing();
        music.SetQueue(30);
        var monitor=new MonitorReader(music);
        monitor.Configure(10,10,false);
        float[] signal=new float[960],sink=new float[2880];
        int phase=0;
        void Produce()
        {
            for(int i=0;i<960;i+=2)
            {
                signal[i]=(float)Math.Sin(2*Math.PI*440*phase++/48000);
                signal[i+1]=-signal[i];
            }
            music.Write(signal);
        }
        for(int j=0;j<10;j++)Produce();
        int initial=music.BufferedMs;
        bool aligned=true;
        float last=0, jump=0;
        int first=0;
        for(int j=0;j<3000;j++)
        {
            Produce();
            if(j%500==499)Produce();
            int n=monitor.Fill(sink,j*10);
            if(j==0)first=music.BufferedMs;
            for(int i=0;i<n;i+=2)
            {
                aligned &= sink[i]==-sink[i+1];
                jump=Math.Max(jump,Math.Abs(sink[i]-last));
                last=sink[i];
            }
        }
        check(initial==100 && first<=34 && first>=30,"monitor FIFO 100 ms -> "+first+" ms in one callback");
        check(aligned && jump<.075f,"stereo splice continuity, max step "+jump);
        check(music.BufferedMs is >=30 and <=48 && music.PlaybackMs==10 && monitor.ReopenMs==0,"30 s clock drift: monitor FIFO "+music.BufferedMs+" ms, padding 10 ms");
        using(var link=new AudioBridge())
        using(var peer=new AudioBridge(link.Name))
        {
            link.Rings[0].SetQueue(30);link.Rings[8].SetQueue(30);
            for(int j=0;j<4;j++){peer.Rings[0].Write(signal);link.Rings[8].Write(signal);}
            for(int j=0;j<20;j++)
            {
                link.Rings[0].AddTo(sink.AsSpan(0,960));
                peer.Rings[8].AddTo(sink.AsSpan(0,960));
                peer.Rings[0].Write(signal);link.Rings[8].Write(signal);
            }
            check(link.Rings[0].BufferedMs==40 && link.Rings[8].BufferedMs==40,"input and recording output retain reserve plus next packet");
        }
        var load=new AudioRing {BufferedCapture=true};
        load.SetQueue(30);
        var audio=new float[960];
        bool clean=true;
        for(int j=0;j<3000;j++)
        {
            // Pause production for two consecutive 10 ms ticks, then catch up.
            int supply=(j%50) switch { 20 or 21=>0,22=>3,_=>1 };
            for(int i=0;i<supply;i++)load.Write(signal);
            Array.Clear(audio);
            load.AddTo(audio);
            clean &= j<3?audio.All(v=>v==0):audio.SequenceEqual(signal);
        }
        check(clean && load.BufferedMs==30,"30 s jitter: 60 two-tick stalls with no dropped or silent frames");
        var output=new AudioRing();
        output.SetQueue(30);
        var render=new MonitorReader(output);
        render.Configure(10,10,false);
        bool steady=true;
        for(int j=0;j<3000;j++)
        {
            int supply=(j%50) switch {20 or 21=>0,22=>3,_=>1};
            for(int i=0;i<supply;i++)output.Write(signal);
            int samples=render.Fill(sink,j*10);
            steady &= samples==960 && (j<3?sink.Take(samples).All(v=>v==0):sink.AsSpan(0,960).SequenceEqual(signal));
        }
        check(steady && output.BufferedMs==30 && output.PlaybackMs==10,"physical output preserves 30 ms reserve through 60 stalls");
        var coordinated=new AudioRing();
        var player=new MonitorReader(coordinated);
        player.Configure(10,10,false);
        var outBlock=new float[960];
        for(int k=0;k<4;k++)coordinated.Write(signal);
        player.Fill(outBlock,0);
        for(int k=1;k<5;k++)player.Fill(outBlock,3000+10*k);
        for(int k=0;k<4;k++)coordinated.Write(signal);
        for(int k=5;k<12;k++)player.Fill(outBlock,3000+10*k);
        check(coordinated.ReserveMs==30&&coordinated.PlaybackMs==10,"two upstream outages only grow the FIFO");
        for(int k=12;k<32;k++)player.Fill(outBlock,3000+10*k);
        check(coordinated.ReserveMs==30&&coordinated.PlaybackMs==10,"repeated prefill callbacks do not raise either target");
        coordinated.Clear();
        player.Fill(outBlock,5000);
        check(coordinated.ReserveMs==20&&coordinated.PlaybackMs==10,"reset queue and playback history on disconnect");
        var budget=new PlaybackBudget();
        budget.Start(5,5,0);
        long clock=0;
        budget.Observe(10,true,false);
        budget.Observe(20,false,true);
        clock=2010;
        budget.Observe(clock,false,false);
        check(budget.Target==5,"isolated late callbacks do not increase playback padding");
        foreach(int expected in new[]{10,15,20,30,30})
        {
            for(int i=0;i<3;i++)budget.Observe(clock+=10,i!=2,i==2);
            check(budget.Target==expected,"underflow step and ceiling "+expected);
        }
        foreach(int expected in new[]{20,15,10,5,5})
        {
            int prior=budget.Target;
            budget.Observe(clock+14999,false,false);
            check(budget.Target==prior,"no early buffer reduction at "+prior);
            budget.Observe(clock+=15000,false,false);
            check(budget.Target==expected,"stable recovery step "+expected);
        }
        budget.Start(10,5,0);
        budget.Observe(90000,false,false);
        check(budget.Target==10,"respect minimum device period");
        var fifo=new AudioRing();
        fifo.SetQueue(30);
        var reader=new MonitorReader(fifo);
        var buffer=new float[30*96];
        reader.Configure(5,5,false);
        for(int i=0;i<50;i++)reader.Fill(buffer,i*5);
        check(fifo.PlaybackMs==5&&reader.ReopenMs==0,"empty device startup does not cause adaptation");
        var packet=Enumerable.Repeat(.125f,960).ToArray();
        var diagnostic=new AudioRing();
        diagnostic.SetQueue(10);
        var display=new MonitorReader(diagnostic);
        display.Configure(10,10,false,automatic:false);
        diagnostic.Write(new float[30*96]);
        display.Fill(buffer,0);
        display.Fill(buffer,15);
        check(diagnostic.LastReason==1,"late callback reported");
        long history=display.Events;
        for(int i=1;i<=200;i++){
            diagnostic.Write(packet);
            display.Fill(buffer,15+i*10);
            if(i==199)check(diagnostic.LastReason==1,"status visible for two seconds");
        }
        check(diagnostic.LastReason==0&&display.Events==history,"healthy callbacks clear status only");
        display.Fill(buffer,2030);
        display.Configure(10,10,false);
        check(diagnostic.LastReason==0,"reopen resets status");
        for(int i=0;i<4;i++)fifo.Write(packet);
        int written=reader.Fill(buffer,250);
        check(written==480&&buffer.Take(written).All(v=>v==.125f)&&fifo.BufferedMs==35,"write only 5 ms in a 30 ms endpoint");
        for(int i=0;i<7;i++)reader.Fill(buffer,255+i*5);
        for(int i=0;i<3;i++)reader.Fill(buffer,3250+i*5);
        check(fifo.PlaybackMs==5&&buffer.Take(480).All(v=>v==0),"one producer outage does not repeatedly increase playback");
        fifo.Write(packet);
        check(reader.Fill(buffer,3265)==480,"retain existing 5 ms of WASAPI padding");
        fifo.Clear();
        fifo.Write(packet);
        check(fifo.TrimQuiet(480,480)==0,"no audio discarded on buffer recovery");
        fifo.Clear();
        fifo.Write(new float[960]);
        check(fifo.TrimQuiet(960,480)==480 && fifo.BufferedMs==5,"remove only surplus quiet stereo frames");
        fifo.Clear();
        fifo.Write(new float[35*96]);
        var fixedReader=new MonitorReader(fifo);
        fixedReader.Configure(10,5,false,automatic:false);
        fixedReader.Fill(buffer,0);
        fifo.Clear();
        for(int i=0;i<10;i++)fixedReader.Fill(buffer,3100+i*10);
        check(fifo.PlaybackMs==10 && fixedReader.ReopenMs==0,"manual playback respects hardware floor and disables adaptation");
        fifo.Write(new float[35*96]);
        var fast=new MonitorReader(fifo);
        fast.Configure(3,5,true);
        fast.Fill(buffer.AsSpan(0,5*96),0);
        for(int i=0;i<3;i++){
            fifo.Write(packet);
            fast.Fill(buffer.AsSpan(0,5*96),3010+i*15);
        }
        check(fast.ReopenMs==10&&fast.CanRetryLow,"small low-latency endpoint requests shared fallback");
        fifo.Clear();
        var fallback=new MonitorReader(fifo);
        fallback.Configure(10,10,false,true);
        for(int i=0;i<4;i++)fifo.Write(packet);
        fallback.Fill(buffer,0);
        for(int t=10;t<=15000;t+=10)
        {
            fifo.Write(packet);
            fallback.Fill(buffer,t);
        }
        check(fallback.ReopenMs==5,"stable shared mode can retry a previously available 5 ms stream");
        fifo.Clear();fifo.Write(new float[35*96]);
        var normal=new MonitorReader(fifo);
        normal.Configure(10,15,false);
        fifo.Write(packet);
        normal.Fill(buffer,0);
        for(int t=10;t<=120010;t+=10)
        {
            fifo.Write(packet);
            normal.Fill(buffer.AsSpan(0,t<=15000?25*96:30*96),t);
        }
        check(normal.ReopenMs==0&&fifo.PlaybackMs==10,"device minimum prevents repeated unsupported low latency requests");
    }

    // Optional smoke check uses silence only. No mixer, endpoints or routing changes.
    public static void Monitor()
    {
        var dev=Snapshot.Scan().Devices.First(d=>d.Default&&!d.Input&&!d.Virtual);
        var silence=new float[960];
        foreach(int ms in new[]{5,10,15,20,30})
        {
            using var port=AudioPort.Open("p:"+dev.Id,ms);
            var watch=Stopwatch.StartNew();
            int initial=port.Buffer.Status.PlaybackMs;
            int recovered=-1;
            for(int i=0;i<(ms==15?2100:450);i++)
            {
                if(i==350)for(int packet=0;packet<9;packet++)port.Buffer.Write(silence);
                if(i==360)recovered=port.Buffer.BufferedMs;
                port.Buffer.Write(silence);
                long wait=(i+1)*10-watch.ElapsedMilliseconds;
                if(wait>0)Thread.Sleep((int)wait);
            }
            Console.WriteLine($"{dev.Name}: request={ms}, initial={initial}, current={port.Buffer.Status.PlaybackMs}, reopen={port.RequestedRestart}, queue={port.Buffer.BufferedMs}, 100ms after burst={recovered}");
            if(port.Stopped || port.Buffer.BufferedMs>=100 || recovered>=80)throw new Exception("Playback callback not draining");
        }
    }
}
