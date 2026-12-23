"""Make the button sounds: a deep, dry, soft tap, like a fingertip on thick wood. usage: python3 sounds.py (needs numpy, scipy, soundfile)
There are no notes: each tap is shaped noise and a few unrelated low thumps that are gone within a few hundredths of a second.
Writes assets/sounds.flac, one sound every 0.3 s in the order of SOUNDS (shell.html plays them by that order),
and content/demos/tap.wav for the front page demos."""
import os,numpy as np,soundfile as sf
from scipy.signal import butter,sosfilt
here=os.path.dirname(os.path.abspath(__file__)); R=44100; N=int(.3*R); t=np.arange(N)/R
def noise(rng,a,b,fade,attack=.0012):
    y=sosfilt(butter(2,[a,b],'band',fs=R,output='sos'),rng.standard_normal(N+2000))[2000:]*np.exp(-t/fade)*np.minimum(t/attack,1); return y/np.sqrt((y**2).sum())
def tap(seed,size=1.,snap=1.,at=0.,vol=1.):
    """size: bigger is deeper and longer. snap: how much of the first contact is heard"""
    rng=np.random.default_rng(seed); y=np.zeros(N)
    for f,a,d in ((108,1.,.017),(163,1.,.014),(241,.85,.011),(367,.6,.008),(548,.35,.006)):      # thumps, chosen not to line up as a note
        f*=rng.uniform(.95,1.05)/size; v=np.sin(2*np.pi*f*t+rng.uniform(0,.6))*np.exp(-t/(d*size))*np.minimum(t/.002,1); y+=.5*a*v/np.sqrt((v**2).sum())
    y+=.95*noise(rng,130/size,520/size,.013*size)+.5*noise(rng,350,1100,.006)+.2*snap*noise(rng,900,2800,.0025,.0006)+.13*noise(rng,150,700,.032,.006)
    k=int(at*R); return vol*np.concatenate([np.zeros(k),y])[:N]
def finish(y,level):
    y=np.tanh(1.3*y/np.abs(y).max()); y[-2000:]*=np.linspace(1,0,2000); return y*min(level/np.sqrt((y[:2200]**2).mean()),.8/np.abs(y).max())
SOUNDS={**{f'press{i}':finish(tap(20+i,s),.15) for i,s in enumerate((1.,1.05,.96,1.08,.98,1.03))},
 'open':finish(tap(31,.92,1.2),.14),'close':finish(tap(32,1.14,.7),.16),'on':finish(tap(33,.95,1.3),.16),'off':finish(tap(34,1.18,.5),.15),
 'done':finish(tap(35,.94,1.,0,.6)+tap(36,1.1,1.,.085),.13),'tick':finish(tap(37,.72,.8),.06)}
def look(k,y):
    S=np.abs(np.fft.rfft(y,1<<16))**2; f=np.fft.rfftfreq(1<<16,1/R); p=lambda a,b:round(float(S[(f>=a)&(f<b)].sum()/S.sum()),2)
    # how much it repeats itself like a note does, 15 to 75 ms after it starts: 1 is a pure tone. And how fast it is gone
    i=int(np.argmax(np.abs(y)>np.abs(y).max()*.2)); w=y[i+int(.015*R):i+int(.075*R)]; c=lambda l:float((w[:-l]*w[l:]).sum()/np.sqrt((w[:-l]**2).sum()*(w[l:]**2).sum()+1e-12))
    e=np.cumsum(y[i:]**2); return f'{k:7} <150 {p(0,150)}  150-300 {p(150,300)}  300-600 {p(300,600)}  600+ {p(600,R)}  note-like after 15 ms: {(w**2).sum()/(y**2).sum():.2f} of the energy, repeats {max(c(l) for l in range(R//900,R//90)):.2f}  90% gone in {np.argmax(e>.9*e[-1])/R*1000:.0f} ms, peak {np.abs(y).max():.2f}'
if __name__=='__main__':
    for k,y in SOUNDS.items(): print(look(k,y))
    sf.write(here+'/assets/sounds.flac',np.concatenate(list(SOUNDS.values())),R,subtype='PCM_16'); sf.write(here+'/content/demos/tap.wav',SOUNDS['press0'][:int(.2*R)],R,subtype='PCM_16')
    print(' '.join(SOUNDS),os.path.getsize(here+'/assets/sounds.flac')//1024,'KB')
