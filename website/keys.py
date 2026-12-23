"""Make the button sound out of real keyboard recordings. usage: python3 keys.py <mechvibes repository>
Needs: pip install numpy scipy soundfile. The recordings are by Hai Nguyen (Mechvibes, CC BY 4.0), see assets/keys/CREDITS.txt.
Every press is two keys landing together: the hollow body of a Topre key and the low end of an Oreo key, in a small room.
Writes assets/keys/thock.flac: 8 presses, then 6 releases, one every 0.24 s; and content/demos/thock.wav for the demos."""
import sys,json,glob,os,numpy as np,soundfile as sf
from scipy.signal import butter,sosfilt,resample_poly,fftconvolve
root=sys.argv[1]+'/soundpacks/keyboard/'; here=os.path.dirname(os.path.abspath(__file__)); R=44100; SLOT=.24; rng=np.random.default_rng(7)
def pack(d):
    c=json.load(open(root+d+'/config.json')); x,r=sf.read(glob.glob(root+d+'/*.ogg')[0]); x=x.mean(1) if x.ndim>1 else x
    if r!=R: x=resample_poly(x,R//300,r//300)
    return x,{k:v['timing'] for k,v in c['definitions'].items()}
low=lambda x,f,o=2:sosfilt(butter(o,f,fs=R,output='sos'),x)
band=lambda x,a,b:sosfilt(butter(2,[a,b],'band',fs=R,output='sos'),x)
def parts(p,k):
    """the press and the release of one key, each starting where the sound starts"""
    x,T=p; (a,_),(_,b)=T[k]; s=x[int((a-12)*R/1000):int((b+25)*R/1000)]; n=88
    e=np.array([np.abs(s[i:i+n]).max() for i in range(0,len(s)-n,n)]); m=len(e)*45//100; i=int(e[:m].argmax()); j=i+20+int(e[i+20:].argmax())
    first=int(np.argmax(e>e[i]*.3)); lift=j
    while lift>i+20 and e[lift-1]>e[j]*.25: lift-=1
    def cut(y): y=y.copy(); f=min(len(y)//2,900); y[-f:]*=np.linspace(1,0,f)**2; y[:20]*=np.linspace(0,1,20); return y
    return cut(s[max(0,first*n-n//2):(lift-1)*n]),cut(s[max(0,lift*n-n//2):])
def onset(y): return int(np.argmax(np.abs(y)>np.abs(y).max()*.5))
def together(*ys):
    at=max(onset(y) for y in ys); o=np.zeros(int(SLOT*R))
    for y in ys: k=at-onset(y); y=y[:len(o)-k]; o[k:k+len(y)]+=y
    return o
n=int(.13*R); room=low(rng.standard_normal(n)*np.exp(-np.arange(n)/R/.028),1300); room/=np.sqrt((room**2).sum())
def finish(y,peak):
    y=y+.17*fftconvolve(y,room)[:len(y)]; y=np.tanh(y/np.abs(y).max()*1.5); y=low(y,5200,1); y=y-low(y,45,1); y=y[max(0,onset(y)-90):]; y=np.pad(y,(0,int(SLOT*R)-len(y)))
    y[-1500:]*=np.linspace(1,0,1500); y[:16]*=np.linspace(0,1,16); return y*min(peak/np.sqrt((y[:2200]**2).mean()),.8/np.abs(y).max())
unit=lambda y:y/np.sqrt((y[:1800]**2).mean())
topre,oreo=pack('topre-purple-hybrid-pbt'),pack('eg-oreo')
PAIRS=[('Semicolon','KeyF'),('Quote','KeyC'),('Home','Digit6'),('ScrollLock','KeyF'),('Digit1','Minus'),('NumLock','KeyC'),('Period','NumpadDecimal'),('KeyM','Digit0')]
down=[finish(together(unit(low(parts(topre,a)[0],3200,1)),.95*unit(band(parts(oreo,b)[0],70,1100)),.4*unit(band(parts(oreo,b)[0],1300,6000))),.2) for a,b in PAIRS]
rel=lambda k:unit(low(parts(topre,k)[1],1900,1))
up=[finish(together(rel(k)),.032) for k in ('KeyA','KeyG','KeyJ','KeyF','KeyS','KeyL')]
def look(y):
    S=np.abs(np.fft.rfft(y,16384))**2; fr=np.fft.rfftfreq(16384,1/R); T=S[fr>40].sum(); s=lambda a,b:round(float(S[(fr>=a)&(fr<b)].sum()/T),2)
    return f'<100 {s(40,100)}  100-400 {s(100,400)}  400-1200 {s(400,1200)}  1200-3000 {s(1200,3000)}  3000+ {s(3000,22000)}  start {round(np.argmax(np.abs(y)>np.abs(y).max()*.3)/R*1000,1)} ms  lasts {round(np.flatnonzero(np.abs(y)>np.abs(y).max()*.03)[-1]/R*1000)} ms  level {round(float(np.sqrt((y[:2200]**2).mean())),3)}'
for y in down: print('press  ',look(y))
for y in up: print('release',look(y))
sf.write(here+'/assets/keys/thock.flac',np.concatenate(down+up),R,subtype='PCM_16'); sf.write(here+'/content/demos/thock.wav',down[0][:int(.2*R)],R,subtype='PCM_16')
print(os.path.getsize(here+'/assets/keys/thock.flac')//1024,'KB')
