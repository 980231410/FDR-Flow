import ctypes as C, datetime as dt, json, os, re, sys, time, traceback
from pathlib import Path
from ctypes import wintypes as W
base=Path(os.environ['USERPROFILE'])/'AppData/Local/FDRFlow'
def stamp():return int(time.time()*1000)
K=C.WinDLL('kernel32',use_last_error=True)
P=C.WinDLL('psapi',use_last_error=True)
K.OpenProcess.restype=W.HANDLE
K.OpenProcess.argtypes=(W.DWORD,W.BOOL,W.DWORD)
K.GetProcessTimes.argtypes=(W.HANDLE,)+(C.POINTER(C.c_ulonglong),)*4
K.CloseHandle.argtypes=(W.HANDLE,)
K.GetExitCodeProcess.argtypes=(W.HANDLE,C.POINTER(W.DWORD))
class Mem(C.Structure):
    _fields_=[('cb',W.DWORD),('faults',W.DWORD)]+[(n,C.c_size_t) for n in ['peak','rss','pp','p','np','n','page','pagepeak','private']]
P.GetProcessMemoryInfo.argtypes=(W.HANDLE,C.POINTER(Mem),W.DWORD)
def usage(pid):
    h=K.OpenProcess(0x410,False,pid)
    if not h:return {}
    try:
        code=W.DWORD()
        if not K.GetExitCodeProcess(h,C.byref(code)) or code.value!=259:return {}
        a,b,c,d=[C.c_ulonglong() for _ in range(4)]
        v={'pid':pid}
        if K.GetProcessTimes(h,C.byref(a),C.byref(b),C.byref(c),C.byref(d)):v['ms']=(c.value+d.value)/10000
        m=Mem();m.cb=C.sizeof(m)
        if P.GetProcessMemoryInfo(h,C.byref(m),m.cb):v['private']=int(m.private)
        return v
    finally:K.CloseHandle(h)
def sourcefile(stem,suf):
    return (Path(os.environ['FLOW_TEST_LOGS']) if stem=='error' and os.environ.get('FLOW_TEST_LOGS') else base)/(stem+'.log'+suf)
idx={}
def collect(out,t0,tend):
    for stem in ['error','host']:
        for suffix in ['.2','.1','']:
            p=sourcefile(stem,suffix)
            try:
                stat=p.stat(); key=(stem,stat.st_ino)
                at=idx.get(key,0)
                if stat.st_size==at:continue
                with p.open('rb') as f:
                    if at<=stat.st_size:f.seek(at)
                    while line:=f.readline():
                        if not line.endswith(b'\n'):break
                        idx[key]=f.tell()
                        try:
                            j=json.loads(line)
                            ts=round(dt.datetime.fromisoformat(j['time']).timestamp()*1000)
                            if not t0-10000<=ts<=tend+10000: continue
                            kind=j.get('result','')
                            dev=j.get('device','')
                            if not re.fullmatch(r'(?:mix|speaker):[a-z0-9]+',dev):dev=''
                            nums={k:int(v) for k,v in re.findall(r'([a-zA-Z]+)=(-?\d+)',j.get('detail') or '')}
                            nums['session']=j.get('session','')
                            if kind in ('schedule','thread','mmcss','mmcss-unavailable'):nums.update(role=j.get('stage',''),description=j.get('detail',''))
                            out.write(json.dumps(dict(unix=ts,kind=kind,dev=dev,ver=j.get('version',''),src=stem,num=j.get('count'),skipped=j.get('skipped'),**nums),separators=(',',':'))+'\n')
                        except Exception as er:print(str(er),file=sys.stderr,flush=True)
            except FileNotFoundError:pass
            except OSError as er:print(str(er),file=sys.stderr,flush=True)
    out.flush()
