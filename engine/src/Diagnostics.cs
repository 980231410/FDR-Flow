using System.Diagnostics;
using System.Text.Json;
namespace FDMixer;

internal static class Diagnostics
{
    // Offline DSP and enumeration only. No user audio, changes to Windows defaults or microphone activation.
    public static void Run()
    {

        var devices=Snapshot.Scan().Devices;
        var modelFile=Path.Combine(AppFiles.Root,"Models","denoiser_model.onnx");

        DeepFilter.Warmup.Value.Wait();
        using var mixer=new Mixer();
        var state=new MixerState();
        var feeds=Enumerable.Range(0,8).Select(i=>new Feed(i,new AudioRing())).ToArray();
        foreach(var row in state.Speakers)
        {
            row.Enabled=row.Fx=row.Eq=row.Ai=row.Gate=true;
            row.Device="synthetic";
            row.Sends["personal"]=new SendLevel{Volume=10};
        }
        var plan=new Wiring(feeds,[],[]);
        float[] frame=Enumerable.Range(0,960).Select(i=>(float)Math.Sin(.04*i)*.2f).ToArray();
        void Tick()
        {
            foreach(var feed in feeds)feed.Buffer.Write(frame);
            mixer.Tick(state,plan);
            if(mixer.Levels().Error is {} why)throw new InvalidOperationException(why);
        }
        for(int i=0;i<15;i++)Tick();
        var watch=Stopwatch.StartNew();
        for(int i=0;i<100;i++)Tick();
        watch.Stop();
        if(mixer.Levels().Peaks.Any(v=>!float.IsFinite(v)) || mixer.Levels().Peaks[8]<=0)
            throw new InvalidOperationException("音频自检未通过");
        var result=new {frontend="Slint",windowsEndpoints=devices.Length,modelBytes=new FileInfo(modelFile).Length,
          sampleRate=48000,channels=8,frames=100,elapsedMilliseconds=watch.ElapsedMilliseconds,status="ok"};
        File.WriteAllText(Path.Combine(StateStore.Folder,"diagnostics.json"),JsonSerializer.Serialize(result,StateStore.Json));
    }
}
