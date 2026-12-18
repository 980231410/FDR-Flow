using NAudio.CoreAudioApi;
using System.Runtime.InteropServices;
using System.Text.RegularExpressions;
namespace FDMixer;

public record Device(string Id,string Name,bool Input,bool Virtual,bool Default);
public record Session(uint Pid,string Name,string Device,string? Label=null,string Hint="",bool Audible=false,string? SessionPath=null,string? ApplicationId=null)
{
    public string RuleKey=>Key(Name,SessionPath,ApplicationId);
    internal static string Key(string exe,string? path,string? applicationId=null)
    {
        if(applicationId?.Contains('!')==true)return "pkg:"+applicationId.ToLowerInvariant();
        if(path!=null&&Path.IsPathFullyQualified(path)&&Path.GetFileName(path).Equals(exe,StringComparison.OrdinalIgnoreCase))
            return Path.GetFullPath(path).ToLowerInvariant();
        return exe.ToLowerInvariant();
    }
}
public record Snapshot(Device[] Devices,Session[] Apps)
{
    public static Device? SmartOutput(IEnumerable<Device> devices,string[] priority)
    {
        var choices=devices.Where(d=>!d.Input&&!d.Virtual).ToArray();
        return priority.Select(id=>choices.FirstOrDefault(d=>d.Id==id)).FirstOrDefault(d=>d!=null)
            ?? choices.FirstOrDefault(d=>d.Default) ?? choices.FirstOrDefault();
    }
    public static Snapshot Scan()
    {
        using var enumerator=new MMDeviceEnumerator();
        List<Device> devices=[];
        foreach(var flow in new[]{DataFlow.Render,DataFlow.Capture})
        {
            enumerator.TryGetDefaultAudioEndpoint(flow,Role.Multimedia,out var preferred);
            string? defaultId=preferred?.ID;
            preferred?.Dispose();
            foreach(var d in enumerator.EnumerateAudioEndPoints(flow,DeviceState.Active))
            using(d)
            {
                try
                {
                    string id=d.ID, name=d.FriendlyName;
                    var virt=IsVirtual(name+" "+d.DeviceFriendlyName);
                    devices.Add(new(id,name,flow==DataFlow.Capture,virt,id==defaultId));
                }
                catch(COMException) { /* endpoint removed */ }
            }
        }
        return new(devices.ToArray(),[]);
    }
    public static bool IsVirtual(string name) => Regex.IsMatch(name,
        @"Sonar|Virtual Audio|VB-Audio|Voicemeeter|CABLE[- ]|Scream \(WDM|FD Mixer|BlackHole|Steam Streaming|NVIDIA Broadcast|Elgato Wave Link|SteelSeries GG|Dante Via",
        RegexOptions.IgnoreCase);
}
