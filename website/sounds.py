"""Make the button sounds: a crisp, clean click with a little weight, like a well made switch. usage: python3 sounds.py (needs numpy, scipy, soundfile)
There are no notes: a click is a very short snap, a hard little body that is gone in a hundredth of a second, and a soft low knock under it.
Pressing gives the full click, letting go a smaller and brighter one. Writes assets/sounds.flac, one sound every 0.3 s in the order of SOUNDS
(shell.html plays them by that order), and content/demos/tap.wav for the front page demos."""
import os,numpy as np,soundfile as sf
from scipy.signal import butter,sosfilt
here=os.path.dirname(os.path.abspath(__file__)); R=44100; N=int(.3*R); t=np.arange(N)/R
unit=lambda y:y/np.sqrt((y**2).sum())
def noise(rng,a,b,fade,attack=.0002):
    return unit(sosfilt(butter(2,[a,b],'band',fs=R,output='sos'),rng.standard_normal(N+2000))[2000:]*np.exp(-t/fade)*np.minimum(t/attack,1))
def click(seed,size=1.,low=1.,at=0.,vol=1.):
    """size: smaller is brighter and shorter. low: how much weight is under it"""
    rng=np.random.default_rng(seed); body=np.zeros(N)
    for f,a,d in ((1130,1.,.0042),(1710,.9,.0034),(2640,.75,.0024),(3890,.5,.0016)):      # the hard body: chosen not to line up as a note
        f*=rng.uniform(.97,1.03)/size; body+=a*unit(np.sin(2*np.pi*f*t+rng.uniform(0,1.5))*np.exp(-t/(d*size)))
    knock=unit(np.sin(2*np.pi*(190/size)*t)*np.exp(-t/(.009*size))*np.minimum(t/.0012,1))+.6*unit(np.sin(2*np.pi*(331/size)*t)*np.exp(-t/(.006*size)))
    y=unit(body)+.75*noise(rng,1800/size,7500,.0011)+.95*low*unit(knock)+.16*noise(rng,500,2600,.009,.002)
    k=int(at*R); return vol*np.concatenate([np.zeros(k),y])[:N]
def finish(y,peak):
    y=np.tanh(1.15*y/np.abs(y).max()); y=sosfilt(butter(1,9000,fs=R,output='sos'),y); y[-2000:]*=np.linspace(1,0,2000); return y/np.abs(y).max()*peak
SOUNDS={**{f'press{i}':finish(click(50+i,s),.5) for i,s in enumerate((1.,1.03,.98,1.05,.96,1.01))},
 **{f'up{i}':finish(click(60+i,s,.35),.2) for i,s in enumerate((.8,.77,.83))},
 'open':finish(click(71,.93),.5),'close':finish(click(72,1.12,1.25),.5),
 'on':finish(click(73,1.05,1.,0,.7)+click(74,.86,1.,.055),.55),'off':finish(click(75,.9,.8,0,.7)+click(76,1.2,1.3,.055),.5),
 'done':finish(click(77,.92,.8,0,.75)+click(78,1.,1.3,.07),.55),'tick':finish(click(79,.7,.15),.16)}
def look(k,y):
    S=np.abs(np.fft.rfft(y,1<<16))**2; f=np.fft.rfftfreq(1<<16,1/R); p=lambda a,b:round(float(S[(f>=a)&(f<b)].sum()/S.sum()),2)
    i=int(np.argmax(np.abs(y)>np.abs(y).max()*.2)); w=y[i+int(.012*R):i+int(.05*R)]; e=np.cumsum(y[i:]**2)
    return f'{k:7} <400 {p(0,400)}  400-1500 {p(400,1500)}  1500-4000 {p(1500,4000)}  4000+ {p(4000,R)}  after 12 ms: {(w**2).sum()/(y**2).sum():.2f} of the energy, 90% gone in {np.argmax(e>.9*e[-1])/R*1000:.0f} ms, starts in {(np.abs(y).argmax()-i)/R*1000:.1f} ms'
if __name__=='__main__':
    for k,y in SOUNDS.items(): print(look(k,y))
    sf.write(here+'/assets/sounds.flac',np.concatenate(list(SOUNDS.values())),R,subtype='PCM_16'); sf.write(here+'/content/demos/tap.wav',SOUNDS['press0'][:int(.15*R)],R,subtype='PCM_16')
    print(' '.join(SOUNDS),os.path.getsize(here+'/assets/sounds.flac')//1024,'KB')
