using FDMixer;
using System.Net.Sockets;
using System.Buffers.Binary;
using System.Diagnostics;

internal static class UsbTransportCheck
{
    static void Put(byte[] b,int i,int v)=>BinaryPrimitives.WriteInt32BigEndian(b.AsSpan(i),v);
    static int Get(byte[] b,int i)=>BinaryPrimitives.ReadInt32BigEndian(b.AsSpan(i));
    static void Require(bool ok,string message){if(!ok)throw new IOException(message);}
    static async Task<byte[]> Read(NetworkStream s,int n,CancellationToken ct){
        byte[] b=new byte[n];await s.ReadExactlyAsync(b,ct);return b;
    }
    static async Task<byte[]> Connect(IUsbPort port,TcpClient client,CancellationToken ct){
        port.Start();
        await client.ConnectAsync("127.0.0.1",port.Port,ct);
        var s=client.GetStream();
        var h=new byte[40];Put(h,0,0x01118003);
        System.Text.Encoding.ASCII.GetBytes(port.BusId).CopyTo(h,8);
        await s.WriteAsync(h.AsMemory(0,11),ct);
        await s.WriteAsync(h.AsMemory(11),ct);
        var info=await Read(s,320,ct);
        Require(Get(info,0)==0x01110003&&info.AsSpan(264,32).SequenceEqual(h.AsSpan(8)),"import");
        Array.Clear(info,8,288);
        return info;
    }
    static byte[] Control(int seq,int op,int value,int index=0){
        var b=new byte[48];Put(b,0,1);Put(b,4,seq);Put(b,32,-1);
        b[41]=(byte)op;b[42]=(byte)value;b[43]=(byte)(value>>8);b[44]=(byte)index;
        if(op==6){b[40]=128;b[46]=255;Put(b,12,1);Put(b,24,255);}
        return b;
    }
    static async Task<byte[]> Identity(UsbPortFactory f,int i,CancellationToken ct){
        using var port=f.Create(i,"offline");
        using var client=new TcpClient{NoDelay=true};
        var bytes=new List<byte>(await Connect(port,client,ct));
        var s=client.GetStream();
        foreach(int v in new[]{256,512,768,769,770,771,772}){
            var ctrl=Control(v,6,v);
            await s.WriteAsync(ctrl.AsMemory(0,20),ct);
            await s.WriteAsync(ctrl.AsMemory(20),ct);
            var reply=await Read(s,48,ct);
            Require(Get(reply,20)==0&&Get(reply,24) is >0 and <=255,"descriptor");
            bytes.AddRange(reply);bytes.AddRange(await Read(s,Get(reply,24),ct));
        }
        return bytes.ToArray();
    }
    static byte[] Submit(int seq,int packets){
        var b=new byte[48+packets*16];
        Put(b,0,1);Put(b,4,seq);Put(b,12,1);Put(b,16,1);Put(b,24,192*packets);Put(b,32,packets);
        for(int i=0;i<packets;i++){Put(b,48+i*16,i*192);Put(b,52+i*16,192);}
        return b;
    }
    static byte[] Unlink(int seq,int target){
        var b=new byte[48];Put(b,0,2);Put(b,4,seq);Put(b,20,target);return b;
    }
    static async Task Lifecycle(UsbPortFactory f,CancellationToken ct){
        using var port=f.Create(8,"offline");
        using var client=new TcpClient{NoDelay=true};
        await Connect(port,client,ct);
        var s=client.GetStream();
        await s.WriteAsync(Control(1,9,1).Concat(Control(2,11,1,1)).ToArray(),ct);
        var setup=await Read(s,96,ct);
        Require(Get(setup,52)==2&&port.Streaming,"set interface");
        await s.WriteAsync(Submit(3,50).Concat(Unlink(4,3)).Concat(Submit(5,1)).ToArray(),ct);
        var ack=await Read(s,48,ct);
        Require(Get(ack,0)==4&&Get(ack,4)==4&&Get(ack,20)==-104,"early unlink");
        var data=await Read(s,256,ct);
        Require(Get(data,4)==5&&Get(data,24)==192&&data.AsSpan(48,192).IndexOfAnyExcept((byte)0)<0,"unbound silence");
        await s.WriteAsync(Unlink(6,5).Concat(Control(7,11,0,1)).ToArray(),ct);
        ack=await Read(s,96,ct);
        Require(Get(ack,0)==4&&Get(ack,20)==0&&Get(ack,52)==7&&!port.Streaming,"late unlink / stop");
        await s.WriteAsync(Submit(8,3).AsMemory(0,49),ct);
        port.Dispose();port.Dispose();
        Require(port.Lifetime.IsCompleted&&port.Outstanding==0,"stop partial");
    }
    internal static async Task Run(int repeats){
        using var timeout=new CancellationTokenSource(90000);
        var ct=timeout.Token;
        var a=new UsbPortFactory("managed");var b=new UsbPortFactory("rust");
        Require(!a.Native&&b.Native,"backend selection");
        for(int i=0;i<13;i++){
            var reference=await Identity(a,i,ct);
            var candidate=await Identity(b,i,ct);
            Require(reference.SequenceEqual(candidate),"identity "+i);
        }
        Console.WriteLine("PASS import & seven descriptors x13");
        using(var slow=b.Create(8,"slow"))
        using(var socket=new TcpClient{NoDelay=true}){
            await Connect(slow,socket,ct);
            await socket.GetStream().WriteAsync(Submit(9,10).AsMemory(0,49),ct);
            await Task.WhenAll(Enumerable.Range(0,13).Where(i=>i!=8).Select(i=>Identity(b,i,ct)));
            Require(!slow.Lifetime.IsCompleted,"partial read isolation");
        }
        var proc=Process.GetCurrentProcess();
        await Lifecycle(b,ct);
        int start=proc.HandleCount;
        for(int i=0;i<repeats;i++)await Lifecycle(b,ct);
        GC.Collect();GC.WaitForPendingFinalizers();proc.Refresh();
        Console.WriteLine($"PASS half-packet isolation, configuration, early/late unlink, unbound silence, stop x{repeats}, handles {start} -> {proc.HandleCount}");
    }
}
