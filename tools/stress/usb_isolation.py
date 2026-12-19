"""Windows x64 loopback only. No driver, device host, audio calls, or external connections."""
import ctypes as c
import concurrent.futures as pool
import json
import socket
import struct
import sys
import time
from pathlib import Path
from contextlib import ExitStack

dll = c.CDLL(str(Path(sys.argv[1]).resolve()))
u, q, ptr = c.c_uint32, c.c_uint64, c.c_void_p
class Init(c.Structure):
    _fields_ = [('size',u),('version',u),('number',u),('timeout',u),
                ('generation',q),('info',ptr),('length',u),('direct',u)]
dll.flow_create.argtypes = [c.POINTER(Init),c.POINTER(u)]
dll.flow_create.restype = ptr
dll.flow_run.argtypes = [ptr,ptr]
dll.flow_stats.argtypes = [ptr,ptr,u,u]
dll.flow_stop.argtypes = dll.flow_destroy.argtypes = [ptr]
dll.flow_stop.restype = dll.flow_destroy.restype = None
assert dll.flow_version()==65538
@c.CFUNCTYPE(c.c_int,q,q,u,u,ptr,u,q)
def unused(*args):
    return -1  # never bind a real PCM adapter
def exact(s,n):
    b=bytearray()
    while len(b)<n:
        chunk=s.recv(n-len(b))
        if not chunk:raise EOFError()
        b.extend(chunk)
    return b
def open_port(i,stack,executor):
    bus=('test-%d'%i).encode().ljust(32,b'\0')
    buf=c.create_string_buffer(bytes(264)+bus+bytes(24)+b'\x02\0\x02\x03'*7)
    port=u()
    handle=dll.flow_create(c.byref(Init(c.sizeof(Init),65538,i,5000,i,c.addressof(buf),len(buf)-1)),c.byref(port))
    assert handle
    fut=executor.submit(dll.flow_run,handle,unused)
    def close():
        dll.flow_stop(handle)
        fut.result(timeout=5)
        dll.flow_destroy(handle)
    stack.callback(close)
    s=stack.enter_context(socket.socket())
    s.settimeout(5)
    if i==13:s.setsockopt(socket.SOL_SOCKET,socket.SO_RCVBUF,1024)
    s.connect(('127.0.0.1',port.value))
    s.setsockopt(socket.IPPROTO_TCP,socket.TCP_NODELAY,1)
    s.sendall(struct.pack('!II',0x01118003,0)+bus)
    assert exact(s,320)[264:296]==bus
    return s,handle
def request(i,k):
    return (struct.pack('!10I',1,k,0,int(i>8),1,0,1920,0,10,1)+bytes(8)+
            (bytes(1920) if i<=8 else b'')+
            b''.join(struct.pack('!4I',192*j,192,0,0) for j in range(10)))
def reader(i,s):
    delays=[]
    for k in range(1,61):
        start=time.perf_counter()
        s.sendall(request(i,k))
        reply=exact(s,48+160+1920*(i>8))
        assert struct.unpack_from('!II',reply)==(3,k)
        delays.append(round((time.perf_counter()-start)*1000,3))
    return max(delays)
for delay in [50,100,300]:
    with pool.ThreadPoolExecutor(26) as executor, ExitStack() as stack:
        ports=[open_port(i,stack,executor) for i in range(1,14)]
        slow,h=ports[-1]
        work=[executor.submit(reader,i,s) for i,(s,_) in enumerate(ports[:-1],1)]
        slow.sendall(b''.join(request(13,i) for i in range(1,41)))
        time.sleep(delay/1000)
        for i in range(1,41):
            assert struct.unpack_from('!II',exact(slow,2128))==(3,i)
        results=[task.result() for task in work]
        stats=(q*32)()
        assert dll.flow_stats(h,stats,32,0)==0 and stats[3]<=64
        print(json.dumps(dict(readerDelayMs=delay,slowHighWater=stats[3],sendPeakUs=stats[10],
                             otherPorts=12,checked=720,maxRttMs=results)))
