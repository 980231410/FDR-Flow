using System.Text.Json;
namespace FDMixer;

// An entire batch is validated against private copies before publication.
internal static class ParameterPatch
{
    static int Number(JsonElement v,int min=0,int max=100)
    {
        int n=v.GetInt32();
        return n>=min&&n<=max?n:throw new InvalidDataException("参数超出范围");
    }

    public static MixerState Apply(MixerState source,JsonElement edits)
    {
        if(edits.GetArrayLength() is <1 or >512)throw new InvalidDataException("参数数量无效");
        var copy=source.CopyRows();
        foreach(var edit in edits.EnumerateArray())
        {
            int i=Array.IndexOf(MixerState.Inputs,edit[0].GetString());
            if(i<0)throw new InvalidDataException("通道不存在");
            var original=source.Speakers[i];
            var s=copy.Speakers[i];
            if(s==original)s=copy.Speakers[i]=original.Copy();
            string bus=edit[1].GetString()??"";
            var key=edit[2].GetString();
            var value=edit[3];
            if(bus!="")
            {
                if(!s.Sends.TryGetValue(bus,out var level))throw new InvalidDataException("连接已删除");
                if(s.Sends==original.Sends)s.Sends=new(original.Sends);
                var send=s.Sends[bus]=level.Copy();
                switch(key)
                {
                    case "volume":send.Volume=Number(value);break;
                    case "left":send.Left=Number(value);break;
                    case "right":send.Right=Number(value);break;
                    case "mute":send.Mute=value.GetBoolean();break;
                    case "expanded":send.Expanded=value.GetBoolean();break;
                    default:throw new InvalidDataException("发送参数无效");
                }
                continue;
            }
            switch(key)
            {
                case "volume":s.Volume=Number(value);break;
                case "mute":s.Mute=value.GetBoolean();break;
                case "fx":s.Fx=value.GetBoolean();break;
                case "eq":s.Eq=value.GetBoolean();break;
                case "denoiseMode" when s.PhysicalMic:s.DenoiseMode=Speaker.Mode(value.GetString());break;
                case "ai":s.Ai=value.GetBoolean();break;
                case "gate":s.Gate=value.GetBoolean();break;
                case "auto":s.Auto=value.GetBoolean();break;
                case "echo" when s.Mic:s.Echo=value.GetBoolean();break;
                case "strength":s.Strength=Number(value);break;
                case "threshold":s.Threshold=Number(value,-60,-10);break;
                case "band":
                    int index=Number(value[0],0,9);
                    if(s.Bands==original.Bands)s.Bands=(Band[])s.Bands.Clone();
                    s.Bands[index]=value[1].Deserialize<Band>(StateStore.Json)??throw new InvalidDataException();
                    if(!MixerState.Valid(s.Bands))throw new InvalidDataException("无效的均衡器参数");
                    break;
                default:throw new InvalidDataException("通道参数无效");
            }
        }
        return copy;
    }
}
