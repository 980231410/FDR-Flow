"""Check both stereo OBS device captures against the mixer's switch schedule."""
from pathlib import Path
import struct
import sys
import numpy as np

def read(path):
    times, arrivals, audio = [], [], []
    with path.open('rb') as f:
        while head := f.read(20):
            stamp, arrival, size = struct.unpack('<QQI', head)
            arrivals.append(arrival/1e6)
            assert 0 < size <= 48000*4 and size%4 == 0
            times.append(stamp/1e6)
            audio.append(np.frombuffer(f.read(size*2),'<f4').reshape(2,-1))
    assert len(audio)>3000 and all(a.shape==(2,480) for a in audio)
    return np.array(times),np.array(arrivals),np.hstack(audio)

def analyse(root):
    meters=np.loadtxt(root/'meters.csv',delimiter=',',skiprows=1)
    assert meters.shape==(3300,5)
    switches=np.flatnonzero(np.diff(meters[:,1]))+1
    assert len(switches)==100
    assert np.all(meters[100:250,3]>.019) and not np.any(meters[100:250,4])
    assert not np.any(meters[2930:3080,3:]) and np.all(meters[3160:3260,3]>.019)
    checks=[]
    for lane,name in enumerate(('chat','media')):
        time,arrival,a=read(root/(name+'.pcm'))
        assert np.isfinite(a).all()
        # 50-ms Hann windows every 10 ms. Ignore 80 ms either side of a switch.
        kernel=np.exp(-2j*np.pi*np.outer([440,920,1510],np.arange(2400))/48000)*np.hanning(2400)/600
        t=time[2:-2]+5.0
        w=np.lib.stride_tricks.sliding_window_view(a,2400,axis=1)[:,::480,:]
        amps=np.abs(w @ kernel.T)
        ref=meters[switches,2]
        crossing=np.flatnonzero(np.diff((amps[0,:,0]>.012).astype(int)))+1
        edge=[]; observed=[]
        for x in ref:
            candidates=t[crossing]-x
            select=candidates[(candidates>=-10)&(candidates<150)]
            assert len(select)==1,(x,select)
            edge.append(float(select[0]))
            observed.append(arrival[2:-2][crossing[np.argmin(abs(candidates-select[0]))]]-x)
        delay=np.median(edge)
        idx=np.searchsorted(meters[:,2],t-delay,side='right')-1
        expected=meters[idx.clip(0,len(meters)-1),1]==lane+1
        stable=(idx>=310)&(idx<2793)&(abs(t[:,None]-ref-delay).min(axis=1)>80)
        assert stable.sum()>600
        for side in amps:
            assert np.all(side[stable & expected,0]>.016)
            assert np.all(side[stable & ~expected,0]<.001)
            assert np.all(side[stable,lane+1]>.005)
            assert np.all(side[stable,2-lane]<.001)
            assert np.all(side[(idx>=2940)&(idx<3070),:]<.0001)
            tail=side[(idx>=3140)&(idx<3260),0]
            assert np.all(tail>.016) if lane==0 else np.all(tail<.001)
        assert np.all((amps[0,:,0][(idx>=100)&(idx<250)]>.016)==(lane==0))
        checks.append(edge)
        print(name,'OBS callback arrival delay ms (median/p95/max)',np.round(np.percentile(observed,[50,95,100]),2))
        print(name,'samples',a.shape[1],'verified changes',len(edge),'stable windows',stable.sum(),
              'edge ms (OBS packet timestamp vs QPC)',np.round(np.percentile(edge,[0,50,95,100]),2))
    skew=np.abs(np.diff(checks,axis=0))
    print('OBS endpoint edge skew ms, median/p95/max:',np.round(np.percentile(skew,[50,95,100]),2))
    print('PASS: both channels, 100/100 moves, fixed tones, mute and meters')

if __name__=='__main__':
    analyse(Path(sys.argv[1]))
