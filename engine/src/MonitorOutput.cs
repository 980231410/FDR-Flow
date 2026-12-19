namespace FDMixer;
internal readonly record struct MonitorStats(int PlaybackMs,int PaddingSamples,long Underruns,long DroppedSamples,int LastReason,
    int PeriodFrames=0,int CapacityFrames=0,int AfterFrames=-1,int Error=0,int Restart=0);
internal interface IMonitorOutput:ISampleBuffer
{
    MonitorStats Status {get;}
}
