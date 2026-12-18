using FDMixer;
using System.Diagnostics;
using System.Runtime.InteropServices;

internal static class VoiceCheck
{
    // Repeatable 48 kHz mono reference with two seconds of room tone at each end.
    public static void Run(string path,string mode="quality")
    {
        var voice=MemoryMarshal.Cast<byte,float>(File.ReadAllBytes(path)).ToArray();
        if(voice.Length<96000)throw new ArgumentException("需要至少两秒的 48 kHz 单声道语音样本");
        int pad=96000, n=voice.Length/480*480;
        float[] clean=new float[n+pad*2], noisy=new float[clean.Length], output=new float[clean.Length];
        var rng=new Random(2026);
        float air=0;
        for(int i=0;i<clean.Length;i++)
        {
            if(i>=pad&&i<pad+n)clean[i]=voice[i-pad]*.64f;
            air=.9f*air+.006f*(float)rng.NextGaussian();
            noisy[i]=clean[i]+air+.008f*MathF.Sin(2*MathF.PI*120*i/48000);
            if(i%18240<144)noisy[i]+=.045f*(float)(rng.NextDouble()*2-1);
        }
        var block=new float[480];
        var watch=new Stopwatch();
        using IVoiceFilter denoise=mode switch{
            "performance"=>new RNNoise(),
            "quality"=>new DeepFilter(),_=>throw new ArgumentException(mode)};
        int expected=denoise.Delay;
        using var process=Process.GetCurrentProcess();
        var startCpu=process.TotalProcessorTime;
        for(int i=0;i<noisy.Length;i+=480)
        {
            Array.Copy(noisy,i,block,0,480);
            watch.Start();
            denoise.Process(block,.70f);
            watch.Stop();
            block.CopyTo(output,i);
        }
        var cpu=process.TotalProcessorTime-startCpu;
        Console.WriteLine($"{mode} audio={noisy.Length/48000.0:F3}s cpu={cpu.TotalMilliseconds:F3}ms core={cpu.TotalSeconds*4800000/noisy.Length:F3}%");
        double Dot(float[] a,int start,float[] b,int offset,int count)
        {
            double sum=0;
            for(int i=0;i<count;i++)sum+=a[start+i]*b[offset+i];
            return sum;
        }
        int shift=Enumerable.Range(0,3000).MaxBy(d=>Dot(clean,pad+48000,output,pad+48000+d,48000));
        var folder=Environment.GetEnvironmentVariable("FD_VOICE_EXPORT");
        if(!string.IsNullOrEmpty(folder))
        {
            File.WriteAllBytes(Path.Combine(folder,"noisy.pcm"),MemoryMarshal.AsBytes(noisy.AsSpan()));
            File.WriteAllBytes(Path.Combine(folder,$"filtered-{expected}.pcm"),MemoryMarshal.AsBytes(output.AsSpan(shift)));
        }
        double inNoise=Dot(noisy,48000,noisy,48000,42000);
        double outNoise=Dot(output,48000+shift,output,48000+shift,42000);
        double voiceGain=Dot(clean,pad,output,pad+shift,n)/Dot(clean,pad,clean,pad,n);
        Console.WriteLine($"delay {shift} samples ({shift/48.0:F2} ms), noise reduction {10*Math.Log10(inNoise/outNoise):F2} dB, speech projection {20*Math.Log10(Math.Abs(voiceGain)):F2} dB, CPU wall time {watch.Elapsed.TotalMilliseconds*480/output.Length:F3} ms per 10 ms");
        if(Math.Abs(shift-expected)>10 || !double.IsFinite(voiceGain) || voiceGain<.15 || outNoise>=inNoise)throw new Exception("Speech test failed");
    }
    static double NextGaussian(this Random rng)=>Math.Sqrt(-2*Math.Log(1-rng.NextDouble()))*Math.Cos(2*Math.PI*rng.NextDouble());
}
