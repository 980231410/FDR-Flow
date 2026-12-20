"""External, time-bounded supervisor for a manually started candidate."""
import subprocess as sp
import time,os,sys,json,shutil,ctypes as C
from pathlib import Path
from contextlib import ExitStack
from collect import K,collect,usage,stamp
from report import report

def main(folder):
    os.chdir(folder)
    plan=json.loads(Path('input.json').read_text(encoding='utf-8-sig'))
    ports=plan['ports']
    plan['read']={'read'+k:([int(k)] if int(k)<3 else [0,1,2]) for k in ports if int(k)<5}
    plan['send']=['send'+k for k in ports if int(k)<3 or plan['scenario']=='Direct']
    Path('plan.json').write_text(json.dumps(plan,indent=2),encoding='utf8')
    seconds=plan['seconds']
    if not 10<=seconds<=1800:raise ValueError('duration')
    t0=stamp()
    deadline=time.monotonic()+seconds+70
    stop=Path('STOP.txt')
    tasks={}
    with ExitStack() as stack:
        def launch(name,path,args):
            tasks[name]=sp.Popen([plan['exe'],*args],stdout=stack.enter_context(open(path,'xb')),
                stderr=stack.enter_context(open(name+'.err','xb')),stdin=sp.DEVNULL,creationflags=sp.CREATE_NO_WINDOW)
        def watch():
            if stop.exists() or time.monotonic()>deadline:raise RuntimeError('stopped or timeout')
            if shutil.disk_usage('.').free<1024**3:raise RuntimeError('low disk')
            status=(C.c_ubyte*12)()
            if not K.GetSystemPowerStatus(status) or status[0]!=1 or status[3]:raise RuntimeError('AC power required')
            for name,p in tasks.items():
                if name!='load' and p.poll()!=None:raise RuntimeError('probe exited '+name)
            usageNow={k:usage(pid)for k,pid in plan['pids'].items()}
            if not all(usageNow.values()):raise RuntimeError('candidate or host exited')
            i,k,u=[C.c_ulonglong()for _ in range(3)]
            if not K.GetSystemTimes(C.byref(i),C.byref(k),C.byref(u)):raise OSError('GetSystemTimes')
            stats.write(json.dumps(dict(unix=stamp(),idle=i.value,total=k.value+u.value,**usageNow))+'\n')
            collect(events,t0,t0+(seconds+80)*1000)
        events=stack.enter_context(open('events.jsonl','x',encoding='utf8'))
        stats=stack.enter_context(open('resources.jsonl','x',encoding='utf8',buffering=1))
        try:
            watch()
            for name in plan['send']+list(plan['read'])+['read'+k for k in ports if int(k)>=5]:
                key=name[-1]
                launch(name,name+'.csv',[name[:-1],key,ports[key],str(seconds+90)])
            if plan.get('isolateMonitor'):
                launch('core','core.csv',['monitor',str(plan['pids']['core']),ports['3'],str(seconds+90)])
            time.sleep(4)
            watch()
            for name in tasks:
                with open(name+'.csv','rb') as f:
                    if not f.readline().startswith(b'ready,') or not f.readline():raise RuntimeError('no signal data '+name)
            launch('load','load.jsonl',['load',str(seconds),str(plan['target'])])
            while tasks['load'].poll()==None:
                watch()
                time.sleep(1)
            if tasks['load'].returncode:raise RuntimeError('load failed')
            time.sleep(1)
            watch()
        finally:
            stop.touch()
            for p in tasks.values():
                try:p.wait(timeout=3)
                except sp.TimeoutExpired:
                    p.kill();p.wait()
        time.sleep(2)
        collect(events,t0,stamp())
    report(Path.cwd())

if __name__=='__main__':main(Path(sys.argv[1]).resolve())
