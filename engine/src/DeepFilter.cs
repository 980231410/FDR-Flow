using Microsoft.ML.OnnxRuntime;
using System.IO.Compression;
using System.Runtime.InteropServices;

namespace FDMixer;

// One shared CPU session, two banks of pinned recurrent tensors per independent audio channel.
internal sealed class DeepFilter : IVoiceFilter
{
    const int Hop=512;
    // All calls are 480 samples. Every 512-sample hop boundary therefore
    // has at least gcd(480,512) samples available in its final input block.
    const int Advance=32;
    internal const int DelaySamples=Hop*4-Advance;
    static readonly string Root=Path.Combine(AppFiles.Root,"Models");
    static readonly object modelLock=new();
    static InferenceSession? loaded;
    static InferenceSession Shared()
    {
        lock(modelLock)
        {
            if(loaded!=null)return loaded;
            using var opts=new SessionOptions { IntraOpNumThreads=1, InterOpNumThreads=1 };
            return loaded=new InferenceSession(Path.Combine(Root,"denoiser_model.onnx"),opts);
        }
    }
    public static readonly Lazy<Task> Warmup=new(()=>Task.Run(Shared));
    readonly InferenceSession model;
    public int Delay=>dry.Length;
    public int Step=>Hop;
    public long Runs{get;private set;}
    readonly RunOptions options=new();
    readonly string[] names, outputs;
    OrtValue[] src, dst;
    readonly float[] dry;
    int pos, cursor;

    static (long[] Shape,float[] Values)[]? template;
    static (long[] Shape,float[] Values)[] LoadTemplate()
    {
        var model=Shared();
        var names=model.InputNames.ToArray();
        var result=new (long[],float[])[names.Length];
        using var archive=ZipFile.OpenRead(Path.Combine(Root,"initial_states.npz"));
        for(int i=0;i<names.Length;i++)
        {
            var shape=model.InputMetadata[names[i]].Dimensions.Select(d=>(long)d).ToArray();
            int size=(int)shape.Aggregate(1L,(x,y)=>x*y);
            var initial=new float[size];
            if(i>0)
            {
                using var data=archive.GetEntry(names[i]+".npy")!.Open();
                // The supplied NPZ contains C-contiguous little-endian float32 NPY v1 entries.
                using var reader=new BinaryReader(data);
                if(reader.ReadBytes(8)[6]!=1) throw new InvalidDataException("不支持的模型状态版本");
                reader.ReadBytes(reader.ReadUInt16());
                data.ReadExactly(MemoryMarshal.AsBytes(initial.AsSpan()));
            }
            result[i]=(shape,initial);
        }
        return result;
    }
    internal static long Inferences;
    public DeepFilter()
    {
        model=Shared();
        dry=new float[DelaySamples];
        names=model.InputNames.ToArray();
        outputs=model.OutputNames.ToArray();
        src=new OrtValue[names.Length];
        dst=new OrtValue[names.Length];
        try
        {
            (long[] Shape,float[] Values)[] initial;
            lock(modelLock)initial=template??=LoadTemplate();
            for(int i=0;i<initial.Length;i++)
            {
                var (shape,values)=initial[i];
                src[i]=OrtValue.CreateTensorValueFromMemory((float[])values.Clone(),shape);
                dst[i]=OrtValue.CreateTensorValueFromMemory(new float[values.Length],shape);
            }
        }
        catch {Dispose();throw;}
    }

    // Adapt 480-sample WebRTC frames to the 512-sample STFT hop, preserving the neural state.
    public void Process(Span<float> block, float mix)
    {
        if(block.Length!=480)throw new ArgumentException("Expected one 10 ms frame",nameof(block));
        var frame=src[0].GetTensorMutableDataAsSpan<float>();
        var wet=dst[0].GetTensorDataAsSpan<float>();
        // Read the first part of the last model output before Run overwrites it.
        // The next hop is complete before any of its first 32 samples are needed.
        int take=Math.Min(block.Length,Hop-pos);
        block[..take].CopyTo(frame[pos..]);
        int prior=take==Hop-pos?take-Advance:take;
        Blend(block[..prior],wet.Slice(pos+Advance,prior),mix);
        pos+=take;
        if(pos<Hop)return;
        Runs++;
        Interlocked.Increment(ref Inferences);
        model.Run(options,names,src,outputs,dst);
        for(int j=1;j<names.Length;j++) (src[j],dst[j])=(dst[j],src[j]);
        block[take..].CopyTo(frame);
        pos=block.Length-take;
        Blend(block[prior..],wet,mix);
    }

    void Blend(Span<float> block,ReadOnlySpan<float> wet,float mix)
    {
        for(int i=0;i<block.Length;i++)
        {
            float x=block[i];
            block[i]=wet[i]*mix+dry[cursor]*(1-mix);
            dry[cursor]=x;
            if(++cursor==dry.Length)cursor=0;
        }
    }
    public void Dispose()
    {
        foreach(var item in src) item?.Dispose();
        foreach(var item in dst) item?.Dispose();
        options.Dispose();
    }
}
