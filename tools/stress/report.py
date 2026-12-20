"""Offline analysis of numerical marker traces. No sound is stored."""
import json, csv, struct, sys, math
from pathlib import Path


def positions():
    state=1
    word=0
    index={}
    for i in range(65535+15):
        b=state&1
        word=((word<<1)|b)&65535
        state=(state>>1)^(0xb400 if b else 0)
        if i>=15:index[word]=i%65535
    return index
INDEX=positions()

class Track:
    def __init__(self):
        self.ms=self.missing=self.peak=self.run=self.jumps=self.gaps=0
        self.word=self.bits=0
        self.last=None
    def add(self,s):
        self.ms+=1
        if s not in (1,2):
            self.missing+=1
            self.run+=1
            self.peak=max(self.peak,self.run)
            self.bits=self.word=0
            self.last=None
            return
        self.run=0
        self.bits+=1
        self.word=(self.word*2+(s-1))&65535
        if self.bits>=16:
            pos=INDEX.get(self.word)
            if pos is None or (self.last!=None and (pos-self.last)%65535!=1):
                self.jumps+=1
            self.last=pos
    def summary(self):
        return dict(ms=self.ms,weakMs=self.missing,longestMs=self.peak,sequenceSuspects=self.jumps)

def inspect(path,lanes,start,end):
    tracks={f'{k}-{side}':Track() for k in lanes for side in (0,1)}
    expected=None
    discontinuities=packetLoss=badClock=zero=duration=0
    prev=None
    with path.open() as f:
        next(f)
        for row in csv.reader(f):
            at,pos,n,flags,q=map(int,row[:5])
            if not start<=at<end:continue
            if flags&1:discontinuities+=1
            if expected!=None and pos!=expected:packetLoss+=1
            if flags&4 or (prev!=None and q<=prev):badClock+=1
            prev=q
            expected=pos+n
            for val, in struct.iter_unpack('<H',bytes.fromhex(row[5])):
                duration+=1
                zero+=val==0
                for k in lanes:
                    for side in (0,1):tracks[f'{k}-{side}'].add((val>>(2*(k+side*3)))&3)
    return dict(durationMs=duration,noMarkersMs=zero,discontinuities=discontinuities,positionJumps=packetLoss,
                clockErrors=badClock,signals={k:v.summary() for k,v in tracks.items()})


def mic_clock(path,start,end):
    # Never substitute arrival time for the driver's timestamp. Position
    # provides a relative media timeline only within a continuous segment.
    meta=dict(x.split('=',1) for x in path.with_suffix('.err').read_text(errors='replace').split() if '=' in x)
    rate=int(meta.get('rate',0))
    hz=int(meta.get('frequency',0))
    if not rate or not hz:return None
    packets=jumps=discontinuities=bad=backward=nt=lost=rewinds=segments=0
    maxgap=worst=frames=0
    prev=None
    with path.open() as f:
        next(f)
        for row in csv.reader(f):
            at,pos,n,flags,q=map(int,row[:5])
            if not start<=at<end:continue
            stamp=int(row[6]) if len(row)>6 and row[6] else None
            packets+=1
            frames+=n
            discontinuities+=bool(flags&1)
            bad+=bool(flags&4)
            reset=bool(flags&1)
            if prev:
                expected,last,arrival=prev
                if pos!=expected:
                    jumps+=1
                    lost+=max(0,pos-expected)
                    rewinds+=pos<expected
                    reset=True
                if q<=last:
                    backward+=1
                    worst=max(worst,(last-q)/10000)
                if arrival is not None and stamp is not None:
                    nt+=1
                    maxgap=max(maxgap,(stamp-arrival)*1000/hz)
            if not prev or reset:segments+=1
            prev=(pos+n,q,stamp)
    return dict(rate=rate,packets=packets,segments=segments,capturedMs=frames*1000/rate,
                jumps=jumps,positionGapMs=lost*1000/rate,rewinds=rewinds,discontinuities=discontinuities,
                rawNonIncreasing=backward,rawMaxRollbackMs=worst,timestampFlags=bad,
                maxArrivalGapMs=maxgap if nt else None)

