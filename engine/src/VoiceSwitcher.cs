namespace FDMixer;

// Owned by the input's DSP worker. Only construction runs on the pool.
// One active bank and at most one loading or fading bank per input.
internal sealed class VoiceSwitcher:IDisposable
{
    internal sealed class Bank:IDisposable
    {
        const int Mask=4095;
        readonly float[][] samples=[new float[480],new float[480]];
        readonly float[][] history=[new float[Mask+1],new float[Mask+1]];
        readonly IVoiceFilter[] filters;
        int cursor;
        public readonly string Mode;
        public int Delay=>filters[0].Delay;
        public long Runs=>filters.Sum(x=>x.Runs);
        public Bank(string mode,bool mono){
            Mode=mode;
            IVoiceFilter Create()=>mode switch{
                "performance"=>new RNNoise(),
                "quality"=>new DeepFilter(),
                _=>throw new InvalidDataException("未知降噪模式")
            };
            var left=Create();
            try{filters=mono?[left]:[left,Create()];}
            catch{left.Dispose();throw;}
        }
        public void Push(float[][] input,float strength){
            for(int ch=0;ch<filters.Length;ch++){
                var block=samples[ch];
                input[ch].CopyTo(block,0);
                filters[ch].Process(block,strength);
                for(int i=0;i<480;i++)history[ch][(cursor+i)&Mask]=block[i];
            }
            cursor=(cursor+480)&Mask;
        }
        public void Copy(float[][] output){
            samples[0].CopyTo(output[0],0);
            samples[filters.Length-1].CopyTo(output[1],0);
        }
        public float At(int ch,int index,float extra){
            int whole=(int)extra;
            int p=cursor-480+index-whole;
            var h=history[filters.Length==1?0:ch];
            return h[p&Mask]+(h[(p-1)&Mask]-h[p&Mask])*(extra-whole);
        }
        public void Dispose(){foreach(var f in filters)f.Dispose();}
    }
    static readonly SemaphoreSlim slots=new(2);
    readonly bool mono;
    readonly Func<string,bool,Bank> create;
    Bank active;
    Bank? incoming;
    Task<Bank>? load;
    string requested,failed="";
    int phase,generation,loaderGeneration;
    public string? Error{get;private set;}
    public double DelayMs{get;private set;}
    internal string Active=>active.Mode;
    internal bool NeedsTick(string mode)=>mode!=requested||load!=null||incoming!=null;
    internal long Runs=>active.Runs;
    public VoiceSwitcher(string mode,bool mono,Func<string,bool,Bank>? factory=null){
        this.mono=mono;
        create=factory??((m,one)=>new Bank(m,one));
        active=Open(mode);
        requested=mode;
        DelayMs=active.Delay/48d;
    }
    Bank Open(string mode){
        slots.Wait();
        try{return create(mode,mono);}
        finally{slots.Release();}
    }
    void Fail(Exception ex){
        failed=requested;
        Error="降噪切档失败，仍在使用"+(active.Mode switch{"quality"=>"质量",_=>"性能"})+"档，请重新选档 · "+ex.GetBaseException().Message;
        incoming?.Dispose();incoming=null;
    }
    public void Process(float[][] input,string mode,float strength){
        if(requested!=mode){
            requested=mode;generation++;Error=null;failed="";
            incoming?.Dispose();incoming=null;
        }
        if(load is {IsCompleted:true} task){
            load=null;
            try{
                var ready=task.GetAwaiter().GetResult();
                if(loaderGeneration==generation){incoming=ready;phase=0;}
                else ready.Dispose();
            }catch(Exception ex){if(loaderGeneration==generation)Fail(ex);}
        }
        if(active.Mode!=requested&&incoming==null&&load==null&&failed!=requested){
            loaderGeneration=generation;
            string target=requested;
            load=Task.Run(()=>Open(target));
        }
        active.Push(input,strength);
        DelayMs=active.Delay/48d;
        if(incoming!=null){
            try{incoming.Push(input,strength);}
            catch(Exception ex){Fail(ex);}
        }
        if(incoming==null||phase++<6){active.Copy(input);return;}
        // Bring both timelines to the slower delay, crossfade, then recover
        // the new delay. A bounded read-rate change keeps both cursors forward.
        int a=active.Delay,b=incoming.Delay,common=Math.Max(a,b);
        const int Ramp=24*480,Fade=4*480;
        int lead=a<b?Ramp:0;
        int tail=b<a?Ramp:0;
        int start=(phase-7)*480;
        for(int i=0;i<480;i++){
            int n=start+i+1;
            float oldExtra=(common-a)*Math.Min(1f,n/(float)Ramp);
            float newExtra=(common-b)*Math.Clamp(1f-(n-lead-Fade)/(float)Ramp,0f,1f);
            float f=Math.Clamp((n-lead)/(float)Fade,0,1);
            f=f*f*(3-2*f);
            for(int c=0;c<2;c++)
                input[c][i]=active.At(c,i,oldExtra)*(1-f)+incoming.At(c,i,newExtra)*f;
            if(i==479)DelayMs=((a+oldExtra)*(1-f)+(b+newExtra)*f)/48d;
        }
        if(start+480>=lead+Fade+tail){
            active.Dispose();active=incoming;incoming=null;
        }
    }
    public void Dispose(){
        active.Dispose();incoming?.Dispose();
        if(load!=null)_=load.ContinueWith(t=>{
            if(t.IsCompletedSuccessfully)t.Result.Dispose();
            else _=t.Exception;
        },TaskScheduler.Default);
    }
}
