"""Make the examples and demos run in the page. usage: python3 -I play.py <firefly>   (needs zig: pip install ziglang)
Every plain value in the code (15, 3.5, true, "Ada") that can be swapped without changing the result becomes a
"knob" the reader can change: the program is compiled once with these values read from its arguments.
Writes assets/run/*.wasm, assets/demo/* and play.json (which token of which program is a knob)."""
import re,sys,json,os,subprocess,tempfile,shutil,hashlib,glob
from concurrent.futures import ThreadPoolExecutor
ff=os.path.abspath(sys.argv[1]); os.chdir(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0,'.')
from code_tokens import TOK
VER=subprocess.check_output([ff,'--version'],text=True).split()[-1]
SELF=hashlib.sha1(open('play.py','rb').read()+open('code_tokens.py','rb').read()+open('demo.html','rb').read()).hexdigest()[:8]
old=json.load(open('play.json')) if os.path.exists('play.json') else {}
ex=json.load(open('examples.json'))
PRE='''
class Knob {
    static List<string> s = args()
    static List<float> n = args().map(x -> parse_float(x).unwrap_or(0.0))
}
int k_int(int i) { return int(Knob.n[i]) }
float k_float(int i) { return Knob.n[i] }
bool k_bool(int i) { return Knob.n[i] != 0.0 }
string k_str(int i) { return Knob.s[i] }
'''
EXPORT='''
// @export
void set_knob(int i, float v) { Knob.n[i] = v }
'''
TEST='''
// @export
void add_more(int n) { game.add(n) }
// @export
int how_many() { return game.size() }
'''
def kind(m):
    t=m.group(0)
    if m.lastgroup=='n':
        if re.fullmatch(r'\d+',t): return 'int',t
        if re.fullmatch(r'\d+\.\d+',t): return 'float',t
        if re.fullmatch(r'0x[0-9A-Fa-f]{6}',t): return 'color',str(int(t,16))
    if t in('true','false'): return 'bool',str(int(t=='true'))
    if m.lastgroup=='s' and t[0]=='"' and len(t)>2 and not re.search(r'[\\{}]|\.wav"$',t): return 'str',t[1:-1]
def swap(code,use):
    """the program with the tokens in `use` read from knobs, and the default values"""
    o=[];vals=[]
    for i,m in enumerate(TOK.finditer(code)):
        if i in use:
            k,v=kind(m); o.append(f'k_{"int" if k=="color" else k}({len(vals)})'); vals.append(v)
        else: o.append(m.group(0))
    return ''.join(o)+PRE,vals
def run(code,vals,d):
    open(d+'/p.ffx','w').write(code)
    try: r=subprocess.run([ff,'run','p.ffx',*vals],cwd=d,capture_output=True,text=True,timeout=20)
    except subprocess.TimeoutExpired: return None
    return r.stdout if r.returncode==0 else None
def check(code,d):
    open(d+'/p.ffx','w').write(code); return subprocess.run([ff,'check','p.ffx'],cwd=d,capture_output=True).returncode==0
def choose(code,good):
    """the largest set of knobs with which the program still does the same"""
    al=[i for i,m in enumerate(TOK.finditer(code)) if kind(m)]
    if good(al): return al
    ok=[i for i in al if good([i])]
    if good(ok): return ok
    use=[]
    for i in ok:
        if good(use+[i]): use.append(i)
    return use
def knobs(code,use):
    ms=list(TOK.finditer(code)); return [[i,kind(ms[i])[0]] for i in use]
glue=re.compile(r'(?m)^const META = .*$')
NODE='''const {load}=await import(process.argv[2]);const fs=await import('node:fs');let o='';
const a=await load({wasm:fs.readFileSync(process.argv[3]),args:process.argv.slice(4),files:{},env:{},stdout:t=>o+=t,stderr:t=>o+=t});try{a.main()}catch(e){o+='!'+e}process.stdout.write(o);process.exit(0)'''
def example(k,code):
    d=tempfile.mkdtemp(); want=ex[k]['out']
    use=choose(code,lambda u:run(*swap(code,u),d)==want)
    src,vals=swap(code,use); open(d+'/p.ffx','w').write(src)
    r=subprocess.run([ff,'build','--target','wasm','p.ffx','-o','p'],cwd=d,capture_output=True,text=True)
    if r.returncode: return k,None,'does not build for the browser: '+r.stderr.strip().split('\n')[0]
    js=open(d+'/p.js').read(); open(d+'/n.mjs','w').write(NODE)
    try: n=subprocess.run(['node','n.mjs',d+'/p.js',d+'/p.wasm',*vals],cwd=d,capture_output=True,text=True,timeout=20)
    except subprocess.TimeoutExpired: return k,None,'hangs in the browser build'
    if n.stdout!=want: return k,None,'differs in the browser build: '+(n.stdout+n.stderr)[:90].replace('\n',' / ')
    if '"imports":{}' not in glue.search(js).group(0): return k,None,'needs C functions'
    return k,dict(knobs=knobs(code,use),js=glue.sub('const META = {"wasm":"","imports":{},"exports":{},"assets":[]};',js),wasm=d+'/p.wasm'),''
