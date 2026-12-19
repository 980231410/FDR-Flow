using FDMixer;

internal static class ContinuityCheck
{
    public static void Run(Action<bool,string> check){
        foreach(int ms in new[]{1,3,4,10,11,30,31,100}){
            foreach(int kind in new[]{0,1,2,3}){
                var stats=new AudioBlockStatus();
                int left=ms*48;
                long seq=0;
                while(left>0){
                    var a=new float[960];
                    int hole=left%480==0?480:left%480,n=960-hole*2;
                    for(int i=0;i<n;i+=2){
                        a[i]=kind switch{0=>.4f,1=>.4f*MathF.Sin(i*MathF.PI/48),2=>i==n-2?.9f:0,_=>.3f*MathF.Cos(i*MathF.PI/72)};
                        a[i+1]=-a[i];
                    }
                    int real=n/2;

                    stats.Count(++seq,real,true);
                    for(int j=0;j<960;j+=2)
                        if(!float.IsFinite(a[j])||a[j]!=-a[j+1]||Math.Abs(a[j])>.91f||j>=n&&a[j]!=0)
                            throw new Exception("stereo guard");
                    left-=hole;
                }
                var value=stats.Value;
                if(value.Missing!=48*ms||value.Missing+value.Real!=480*seq||value.Silence!=value.Missing)
                    throw new Exception("gap accounting");
            }
            check(true,$"gap={ms} ms, no invented samples");
        }
        {
            using var local=new AudioBridge();
            using var host=new AudioBridge(local.Name);
            var tx=host.Rings[0];var rx=local.Rings[0];
            rx.SetQueue(10);
            var data=Enumerable.Repeat(.25f,960).ToArray();
            var tmp=new float[960];
            tx.Write(data);tx.Write(data);tx.Write(data.AsSpan(0,864));
            rx.Pull(tmp);Array.Clear(tmp);rx.Pull(tmp);Array.Clear(tmp);
            int real=rx.Pull(tmp);
            check(real==864&&tmp[864]==0,
                $"mapped application partial read, preserve raw count");
            Array.Clear(tmp);
            check(rx.Pull(tmp)==0&&tmp.All(x=>x==0),"no replay across empty reads");
            rx.Clear();
            check(rx.Pull(tmp)==0&&!rx.InputReady&&tmp.All(x=>x==0),"clear invalidates history before prefill");
        }
        var app=new AudioRing();var aOut=new AudioRing();var bOut=new AudioRing();var cOut=new AudioRing();
        var state=new MixerState();var s=state.Speakers[0];
        state.Mixes[2].Enabled=true;
        s.Sends["personal"]=new(){Left=50};s.Sends["stream"]=new(){Right=25};s.Sends[state.Mixes[2].Id]=new();
        using var mixer=new Mixer(true);
        var graph=new Wiring([new(0,app)],[new(0,aOut),new(1,bOut),new(2,cOut)],[]);
        var pcm=Enumerable.Repeat(.4f,960).ToArray();
        var sample=new float[960];
        for(int k=0;k<60;k++){
            app.Write(pcm);mixer.Tick(state,graph);
            Array.Clear(sample);aOut.Drain(sample);
            if(sample[0]!=.2f||sample[1]!=.4f)throw new Exception("personal balance");
            Array.Clear(sample);bOut.Drain(sample);
            if(sample[0]!=.4f||sample[1]!=.1f)throw new Exception("stream balance");
        }
        check(mixer.Stats(0).Real==60*480&&cOut.DroppedSamples>0,"one input read, three sends, saturated third sink");
        s.Sends["personal"].Volume=0;
        app.Write(pcm);mixer.Tick(state,graph);
        Array.Clear(sample);aOut.Drain(sample);
        check(sample.All(x=>x==0)&&bOut.Drain(sample)==960&&sample[0]==.4f,"single cell mute leaves other sends alive");
        s.Volume=0;app.Write(pcm);mixer.Tick(state,graph);
        Array.Clear(sample);bOut.Drain(sample);
        check(sample.All(x=>x==0)&&mixer.Stats(0).Muted==480,"user mute never counted as a missing input");
    }
}
