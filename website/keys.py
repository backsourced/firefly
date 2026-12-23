"""Cut the button sounds out of real keyboard recordings. usage: python3 keys.py <mechvibes repository>
Needs: pip install numpy scipy soundfile. The recordings are by Hai Nguyen (Mechvibes, CC BY 4.0), see assets/keys/CREDITS.txt.
Writes assets/keys/<name>.flac: 8 presses, then 6 releases, one every 0.16 s; and content/demos/thock.wav for the demos."""
import sys,json,glob,os,numpy as np,soundfile as sf
from scipy.signal import bilinear,lfilter,resample_poly
root=sys.argv[1]+'/soundpacks/keyboard/'; here=os.path.dirname(os.path.abspath(__file__)); R=44100; SLOT=.16; DOWN,UP=8,6
SETS={'Topre':('topre-purple-hybrid-pbt',800),'Oreo':('eg-oreo',1000),'Red':('cherrymx-red-abs',1500),'Purple':('eg-crystal-purple',1700)}
def shelf(x,f,db,high=False):
    A=10**(db/20); w=2*np.pi*f
    b,a=bilinear([A,w] if high else [1,A*w],[1,w],R); return lfilter(b,a,x)
def tone(x):
    S=np.abs(np.fft.rfft(x,16384))**2; fr=np.fft.rfftfreq(16384,1/R); k=fr>60; return np.exp((S[k]*np.log(fr[k])).sum()/S[k].sum())
def cut(x,a,b):
    a=max(0,a); y=x[a:min(b,a+int(SLOT*R)-200)].copy(); f=min(len(y)//2,int(.02*R)); y[-f:]*=np.linspace(1,0,f)**2; n=int(.0004*R); y[:n]*=np.linspace(0,1,n); return y
for name,(d,want) in SETS.items():
    c=json.load(open(root+d+'/config.json')); x,r=sf.read(glob.glob(root+d+'/*.ogg')[0]); x=x.mean(1) if x.ndim>1 else x
    if r!=R: x=resample_poly(x,R//300,r//300)
    n=int(.002*R); dn=[];up=[]
    for k,t in c['definitions'].items():
        if not k.startswith('Key'): continue
        (a,_),(_,b)=t['timing']; a,b=[int(v*R/1000) for v in (a-12,b+25)]; s=x[a:b]
        e=np.array([np.abs(s[i:i+n]).max() for i in range(0,len(s)-n,n)]); m=len(e)*45//100
        p=int(np.argmax(e[:m])); first=int(np.argmax(e>e[p]*.3))                    # the key lands
        q0=p+20; q=q0+int(np.argmax(e[q0:])); lift=q
        while lift>q0 and e[lift-1]>e[q]*.25: lift-=1                                # the key comes back up
        if lift<=q0 or e[p+8:lift-1].max()>e[p]*.35: continue
        dn.append(cut(s,first*n-n//2,(lift-1)*n)); up.append((cut(s,lift*n-n//2,len(s)),e[q]/e[p]))
    warm=lambda y:shelf(shelf(y,320,5),3500,-5,True)
    dn=[warm(y) for y in dn]; up=[(warm(y),g) for y,g in up]
    dn.sort(key=lambda y:abs(np.log(tone(y)/want))); up=[u for u in up if .1<u[1]<1.2]; up.sort(key=lambda u:tone(u[0]))
    loud=lambda y:np.sqrt((y[:int(.03*R)]**2).mean())
    dn=[y*min(.13/loud(y),.75/np.abs(y).max()) for y in dn[:DOWN]]; up=[y*min(.045/loud(y),.3/np.abs(y).max()) for y,_ in up[:UP]]
    assert len(dn)==DOWN and len(up)==UP,(name,len(dn),len(up))
    out=np.zeros(int(SLOT*R)*(DOWN+UP))
    for i,y in enumerate(dn+up): out[int(SLOT*R)*i:][:len(y)]=y
    f=f'{here}/assets/keys/{name}.flac'; sf.write(f,out,R,subtype='PCM_16')
    print(name,os.path.getsize(f)//1024,'KB  press tone',[round(tone(y)) for y in dn],'peak',[round(np.abs(y).max(),2) for y in dn],'starts within ms',[round(np.argmax(np.abs(y)>np.abs(y).max()*.3)/R*1000,1) for y in dn],'release',[round(tone(y)) for y in up])
    if name=='Topre': sf.write(here+'/content/demos/thock.wav',dn[0],R,subtype='PCM_16')
