using System.Runtime.InteropServices;
namespace FDMixer;

// All adapters receive exactly one normalized mono 48 kHz tick, in place.
// Delay includes any block alignment; recurrent state belongs to one channel.
internal interface IVoiceFilter:IDisposable
{
    int Delay{get;}
    int Step{get;}
    long Runs{get;}
    void Process(Span<float> block,float mix);
}

internal sealed unsafe class RNNoise:IVoiceFilter
{
    [DllImport("rnnoise.dll",CallingConvention=CallingConvention.Cdecl)]static extern int rnnoise_get_frame_size();
    [DllImport("rnnoise.dll",CallingConvention=CallingConvention.Cdecl)]static extern nint rnnoise_create(nint model);
    [DllImport("rnnoise.dll",CallingConvention=CallingConvention.Cdecl)]static extern void rnnoise_destroy(nint state);
    [DllImport("rnnoise.dll",CallingConvention=CallingConvention.Cdecl)]static extern float rnnoise_process_frame(nint state,float* output,float* input);
    static RNNoise(){
        NativeLibrary.SetDllImportResolver(typeof(RNNoise).Assembly,(name,_,_)=>name=="rnnoise.dll"?library:0);
    }
    static nint library;
    static readonly object gate=new();
    nint handle;
    readonly float[] input=new float[480],wet=new float[480],dry=new float[960];
    int cursor;
    public int Delay=>dry.Length;
    public int Step=>480;
    public long Runs{get;private set;}
    public RNNoise(){
        lock(gate){
            if(library==0){
                library=NativeLibrary.Load(Path.Combine(AppFiles.Root,"Effects","rnnoise.dll"));
            }
        }
        if(rnnoise_get_frame_size()!=Step)throw new InvalidDataException("RNNoise 48k frame");
        handle=rnnoise_create(0);
        if(handle==0)throw new InvalidOperationException("RNNoise state");
    }
    public void Process(Span<float> block,float mix){
        if(block.Length!=Step||handle==0)throw new InvalidOperationException("RNNoise frame");
        for(int i=0;i<Step;i++)input[i]=block[i]*32768f;
        fixed(float* src=input,dst=wet)rnnoise_process_frame(handle,dst,src);
        Runs++;
        for(int i=0;i<Step;i++){
            float x=block[i];
            block[i]=wet[i]*(mix/32768f)+dry[cursor]*(1-mix);
            dry[cursor]=x;
            if(++cursor==Delay)cursor=0;
        }
    }
    public void Dispose(){if(handle!=0){rnnoise_destroy(handle);handle=0;}}
}
