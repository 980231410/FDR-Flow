using System.Diagnostics;
using SoundFlow.Extensions.WebRtc.Apm;
namespace FDMixer;

internal sealed class Biquad
{
    double b0,b1,b2,a1,a2,z1,z2;
    Band? last;
    public void Clear()=>z1=z2=0;
    public void Process(Span<float> samples,Band band)
    {
        if(band!=last)
        {
            var a=Math.Pow(10,band.Gain/40);
            var w=2*Math.PI*band.Freq/48000;
            var alpha=Math.Sin(w)/(2*band.Q);
            var a0=1+alpha/a;
            b0=(1+alpha*a)/a0;
            b1=a1=-2*Math.Cos(w)/a0;
            b2=(1-alpha*a)/a0;
            a2=(1-alpha/a)/a0;
            last=band;
        }
        foreach(ref var sample in samples)
        {
            double y=b0*sample+z1;
            z1=b1*sample-a1*y+z2;
            z2=b2*sample-a2*y;
            sample=(float)y;
        }
    }
}

internal sealed class Expander
{
    double noise=-52, gain=1;
    public void Reset(){noise=-52;gain=1;Threshold=-36;}
    public int Threshold {get; private set;}=-36;
    public void Process(float[] l,float[] r,Speaker s)
    {
        if(!s.Gate&&!s.Auto){gain=1;Threshold=s.Threshold;return;}
        double power=0;
        for(int i=0;i<l.Length;i++) power+=l[i]*l[i]+r[i]*r[i];
        var level=10*Math.Log10(Math.Max(1e-10,power/(2*l.Length)));
        if(level > -90) noise+=(level-noise)*(level<noise ? .075 : .0015);
        Threshold=s.Auto ? Math.Clamp((int)Math.Round(noise+10),-60,-10) : s.Threshold;
        if(!s.Gate) { gain=1; return; }
        var target=Math.Pow(10,Math.Clamp(2*(level-Threshold),-65,0)/20);
        var slew=target>gain ? .007 : .00026;
        for(int i=0;i<l.Length;i++)
        {
            gain+=(target-gain)*slew;
            l[i]*=(float)gain;
            r[i]*=(float)gain;
        }
    }
}

// Wall-clock costs of this row only. A disabled stage contributes zero.
internal readonly record struct EffectTimes(double Web,double Denoise,double Eq,double Gate)
{
    public double Total()=>Web+Denoise+Eq+Gate;
}

