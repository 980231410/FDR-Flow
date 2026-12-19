namespace FDMixer;

internal enum BlockState { Disconnected, Prefill, Valid, Muted, Short, Late, Fault }
internal readonly record struct BlockStats(BlockState State,long Sequence,long Real,long Missing,long Silence,long RateDelta,long Muted,long Late);
// Single writer on the mix clock. Published with the latency seqlock.
internal struct AudioBlockStatus
{
    public BlockStats Value;
    public void Count(long sequence,int frames,bool ready,int delta=0)
    {
        int missing=ready?480-frames:0;
        var state=!ready?BlockState.Prefill:missing==0?BlockState.Valid:BlockState.Short;
        Value=new(state,sequence,Value.Real+frames,Value.Missing+missing,
            Value.Silence+missing,Value.RateDelta+delta,Value.Muted,Value.Late);
    }
    public void Mark(long sequence,BlockState state)=>Value=Value with{State=state,Sequence=sequence,
        Muted=Value.Muted+(state==BlockState.Muted?480:0),Late=Value.Late+(state==BlockState.Late?1:0)};
}
