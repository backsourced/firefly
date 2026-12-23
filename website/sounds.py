"""Make the button sounds: soft, round pops that belong together. usage: python3 sounds.py (needs numpy, scipy, soundfile)
Everything is made from formulas. Writes assets/sounds.flac, one sound every 0.6 s in the order of SOUNDS
(shell.html plays them by that order), and content/demos/pop.wav for the front page demos."""
import os,numpy as np,soundfile as sf
from scipy.signal import butter,sosfilt,fftconvolve
here=os.path.dirname(os.path.abspath(__file__)); R=44100; SLOT=.6; N=int(SLOT*R); t=np.arange(N)/R; rng=np.random.default_rng(3)
def pop(f,long=.05,at=0.,vol=1.):
    """a round drop: the pitch swings up into the note, a warm octave below gives it body"""
    ph=2*np.pi*np.cumsum(f*(1-.42*np.exp(-t/.011)))/R
    y=np.sin(ph)*np.exp(-t/long)+.42*np.sin(ph/2)*np.exp(-t/(long*.8))+.3*np.sin(2*ph)*np.exp(-t/(long*.5))+.14*np.sin(3*ph)*np.exp(-t/.014)
    y*=.5-.5*np.cos(np.pi*np.minimum(t/.0035,1)); k=int(at*R); return vol*np.concatenate([np.zeros(k),y])[:N]
n=int(.22*R); room=sosfilt(butter(2,1800,fs=R,output='sos'),rng.standard_normal(n)*np.exp(-np.arange(n)/R/.05)*np.minimum(np.arange(n)/300,1)); room/=np.sqrt((room**2).sum())
def finish(y,peak):
    y=y+.13*fftconvolve(y,room)[:N]; y=np.tanh(1.2*y/np.abs(y).max()); y[-2500:]*=np.linspace(1,0,2500); return y/np.abs(y).max()*peak
LOWER=2**(-4/12)        # the whole family, four piano keys down
D,E,G,A,B,D2,G2=[f*LOWER for f in (293.7,329.6,392.0,440.0,493.9,587.3,784.0)]        # notes that always fit together
SOUNDS={**{f'press{i}':finish(pop(f),.5) for i,f in enumerate((D,E,G,A,B,D2))},
 'open':finish(pop(G,.04,0,.8)+pop(D2,.06,.065),.5),'close':finish(pop(D2,.04,0,.8)+pop(G,.06,.065),.46),
 'on':finish(pop(D,.05,0,.8)+pop(A,.05,.08,.9)+pop(D2,.11,.16),.52),'off':finish(pop(A,.05,0,.9)+pop(D,.09,.09),.48),
 'done':finish(pop(G,.06,0,.75)+pop(B,.07,.07,.85)+pop(D2,.08,.14,.9)+pop(G2,.13,.21,.8),.5),'tick':finish(pop(A,.018),.24)}
for k,y in SOUNDS.items():
    S=np.abs(np.fft.rfft(y))**2; f=np.fft.rfftfreq(N,1/R); p=lambda a,b:round(float(S[(f>=a)&(f<b)].sum()/S.sum()),2)
    print(f'{k:7} <200 {p(0,200)} 200-700 {p(200,700)} 700-2000 {p(700,2000)} 2000+ {p(2000,R)} lasts {round(np.flatnonzero(np.abs(y)>np.abs(y).max()*.05)[-1]/R*1000)} ms, biggest jump {np.abs(np.diff(y)).max():.3f}')
sf.write(here+'/assets/sounds.flac',np.concatenate(list(SOUNDS.values())),R,subtype='PCM_16'); sf.write(here+'/content/demos/pop.wav',SOUNDS['press0'][:int(.35*R)],R,subtype='PCM_16')
print(' '.join(SOUNDS),os.path.getsize(here+'/assets/sounds.flac')//1024,'KB')