internal sealed class Processor : IDisposable
{
    AudioProcessingModule? web;
    StreamConfig? stereo,mono;
    readonly float[][] signal=[new float[480],new float[480]], far=[new float[480]];
    static Biquad[] Bank()=>Enumerable.Range(0,20).Select(_=>new Biquad()).ToArray();
    Biquad[] filters=Bank(),spare=Bank();
    readonly float[] transition=new float[240];
    readonly Band[] previous=new Band[10];
    bool equalizing;
    public static bool Enabled(Speaker s)=>s.Fx&&(s.Eq||s.PhysicalMic&&(s.Ai||s.Gate||s.Echo));
    public bool Equalizing=>equalizing;
    public void ResetSimple(){ClearEq();expander.Reset();}
    public void ClearEq()
    {
        if(!equalizing)return;
        foreach(var f in filters)f.Clear();
        equalizing=false;
    }
    void Equalize(Speaker s)
    {
        int changes=0;
        if(equalizing&&s.Eq)
            for(int k=0;k<10;k++)if(s.Bands[k]!=previous[k])changes++;
        bool fade=s.Eq!=equalizing||changes>1;
        if(fade&&s.Eq)
        {
            (filters,spare)=(spare,filters);
            foreach(var f in filters)f.Clear();
        }
        for(int ch=0;ch<2;ch++)
        {
            var audio=signal[ch];
            if(fade)
            {
                audio.AsSpan(0,transition.Length).CopyTo(transition);
                if(equalizing)
                {
                    var old=s.Eq?spare:filters;
                    for(int k=0;k<10;k++)old[ch*10+k].Process(transition,previous[k]);
                }
            }
            if(s.Eq)for(int k=0;k<10;k++)filters[ch*10+k].Process(audio,s.Bands[k]);
            if(fade)for(int j=0;j<transition.Length;j++)
                audio[j]=transition[j]+(audio[j]-transition[j])*((j+1f)/transition.Length);
        }
        if(!s.Eq)ClearEq();
        else {s.Bands.CopyTo(previous,0);equalizing=true;}
    }
    readonly Expander expander=new();
    VoiceSwitcher? df;
    public string? ModelError=>df?.Error;
    public bool Switching(Speaker s)=>df?.NeedsTick(s.DenoiseMode)==true;
    public double DelayMs=>df?.DelayMs??0;
    bool highPass,echo;
    public int Threshold=>expander.Threshold;
    static void Check(ApmError e)
    {
        if((int)e<0) throw new InvalidOperationException("WebRTC "+e);
    }
    static readonly Lazy<IntPtr> apmLibrary=new(()=>System.Runtime.InteropServices.NativeLibrary.Load(
        Path.Combine(AppFiles.Root,"Effects","webrtc-apm.dll")));
    void FrontEnd(bool hp,bool aec,float[] reference,int playbackMs)
    {
        if(!hp&&!aec)
        {
            if(web!=null){web.Dispose();web=null;}
            return;
        }
        if(web==null||highPass!=hp||echo!=aec)
        {
            _=apmLibrary.Value;
            web??=new();stereo??=new(48000,2);mono??=new(48000,1);
            using var config=new ApmConfig();
            config.SetPipeline(48000,true,true,default);
            config.SetHighPassFilter(hp);
            config.SetEchoCanceller(aec,false);
            config.SetNoiseSuppression(false,default);
            config.SetGainController1(false,default,3,0,false);
            config.SetGainController2(false);
            Check(web.ApplyConfig(config));
            Check(web.Initialize());
            highPass=hp;echo=aec;
        }
        if(aec)
        {
            for(int i=0;i<480;i++)far[0][i]=(reference[2*i]+reference[2*i+1])*.5f;
            Check(web.ProcessReverseStream(far,mono!,mono!,far));
            web.SetStreamDelayMs(10+playbackMs);
        }
        Check(web.ProcessStream(signal,stereo!,stereo!,signal));
    }
    internal void PrepareModel(string mode,bool mono=false)=>df??=new VoiceSwitcher(mode,mono);
    public EffectTimes Process(float[] samples,float[] reference,Speaker s,int playbackMs=0)
    {
        if(!s.Fx||(!Enabled(s)&&!equalizing))
        {
            ClearEq();
            if(df!=null)ResetDenoiser();
            if(web!=null){web.Dispose();web=null;}
            return default;
        }
        for(int i=0;i<480;i++)
        {
            signal[0][i]=samples[2*i];signal[1][i]=samples[2*i+1];
        }
        long start=Stopwatch.GetTimestamp();
        FrontEnd(s.PhysicalMic&&s.Ai,s.PhysicalMic&&s.Echo,reference,playbackMs);
        long front=Stopwatch.GetTimestamp();
        if(s.PhysicalMic && s.Ai && s.Strength>0)
        {
            PrepareModel(s.DenoiseMode);
            df!.Process(signal,s.DenoiseMode,s.Strength/100f);
        }
        else if(df!=null) ResetDenoiser();
        long denoised=Stopwatch.GetTimestamp();
        if(s.Eq||equalizing)Equalize(s);
        long equalized=Stopwatch.GetTimestamp();
        if(s.PhysicalMic)expander.Process(signal[0],signal[1],s);
        long gated=Stopwatch.GetTimestamp();
        for(int i=0;i<480;i++)
        {
            samples[2*i]=signal[0][i];
            samples[2*i+1]=signal[1][i];
        }
        static double Ms(long a,long b)=>(b-a)*(1000.0/Stopwatch.Frequency);
        return new(web!=null?Ms(start,front):0,df!=null?Ms(front,denoised):0,
            s.Eq?Ms(denoised,equalized):0,s.PhysicalMic&&s.Gate?Ms(equalized,gated):0);
    }
    void ResetDenoiser()
    {
        df?.Dispose();
        df=null;
    }
    public void Dispose()
    {
        ResetDenoiser();web?.Dispose();stereo?.Dispose();mono?.Dispose();
    }
}
