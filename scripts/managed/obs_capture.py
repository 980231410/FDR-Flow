"""Isolated OBS audio-output test. Uses installed libobs and win-wasapi, no frontend."""
import ctypes as c
import json
import os
from pathlib import Path
import time
import struct
import sys

root = Path(os.environ["ProgramFiles"]) / "obs-studio"
bin_dir = root / "bin/64bit"
plugin = root / "core/win-wasapi"
dll_dir = os.add_dll_directory(str(bin_dir))
obs = c.CDLL(str(bin_dir / "obs.dll"))
P, S, I, B = c.c_void_p, c.c_char_p, c.c_int, c.c_bool

def fn(name, result, *args):
    f = getattr(obs, "obs_" + name)
    f.argtypes, f.restype = args, result
    return f

class Audio(c.Structure):
    _fields_ = [("planes", P * 8), ("frames", c.c_uint32), ("timestamp", c.c_uint64)]

class Info(c.Structure):
    _fields_ = [("rate", c.c_uint32), ("speakers", I)]

callback = c.CFUNCTYPE(None, P, P, c.POINTER(Audio), B)
packets = [[], []]

@callback
def capture(idx, source, data, muted):
    a = data.contents
    if not muted and 0 < a.frames <= 48000 and a.planes[0] and a.planes[1]:
        packets[idx - 1].append((a.timestamp, time.perf_counter_ns(), c.string_at(a.planes[0], a.frames*4),
                                 c.string_at(a.planes[1], a.frames*4)))

def run():
    assert Path("armed").is_file()
    deadline = time.monotonic()+72
    while not Path("ports.json").is_file():
        if Path("stop").exists() or time.monotonic()>deadline:
            raise RuntimeError("No test outputs")
        time.sleep(.05)
    ids = json.loads(Path("ports.json").read_text())
    assert len(ids)==2 and len(set(ids))==2
    print("libobs",fn("get_version_string",S)(),ids,flush=True)
    assert fn("startup",B,S,S,P)(b"en-US",None,None)
    sources = []
    try:
        assert fn("reset_audio",B,P)(c.byref(Info(48000,2)))
        module = P()
        status = fn("open_module",I,P,S,S)(c.byref(module),str(plugin/"win-wasapi.dll").encode(),str(plugin/"data").encode())
        assert status==0,status
        assert fn("init_module",B,P)(module)
        for i,device in enumerate(ids):
            settings = fn("data_create",P)()
            fn("data_set_string",None,P,S,S)(settings,b"device_id",device.encode())
            fn("data_set_bool",None,P,S,B)(settings,b"use_device_timing",True)
            src = fn("source_create_private",P,S,S,P)(b"wasapi_output_capture",("Flow "+str(i)).encode(),settings)
            fn("data_release",None,P)(settings)
            assert src
            fn("source_add_audio_capture_callback",None,P,callback,P)(src,capture,i+1)
            fn("source_inc_active",None,P)(src)
            sources.append(src)
        time.sleep(.6)
        Path("obs.ready").touch()
        deadline=time.monotonic()+55
        while not Path("stop").exists() and time.monotonic()<deadline:
            time.sleep(.1)
    finally:
        for i,src in enumerate(sources):
            fn("source_remove_audio_capture_callback",None,P,callback,P)(src,capture,i+1)
            fn("source_dec_active",None,P)(src)
            fn("source_release",None,P)(src)
        for name,items in zip(("chat","media"),packets):
            print(name,len(items),sum(len(l) for t,arrival,l,r in items)//4,flush=True)
            with open(name+".pcm","xb") as out:
                for t,arrival,l,r in items:
                    out.write(struct.pack("<QQI",t,arrival,len(l)))
                    out.write(l)
                    out.write(r)
        fn("shutdown",None)()
    assert all(packets), "Missing OBS track"

if __name__=="__main__":
    run()
