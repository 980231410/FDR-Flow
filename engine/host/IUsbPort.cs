using System.Text;
using System.Buffers.Binary;
namespace FDMixer;

internal interface IUsbPort:IDisposable
{
    string BusId{get;}
    int Port{get;}
    ISampleBuffer? Ring{get;set;}
    Task Lifetime{get;}
    bool Connected{get;}
    bool Streaming{get;}
    string Failure{get;}
    int Outstanding{get;}
    int HighWater{get;}
    void Attach(NativeMapping? map)=>throw new NotSupportedException();
    void Start();
    void Report();
}

// Generated once per connection. No native copy of descriptor constants.
internal sealed class UsbIdentity
{
    internal readonly byte[][] strings;
    internal readonly byte[] device,config;
    internal readonly string BusId,Product;
    readonly int number;
    readonly bool input;
    public static string Model(int i)=>"FD Mixer "+(i+1).ToString("00");
    public UsbIdentity(int index,string name)
    {
        if(index is <0 or >=13)throw new ArgumentOutOfRangeException(nameof(index));
        input=index>=8;number=index+1;
        BusId="7-"+Convert.ToHexString(System.Security.Cryptography.RandomNumberGenerator.GetBytes(10));
        Product=Model(index)+" "+name;
        strings=[[4,3,9,4],StringDescriptor("FD Mixer"),StringDescriptor(Product),StringDescriptor($"FDMIXER-{number:D2}"),StringDescriptor(name)];
        device=[18,1,0x10,1,0,0,0,64,0xff,0xff,(byte)number,0xfd,0,1,1,2,3,1];
        // AC header, two terminals, AS idle + active alternates, stereo 16-bit 48 kHz.
        config=[
            9,2,0,0,2,1,0,0x80,25,
            9,4,0,0,0,1,1,0,0,
            9,0x24,1,0,1,30,0,1,1,
            12,0x24,2,1,1,(byte)(input?2:1),0,2,3,0,0,(byte)(input?4:0),
            9,0x24,3,2,1,(byte)(input?1:3),0,1,(byte)(input?0:4),
            9,4,1,0,0,1,2,0,0,
            9,4,1,1,1,1,2,0,0,
            7,0x24,1,(byte)(input?2:1),1,1,0,
            11,0x24,2,1,2,2,16,1,0x80,0xbb,0,
            9,5,(byte)(input?0x81:1),(byte)(input?0x0d:9),192,0,1,0,0,
            7,0x25,1,0,0,0,0
        ];
        config[2]=(byte)config.Length;
    }
    static byte[] StringDescriptor(string value)
    {
        var b=Encoding.Unicode.GetBytes(value.Length>120?value[..120]:value);
        return [(byte)(b.Length+2),3,..b];
    }
    internal byte[] Info()
    {
        static void Put(byte[] b,int i,int v)=>BinaryPrimitives.WriteInt32BigEndian(b.AsSpan(i),v);
        byte[] info=new byte[320];
        Put(info,0,0x01110003);
        Encoding.ASCII.GetBytes("/sys/devices/fdmixer/"+BusId).CopyTo(info,8);
        Encoding.ASCII.GetBytes(BusId).CopyTo(info,264);
        Put(info,296,7);Put(info,300,number);Put(info,304,2);
        info[308]=info[309]=255;info[310]=0xfd;info[311]=(byte)number;info[312]=1;
        info[317]=1;info[318]=1;info[319]=2;
        return info;
    }
    internal byte[] Packed()
    {
        using var data=new MemoryStream();
        using var w=new BinaryWriter(data);
        w.Write(Info());
        foreach(var part in new[]{device,config}.Concat(strings)){
            w.Write(checked((ushort)part.Length));w.Write(part);
        }
        return data.ToArray();
    }
}