new={'version':VER,'self':SELF,'examples':{},'demos':{}}
same=old.get('version')==VER and old.get('self')==SELF
todo=[]
for f in sorted(glob.glob('content/*.md')):
    for m in re.finditer(r'^```firefly([^\n]*)\n(.*?)^```',open(f).read(),re.M|re.S):
        k=hashlib.sha1(m.group(2).encode()).hexdigest()[:12]
        if 'norun' in m.group(1) or k not in ex: continue
        if same and k in old['examples']: new['examples'][k]=old['examples'][k]
        elif k not in [t[0] for t in todo]: todo.append((k,m.group(2)))
os.makedirs('assets/run',exist_ok=True); shared=None
with ThreadPoolExecutor(4) as pool:
    for k,r,why in pool.map(lambda t:example(*t),todo):
        if r and shared and r['js']!=shared: r,why=None,'uses other browser code'
        if not r: new['examples'][k]=None; print('static:',ex[k]['page'],'|',why); continue
        if not shared: shared=r['js']; open('assets/run/firefly.js','w').write(shared)
        shutil.copy(r['wasm'],f'assets/run/{k}.wasm'); os.chmod(f'assets/run/{k}.wasm',0o644); new['examples'][k]=r['knobs']
for f in glob.glob('assets/run/*.wasm'):
    if not new['examples'].get(os.path.basename(f)[:-5]) and new['examples'].get(os.path.basename(f)[:-5]) is None: os.remove(f)
# the demos on the front page: numbers used while it runs change at once, the others start it again
os.makedirs('assets/demo',exist_ok=True)
for n in ('game','blocks','swarm','beat','app'):
    code=open(f'content/demos/{n}.ffx').read(); d=tempfile.mkdtemp()
    shutil.copy('content/demos/tap.wav',d)
    setup=code.index('\ngame.width' if n!='app' else '\nset_theme(')     # the lines that open the window stay as they are
    ms=list(TOK.finditer(code)); al=[]; meth=''; live=set(); depth=0
    for i,m in enumerate(ms):
        t=m.group(0)
        g=re.compile(r'(?m)^    \w[\w\[\]<>.]* (\w+)\(').match(code,code.rfind('\n',0,m.start())+1)
        if g: meth=g.group(1)
        elif re.compile(r'    \w[^\n(]* = ').match(code,code.rfind('\n',0,m.start())+1): meth=''
        k=kind(m)
        if not k or k[1]=='0.0' or m.start()>setup or (n!='app' and k[0] in('int','bool')) or code[max(0,m.start()-2):m.start()]=='..': continue
        al.append(i)
        if meth in('update','draw') and k[0]!='str': live.add(i)
    use=[]
    good=lambda u:check(swap(code,u)[0],d)
    use=al if good(al) else [i for i in al if good([i])]
    assert good(use),n
    src,vals=swap(code,use); open(d+'/p.ffx','w').write(src+(EXPORT if n!='app' else '')+(TEST if '    int size()' in code else ''))
    subprocess.run([ff,'build','--target','wasm','p.ffx','-o',n],cwd=d,check=True,stdout=subprocess.DEVNULL)
    for e in ('js','wasm'): shutil.copy(f'{d}/{n}.{e}','assets/demo/'); os.chmod(f'assets/demo/{n}.{e}',0o644)
    if 'tap.wav' in code: shutil.copy(d+'/tap.wav','assets/demo/')
    open(f'assets/demo/{n}.html','w').write(open('demo.html').read().replace('@NAME@',n).replace('@VALUES@',json.dumps(vals)))
    new['demos'][n]=[[i,kind(ms[i])[0],int(i in live)] for i in use]
    print(n,len(use),'values can be changed,',len(live&set(use)),'while it runs')
json.dump(new,open('play.json','w'),separators=(',',':'))
r=[v for v in new['examples'].values() if v is not None]
print(len(r),'of',len(new['examples']),'examples run in the page, with',sum(map(len,r)),'values to change')