def report(folder):
    plan=json.loads((folder/'plan.json').read_text(encoding='utf-8-sig'))
    data=[json.loads(z) for z in (folder/'load.jsonl').read_bytes().splitlines()]
    start=next(t['start']for t in data if 'start'in t)
    end=next(t['finish']for t in data if 'finish'in t)
    samples=[t for t in data if t.get('run')]
    pct=[100*(1-t['idle']/t['total'])for t in samples]
    seconds=[t for t in data if 'pct'in t and 'idx'in t]
    with (folder/'seconds.csv').open('w',newline='')as f:
        w=csv.writer(f);w.writerow(['unix','second','cpu','min250ms','workers'])
        for t in seconds:w.writerow([t['unix'],t['idx'],t['pct'],min(t['sub']),t['workers']])
    valid=(len(samples)==plan['seconds']*4 and len(seconds)==plan['seconds'] and
           all(200<=z['interval']<=300 for z in samples) and min(pct)>=plan['target'] and
           abs(data[-1]['duration']-plan['seconds']*1000)<50)
    results={k:inspect(folder/(k+'.csv'),lanes,start,end) for k,lanes in plan['read'].items()}
    if plan.get('isolateMonitor'):
        results['core']=inspect(folder/'core.csv',[0,1,2],start,end)
    short={}
    for name in plan['send']:
        with (folder/(name+'.csv')).open()as f:
            next(f)
            short[name]=min((int(row[1])for row in csv.reader(f) if start<=int(row[0])<end),default=-1)
    evidence={}
    for filename in ['events.jsonl','resources.jsonl']:
        file=folder/filename
        if not file.exists():continue
        stream=[json.loads(line) for line in file.read_bytes().splitlines()]
        rows=[v for v in stream if start<=v['unix']<end]
        if filename.startswith('events'):
            evidence.update(events=len(rows),late=sum(z.get('late',0) for z in rows),
                resets=sum(z.get('resets',0) for z in rows),traceLoss=sum(z.get('lost',0) for z in rows),
                monitorMissingMs=sum(z.get('missingSamples',0)for z in rows if z['kind']=='monitor')/96)
        else:
            evidence.update(independentSamples=len(rows),
                maxObserverGapMs=max((b['unix']-a['unix'] for a,b in zip(rows,rows[1:])),default=None))
    for r in results.values():r['unobservedMs']=max(0,end-start-r['durationMs'])
    clocks={}
    for k in plan.get('ports',{}):
        if int(k)<4:continue
        name='read'+k
        info=mic_clock(folder/(name+'.csv'),start,end)
        if info:clocks[name]=info
    summary=dict(noLoad=not plan['target'],cpuAverage=sum(pct)/len(pct),cpuMaximum=max(pct),micClocks=clocks,start=start,end=end,seconds=len(seconds),validLoad=valid,minCpu=min(pct),
        below=sum(q<plan['target'] for q in pct),minSourcePadding=short,paths=results,evidence=evidence,
        verdict='REVIEW_REQUIRED' if valid else 'INVALID_LOAD')
    (folder/'result.json').write_text(json.dumps(summary,indent=2))
    lines=['# FDR Flow P0 · '+plan['scenario'],'',
        '本轮负载'+('达标' if valid else '未满足验收条件')+
        f"。有效秒窗 {len(seconds)} 个，短窗最低 {min(pct):.3f}%，低于目标 {summary['below']} 次。",'',
        '| 观察点 | 收到 ms | 未检测到任一标记 ms | 覆盖差额 ms | 位置跳变 | 不连续标志 |',
        '|---|---:|---:|---:|---:|---:|']
    for k,r in results.items():
        lines.append(f"| {k} | {r['durationMs']} | {r['noMarkersMs']} | {r['unobservedMs']} | {r['positionJumps']} | {r['discontinuities']} |")
    if not plan['target']:
        lines[2]=f"日常负载组没有额外加压。测量 {len(seconds)} 秒，整机 CPU 均值 {summary['cpuAverage']:.3f}%，范围 {min(pct):.3f}% 至 {max(pct):.3f}%。"
    if 'core' in results:
        lines+=['','core 为 FDR Flow 播放进程的独立标记数据，read3 包含同一物理设备上其他应用的声音。']
    lines+=['','read0 为 Chat，read1 为 Game，read2 为 Media，read3 为物理监听，read4 为 Personal Mix。','',
        '窗口按收包时间粗分。缺失、静音和标记偏弱不能相加。序列异常需要校正设备时钟、增益与处理延迟后复核。此报告不自动宣告音频连续性通过。']
    if clocks:
        lines+=['','## 麦克风采集时钟','','| 探针 | 包数 | 位置跳变 | 正向缺口 ms | 不连续 | 时间戳非递增 | 时间戳错误标志 | 最大回退 ms | 最长收包间隔 ms |','|---|---:|---:|---:|---:|---:|---:|---:|---:|']
        for name,x in sorted(clocks.items()):
            gap=x['maxArrivalGapMs']
            gap='—' if gap is None else round(gap,2)
            lines.append(f"| {name} | {x['packets']} | {x['jumps']} | {x['positionGapMs']:.2f} | {x['discontinuities']} | {x['rawNonIncreasing']} | {x['timestampFlags']} | {x['rawMaxRollbackMs']:.2f} | {gap} |")
        lines+=['','read4–6 为 Personal、Stream、Aux1，read7 为物理麦克风。正向缺口按设备帧位置统计。非递增时禁用该时钟的绝对延迟推断。采集缺口不等于实际播放断音。']
    (folder/'report.md').write_text(chr(10).join(lines),encoding='utf8')
    print(summary['verdict'],summary['seconds'],summary['below'])

def selftest():
    from tempfile import TemporaryDirectory
    with TemporaryDirectory() as tmp:
        f=Path(tmp)/'read7.csv'
        f.with_suffix('.err').write_text('rate=48000 event=True frequency=10000000')
        f.write_text('ready\n0,0,480,0,100,,1\n10,480,480,0,99,,100001\n20,1440,480,5,150,,300001\n')
        v=mic_clock(f,0,20)
        assert v['rawNonIncreasing']==1 and v['jumps']==0 and v['maxArrivalGapMs']==10
        v=mic_clock(f,0,21)
        assert v['positionGapMs']==10 and v['segments']==2 and v['timestampFlags']==1
        assert v['capturedMs']==30 and v['discontinuities']==1 and v['maxArrivalGapMs']==20
    bits=[];x=1
    for _ in range(400):
        bits.append(1+(x&1));x=(x>>1)^(0xb400 if x&1 else 0)
    def check(b):
        t=Track()
        for x in b:t.add(x)
        return t
    assert len(INDEX)==65535 and check(bits).jumps==0
    for n in (1,5,10,50):
        t=check(bits[:100]+[0]*n+bits[100+n:])
        assert t.missing==n and t.peak==n
    for b in [bits[:100]+bits[110:],bits[:100]+bits[90:],bits[:100]+bits[100:140][::-1]+bits[140:]]:
        assert check(b).jumps
    print('PASS marker gaps, repeated, skipped and reordered blocks')

if __name__=='__main__':
    if sys.argv[1]=='--selftest':selftest()
    else:report(Path(sys.argv[1]))
