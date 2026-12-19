using FDMixer;

internal static class RecoveryCheck
{
    internal static void Run(Action<bool,string> check)
    {
        using var reader=new StreamReader(typeof(RecoveryCheck).Assembly.GetManifestResourceStream("recovery.csv")!);
        var q=new QueueRecovery();
        var ring=new float[24000];
        var block=new float[7680];
        for(int i=0;i<ring.Length;i+=2){ring[i]=.25f;ring[i+1]=-.25f;}
        while(reader.ReadLine() is {} line){
            if(line.StartsWith('#'))continue;
            int[] t=line.Split(',').Select(int.Parse).ToArray();
            if(t[0]!=0)q=default;
            int n=q.Take(t[2],t[3],t[4],t[1],capacity:t[5]);
            if(n!=t[6]||q.TargetMs!=t[7]||q.Phase!=t[8])throw new Exception(line);
            if(n==0)continue;
            Array.Clear(block);
            int used=n+q.Mix(ring.AsSpan(0,t[5]),t[5]-2,t[2],block.AsSpan(0,n));
            if(used>t[2]||used<0||(used&1)!=0)throw new Exception(line);
            for(int i=0;i<n;i+=2)if(block[i]<=0||block[i]!=-block[i+1])throw new Exception(line);
        }
        check(true,"shared Rust and managed recovery vectors, wrap and capacity");
        int trials=0;
        foreach(int mode in new[]{-10,-20,-30,10,20,30,40})
        foreach(int size in new[]{96,480,960,1920})
        foreach(int gap in new[]{10,20,30,40,60,100,150,250,300})
        foreach(int refill in new[]{0,1,2}){
            q=default;
            int cap=(trials++%2==0?7680:24000);
            int remain=Math.Abs(mode)*96+size;
            for(int k=0;k<=gap*96/size+3;k++){
                if(k==gap*96/size+1)remain=Math.Min(cap,remain+size+(refill==1?gap*96:refill*size/2));
                if(k>gap*96/size+1)remain=Math.Min(cap,remain+size);
                int n=q.Take(remain,size,mode,k*size/96,capacity:cap);
                if(n!=Math.Min(remain,size))throw new Exception($"added silence {mode} {gap} {k}");
                Array.Clear(block);
                if(n>0)remain-=n+q.Mix(ring.AsSpan(0,cap),cap-2,remain,block.AsSpan(0,n));
                q.Smooth(block.AsSpan(0,size),n);
                if(remain<0||remain>cap||(remain&1)!=0)throw new Exception("cursor");
                for(int i=0;i<size;i+=2)if(block[i]!=-block[i+1]||!float.IsFinite(block[i]))throw new Exception("phase");
            }
        }
        check(trials==756,"756 recovery combinations with no added wait");
        foreach(int sign in new[]{-1,1}){
            q=default;
            int count=1920;
            for(int tick=0;tick<180000;tick++){
                count+=960+(tick%50==49?sign*2:0);
                int n=q.Take(count,960,-20,tick*10);
                if(n!=960||count>6000)throw new Exception("drift or gap");
                Array.Clear(block,0,960);
                count-=n+q.Mix(ring,0,count,block.AsSpan(0,960));
                if(block[0]!=-block[1]||block[958]!=-block[959])throw new Exception("stereo");
            }
            check(count>=14*96&&count<=26*96,"30 simulated minutes clock drift "+sign);
        }
        var fifo=new AudioRing();
        fifo.SetQueue(10);
        var player=new MonitorReader(fifo);
        player.Configure(10,10,false);
        fifo.Write(ring.AsSpan(0,3840));player.Fill(block.AsSpan(0,2880),0);
        check(player.TryChange(20)&&player.Fill(block.AsSpan(0,2880),10)==1920&&player.ReopenMs==0&&block[960]>0,"live padding target without reopening");
        check(!player.TryChange(5),"lower hardware period requires negotiation");
        player.Configure(10,5,false);
        player.Fill(block.AsSpan(0,2880),20);
        check(player.TryChange(-10),"raise on negotiated 10 ms device");
        player.Fill(block.AsSpan(0,2880),30);
        check(player.TryChange(-5)&&player.Fill(block.AsSpan(0,2880),40)>0&&player.ReopenMs==0&&fifo.PlaybackMs==10,"reuse proven device floor on return to low");
    }
}
