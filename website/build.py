"""Build the Firefly documentation site. usage: python3 build.py <firefly source dir> <firefly binary>
Reads content/*.md, releases.json, desc.txt, builtin_desc.txt, examples.json; writes dist/."""
import re,sys,json,os,html,subprocess,hashlib,glob,fnmatch,textwrap
import markdown
root,ff=sys.argv[1:3]; here=os.path.dirname(os.path.abspath(__file__))
R=lambda p:open(os.path.join(here,p),encoding='utf8').read()
S=lambda p:open(os.path.join(root,p),encoding='utf8').read()
esc=lambda s:html.escape(s,quote=False)
inl=lambda s:re.sub(r'`([^`]+)`',lambda m:f'<code>{m.group(1)}</code>',esc(s))
rel=json.loads(R('releases.json')); VER=rel['current']
subprocess.check_call([sys.executable,'-I',here+'/api.py',root,here+'/api.raw.json'],stdout=subprocess.DEVNULL)
api=json.loads(R('api.raw.json')); ex=json.loads(R('examples.json')); play=json.loads(R('play.json')); assert play['version']==VER,'run play.py with this version first'

# ---------------------------------------------------------------- code colours
KW='abstract as async await break catch class const continue data else enum extends extern final finally fn for if impl implements import in interface is let link macro match new override private protected public return static step struct super this self throw throws trait try unit unsafe value var while and or'.split()
KW.remove('and');KW.remove('or')
TY='int float bool string char void i8 i16 i32 i64 u8 u16 u32 u64 f32 f64 byte ptr'.split()
sys.path.insert(0,here)
from code_tokens import TOK
def hl(code,knobs=()):
    out=[]; kn={k[0]:(n,k[1],k[2:]==[1]) for n,k in enumerate(knobs)}
    for n,m in enumerate(TOK.finditer(code)):
        t=m.group(0); k=m.lastgroup; e=esc(t)
        if n in kn:     # a value the reader can change
            i,ty,lv=kn[n]; at=f'class="k" data-i="{i}" data-t="{ty}"'+(' data-live="1"' if lv else '')
            out.append(f'<s>"<span {at}>{e[1:-1]}</span>"</s>' if ty=='str' else f'<b {at}>{e}</b>'); continue
        if k=='c': out.append(f'<i>{e}</i>')
        elif k=='s': out.append(f'<s>{e}</s>')
        elif k=='n' or t in('true','false','null','None'): out.append(f'<b>{e}</b>')
        elif k=='w' and (t in KW and (t!='value' or re.match(r'\s+(?:class|struct)\b',code[m.end():])) or t=='type' and re.match(r'[ \t]+\w+[ \t]*(<[^>\n]*>)?[ \t]*=',code[m.end():])): out.append(f'<em>{e}</em>')
        elif k=='w' and (t in TY or t[0].isupper()): out.append(f'<u>{e}</u>')
        else: out.append(e)
    return ''.join(out)
def codeblock(code,lang,out=None,info='',knobs=None,run=''):
    at=''.join(f' data-{k}="{html.escape(v)}"' for k,v in re.findall(r'(route|tab)="([^"]*)"',info))
    if lang=='out': return f'<div class="out"{at}><span>You should see</span><pre>{esc(code.rstrip())}</pre></div>'
    c=hl(code.rstrip('\n'),knobs or ()) if lang=='firefly' else esc(code.rstrip('\n'))
    h=f'<div class="code{" sh" if lang=="sh" else " ff" if lang=="firefly" else ""}"{at}{run}><pre><code>{c}</code></pre></div>'
    if out and out.strip(): h+=f'<div class="out"><span>Output</span><pre>{esc(out.rstrip())}</pre></div>'
    return h
def md(txt):
    keep=[]
    def fence(m):
        ind,info,code=m.group(1),m.group(2).strip(),m.group(3)
        if ind: code=re.sub('(?m)^'+ind,'',code)
        lang=(info.split() or ['text'])[0]
        o=None;kn=None;run=''
        if lang=='firefly':     # notes for the documentation's own tests; what follows `prints:` is checked by them
            code=re.sub(r'(?m)^// (skip|posix-only)\b.*\n','',code); code,_,said=code.partition('// prints:\n')
            if said: o=re.sub(r'(?m)^// ?','',said)
        if lang=='firefly' and 'norun' not in info:
            k=hashlib.sha1(code.encode()).hexdigest()[:12]
            if k in ex: o=ex[k]['out']; kn=play['examples'].get(k); run=f' data-run="{k}"' if kn is not None else ''
        keep.append(codeblock(code,lang,o,info,kn,run)); return f'\n\n{ind}@@K{len(keep)-1}@@\n\n'
    txt=re.sub(r'(?ms)^( *)```([^\n]*)\n(.*?)^ *```[ \t]*$',fence,txt)
    # 2-space nested lists to 4
    txt=re.sub(r'(?m)^( +)(?=[*-] )',lambda m:' '*(len(m.group(1))*2),txt)
    txt=re.sub(r'(?m)^((?!\s*[*-] |\s*\||#|\s*\d+\. |>).+)\n(?=[*-] )',r'\1\n\n',txt)
    # keep pipes inside inline code in tables
    txt=re.sub(r'`[^`\n]*`',lambda m:m.group(0).replace('\\|','@@P@@'),txt)
    h=markdown.markdown(txt,extensions=['tables','sane_lists'],output_format='html5')
    h=h.replace('@@P@@','|')
    h=re.sub(r'<p>\s*@@K(\d+)@@\s*</p>|@@K(\d+)@@',lambda m:keep[int(m.group(1) or m.group(2))],h)
    h=re.sub(r'<table>',r'<div class="scroll"><table>',h).replace('</table>','</table></div>')
    # neighbouring blocks with a tab name become one block with a switch
    h=re.sub(r'(?:<div class="code[^"]*"[^>]* data-tab="[^"]*"><pre>.*?</pre></div>\s*){2,}',lambda m:'<div class="tabs"'+(re.search(r' data-route="[^"]*"',m.group(0)) or [''])[0]+'>'+re.sub(r' data-route="[^"]*"','',m.group(0))+'</div>',h,flags=re.S)
    return h
PERF=S('docs/performance.md')
RACES=dict(json='JSON',fib='Calls',intmap='Number keys',sieve='Sorting out',shapes='Interfaces',mandel='Picture',sorts='Sorting',words='Counting words',objects='Objects',matmul='Tables',trees='Small objects',nbody='Planets',text='Text',closures='Lists')
WHAT_RUNS=dict(json='Reads and writes a text with 200,000 records, three times.',fib='A function calls itself hundreds of millions of times.',intmap='Looks up ten million numbers in a map.',sieve='Finds the prime numbers in a big array.',shapes='Calls a method through an interface 50 million times.',mandel='Works out every dot of a detailed picture.',sorts='Sorts two million numbers and half a million objects.',words='Counts three million words in a map.',objects='Moves 10,000 objects through 5,000 steps.',matmul='Multiplies two big tables of numbers. An older Rust, 1.97, was quicker at this than Firefly.',trees='Makes and drops millions of small objects.',nbody='Moves the planets of the solar system.',text='Makes a million short texts, joins them and splits them again.',closures='Runs `map`, `filter` and `sum` over lists of a million numbers.')
def race():
    """the 14 programs of docs/performance.md, in its order (Firefly's best result first)"""
    res=re.findall(r'^\| `(\w+)` \| [^|]* \| (\d+) ms \| (\d+) ms \| [\d.]+ × \|$',PERF,re.M); assert {n for n,*_ in res}==set(RACES)==set(WHAT_RUNS),res
    part=[('Firefly is quicker',[]),('Too close to call',[]),('Rust is quicker',[])]
    for n,r,f in res:
        f,r=int(f),int(r); d=f/r; k=0 if d<=.9 else 1 if d<1.1 else 2
        v=['Firefly is %.1f times as fast.'%(r/f) if d<=.75 else f'Firefly is {round((1-d)*100)}% quicker.','Too close to call.','Firefly takes %.1f times as long.'%d][k]
        part[k][1].append(f'<li data-f="{f}" data-r="{r}" data-v="{v}"><div><strong>{RACES[n]}</strong><span>{inl(WHAT_RUNS[n])}</span></div><button type="button">Race</button><div class="lane"><span>Firefly</span><i></i><b></b></div><div class="lane"><span>Rust</span><i></i><b></b></div><p></p></li>')
    return ''.join(f'<h2>{h}</h2><ul class="race">{"".join(l)}</ul>' for h,l in part if l)
def measured():
    t=PERF[PERF.index('\n')+1:]; a=t.index('## Where Firefly is slower')
    return cleanmd('## All the numbers\n'+t[:a].replace('The programs are in [`bench/`]','The bars above move four times slower than the programs ran, because otherwise most would be over before you could see them.\n\nThe programs are in [`bench/`]')+t[a:])
def steps(h):
    '''every `## Step: ...` section becomes a step that can be ticked off'''
    n=0;o=[]
    for s in re.split(r'(?=<h2>)',h):
        if s.startswith('<h2>Step: '): n+=1; s=f'<section class="step" data-n="{n}">'+s.replace('<h2>Step: ','<h2>',1)+'</section>'
        o.append(s)
    return ''.join(o)
slug=lambda s:re.sub(r'-+','-',re.sub(r'[^a-z0-9]+','-',re.sub(r'<[^>]+>','',html.unescape(s)).lower())).strip('-') or 'x'

pages=[]; ids=set()
def page(id,group,title,lede,body,entries=()):
    assert id not in ids,id; ids.add(id)
    toc=[];used=set()
    def h(m):
        t=re.sub(r'<[^>]+>','',m.group(2)); a=slug(t); n=a;i=2
        while n in used: n=f'{a}-{i}'; i+=1
        used.add(n)
        if m.group(1)=='2': toc.append([n,html.unescape(t)])
        return f'<h{m.group(1)} id="{id}--{n}">{m.group(2)}</h{m.group(1)}>'
    body=steps(body)
    body=re.sub(r'<h([23])>(.*?)</h\1>',h,body,flags=re.S)
    pages.append(dict(id=id,g=group,t=title,l=lede,h=body,toc=toc,e=list(entries)))

# ---------------------------------------------------------------- handwritten pages
def fill(name):
    if name=='route': return '<div class="route" role="group" aria-label="How to install"></div>'
    if name=='race': return race()
    if name=='measured': return measured()
    if name=='keywords':
        w=sorted(set(KW)-{'self'}|{'null','true','false'}); return ' '.join(f'`{x}`' for x in w)
    if name=='units':
        names=dict(m='metre',s='second',kg='kilogram',A='ampere',K='kelvin',mol='mole',cd='candela',rad='radian',km='kilometre',cm='centimetre',mm='millimetre',um='micrometre',nm='nanometre',inch='inch',ft='foot',mi='mile',g='gram',mg='milligram',lb='pound',ms='millisecond',us='microsecond',ns='nanosecond',minute='minute',hour='hour',day='day',Hz='hertz',N='newton',J='joule',W='watt',Pa='pascal',C='coulomb',V='volt',deg='degree of angle',degC='degree Celsius',degF='degree Fahrenheit')
        us=[x for m in api['mods'] if m['name']=='core' for x in m['items'] if x['kind']=='unit']; rows=[]
        for u in us:
            d=u['sig'][5:]
            for n in (d.split(', ') if '=' not in d else [u['name']]): rows.append(f"| `{n}` | {names[n]} | {'base unit' if '=' not in d else '`'+d.split('= ')[1]+'`'} |")
        return '| Unit | Name | Definition |\n|---|---|---|\n'+'\n'.join(rows)
    if name=='errors':
        src=S('src/explain.rs').replace('A few forms from Java, C# or JavaScript','A few forms from other languages'); o=''
        for c,t,x in re.findall(r'code: "(E\d+)",.*?title: "(.*?)",\s*text: "((?:\\.|[^"\\])*)"',src,re.S):
            x=x.replace('\\n','\n').replace('\\"','"').replace('\\\\','\\')
            o+=f'\n\n## {c}: {t}\n\n'; buf=[]
            def flush(b):
                b=textwrap.dedent('\n'.join(b)).split('\n')
                return '\n```firefly norun\n'+'\n'.join(b).strip('\n')+'\n```\n' if any(z.strip() for z in b) else ''
            for l in x.split('\n'):
                if l.startswith('  '): buf.append(l[2:])
                elif not l.strip() and buf: buf.append('')
                else:
                    if buf: o+=flush(buf); buf=[]; o+='\n'
                    o+=l+'\n'
            o+=flush(buf)
        return o
    if name=='limits':
        t=S('docs/limits.md'); t=t[t.index('\n## '):]
        return '## What is missing\n\nEverything here is left out on purpose or not done yet.\n'+cleanmd(re.sub(r'(?m)^## ','### ',t))
def cleanmd(t):
    t=re.sub(r'(?<![\w`])new (?=[A-Z]\w*(?:<[\w, ]+>)?\()','',t); t=re.sub(r'`new (?=[A-Z]\w*(?:<[\w, ]+>)?\()','`',t)
    links={'gfx.md':('guide-gfx','Game engine'),'games.md':('guide-games','Games'),'ui.md':('guide-ui','Apps and websites'),'fullstack.md':('guide-fullstack','Full-stack websites'),'modules.md':('modules','Modules and projects'),'server.md':('guide-server','How the server works'),'wasm.md':('guide-wasm','In the browser'),'cross.md':('cross-compiling','Cross-compiling'),'ui-protocol.md':('guide-window','Simple windows'),'ui-simple.md':('guide-window','Simple windows'),
     'http.md':('guide-http','HTTP'),'databases.md':('guide-databases','Databases'),'web-service.md':('guide-service','A web service from start to server'),'testing.md':('testing','Tests and benchmarks'),'packages.md':('packages','Packages'),'performance.md':('speed','Speed'),'ffi.md':('c-interop','C libraries'),'language.md':('syntax','The language'),'library.md':('lib-builtins','The library'),'start.md':('first-program','Your first program'),'coming-from.md':('coming-from','Coming from another language'),'compatibility.md':('versions','Versions and upgrades'),'advanced.md':('syntax','The language'),'CHANGELOG.md':('timeline','Timeline'),'tools.md':('cli','Command line'),'limits.md':('platforms','Platforms and limits'),'security.md':('security','Writing secure programs'),
     'ir.md':('ir','The form of a checked program'),'bootstrap.md':('bootstrap','Building Firefly')}
    # links into a section of a page that is split up here
    parts_={'language.md#12-threads':'concurrency','language.md#11-errors':'errors','language.md#9-functions':'functions','library.md#threads-and-channels':'concurrency','library.md#programs-that-run-in-a-terminal':'lib-cli','tools.md#with-and-without-a-c-compiler':'c-compiler','library.md#bytes':'lib-bytes','bootstrap.md#the-way-back':'bootstrap--the-way-back','bootstrap.md#the-rules':'bootstrap--the-rules',
     'security.md#limits-for-a-program':'security--limits-for-a-program','packages.md#what-a-package-can-reach':'packages--what-a-package-can-reach'}
    def ln(m):
        u=m.group(2)
        if u.startswith(('http','#')): return m.group(0)
        b=u.split('/')[-1]; txt=m.group(1); f=b.split('#')[0]
        if '/examples/' in u: return f'[{txt}](https://github.com/backsourced/firefly/blob/main/examples/{u.split("/examples/")[1]})'
        if f in links:
            nm=links[f][1] if txt.strip('`').endswith('.md') else txt
            return f'[{nm}](#{parts_.get(b,links[f][0])})'
        return m.group(1)
    t=re.sub(r'\[([^\]\n]+)\]\(([^)\s]+)\)',ln,t)
    for b,(l,_) in links.items():
        l='#'+l
        t=re.sub(r'(?:see |See )?\(?`?docs/'+re.escape(b)+r'`?\)?',lambda m:f'see [the guide]({l})' if 'ee ' in m.group(0) else f'[the guide]({l})',t); t=re.sub(r'\bsee '+re.escape(b),f'see [the guide]({l})',t)
    t=re.sub(r'where (?:Java/C#|Java) habits apply: ','',t)
    parts=re.split(r'(`[^`\n]*`)',t)
    return ''.join(p if i%2 else p.replace(' — ',', ').replace(' —\n',',\n').replace('\n— ','\n') for i,p in enumerate(parts))
def hand(f):
    for m in re.finditer(r'(?ms)^=== (.*?)\n(.*?)(?=^=== |\Z)',R(f)):
        id,g,t,l=[x.strip() for x in m.group(1).split(' | ')]
        b=re.sub(r'@@(\w+)@@',lambda k:fill(k.group(1)),m.group(2))
        page(id,g,t,l,md(b))

# ---------------------------------------------------------------- guides from the source's docs
def sections(t,drop):
    out=[];sk=False
    for l in t.split('\n'):
        m=re.match(r'^(##+) (.*)$',l)
        if m and len(m.group(1))==2: sk=any(re.fullmatch(d,m.group(2)) for d in drop)
        if not sk: out.append(l)
    t='\n'.join(out); t=re.sub(r'(?m)^## \d+\. ','## ',t); return re.sub(r'(?m)^###+ ','### ',t)
# shown first on a guide whose test results or timings are older than this release: update or empty at each release
OLDER={}
def guide(id,title,lede,f,drop=(),start=None,end=None,group='Guides'):
    t=S(f)
    if id=='security':
        # the keys themselves, where the repository names the file that holds them
        keys=[l for l in S('src/release-keys.txt').split('\n') if l.startswith('RW')]
        assert keys,'src/release-keys.txt has no keys yet'
        t=re.sub(r'KEY is one of the two public keys in .*?\.\n(?=\n)',lambda m:'KEY is one of these two public keys. Compare it with the one in [the repository](https://github.com/backsourced/firefly/blob/main/src/release-keys.txt).\n\n```\n'+'\n'.join(keys)+'\n```\n',t,flags=re.S)
    if start: i=t.index(start); t=t[i+len(start):]; t=t[t.index('\n'):]; 
    if end: t=t[:t.index(end)]
    t=re.sub(r'\A# .*\n','',t)
    page(id,group,title,lede,(f'<p><strong>{esc(OLDER[id])}</strong></p>' if id in OLDER else '')+md(cleanmd(sections(t,drop)).replace('```\nfirefly','```text\nfirefly')))
DEV=['Implementation','How it works','Architecture','Tests','What was tested']

hand('content/02-start.md'); hand('content/01-language.md')
guide('guide-service','A web service from start to server','A small service with accounts, a database, tests and HTTPS, from the first line to a running server.','docs/web-service.md')
guide('guide-http','HTTP','Large uploads, live events, HTTP/2, and asking other servers.','docs/http.md')
guide('guide-databases','Databases','SQLite, PostgreSQL and MySQL through one class.','docs/databases.md')
guide('guide-server','How the server works','Connections, workers and limits, and what you can tune.','docs/server.md',drop=['Tests','Benchmarks'])
guide('guide-ui','Apps and websites','One set of components for desktop windows, web pages and server-made HTML.','docs/ui.md')
guide('guide-fullstack','Full-stack websites','The browser, the server and the data they share, in one project.','docs/fullstack.md',drop=['Testing'])
guide('guide-window','Simple windows','A small window in a few lines, drawn again on every frame.','docs/ui-simple.md')
guide('guide-wasm','In the browser','Firefly programs as WebAssembly, and talking to JavaScript.','docs/wasm.md',drop=DEV)
guide('testing','Tests, benchmarks and profiles','Check that a program is right, and find out where its time goes.','docs/testing.md')
guide('packages','Packages','Use what others made, share your own, and check for known security holes.','docs/packages.md')
guide('security','Writing secure programs','What you can rely on, what is up to you, and what Firefly does not protect against.','docs/security.md')
guide('debugging','Debugging','Error messages, call stacks, and stepping through a program.','docs/tools.md',start='## Errors and debugging',end='## REPL')
guide('c-compiler','With and without a C compiler','What a C compiler changes about the programs you build.','docs/tools.md',start='## With and without a C compiler')
guide('repl','Trying things out','The interactive session: type a line, see the result.','docs/tools.md',start='## REPL',end='## Bundles')
guide('cross-compiling','Cross-compiling','Programs for Windows, macOS and Linux ARM from one computer.','docs/cross.md',drop=['How it works'])
guide('memory','Memory','How memory is cleaned up without long pauses.','docs/internals.md',start='## Memory and GC',end='## Repository layout')
guide('guide-games','Games','Sound, physics, animation, tilemaps and everything else around the engine.','docs/games.md')
guide('guide-gfx','Game engine','The window, the game loop, input, and drawing in 2D and 3D.','docs/gfx.md',drop=['.*[Ii]mplementation.*','.*[Rr]untime (boundary|contract|protocol).*','.*[Bb]uiltins.*','.*[Aa]rchitecture.*'])

# ---------------------------------------------------------------- library
rules=[]
for l in R('desc.txt').split('\n'):
    if l.strip() and not l.startswith('#'):
        k,_,v=l.partition(': ')
        parts=re.findall(r'(?:\w+(?:<[^>]*>)?(?:\[\])?|\*)(?:\.[\w*]+)?',k)
        for p in parts: rules.append((p,v))
exact={p:v for p,v in rules if '*' not in p}; wild=[(p,v) for p,v in rules if '*' in p]
def desc(own,nm):
    k=f'{own}.{nm}' if own else nm
    if k in exact: return exact[k]
    for p,v in wild:
        if own and fnmatch.fnmatchcase(k.replace('[','('),p.replace('[','(')): return v
    if own and nm==own.split('<')[0]: return f'Creates a `{own}`.'
    return ''
def docfmt(d):
    """doc comment: prose, with indented lines as code"""
    o='';code=[];p=[]
    def fl():
        nonlocal o,p,code
        if p: o+='<p>'+inl(' '.join(p))+'</p>'; p=[]
        if any(c.strip() for c in code): 
            n=min(len(c)-len(c.lstrip()) for c in code if c.strip()); o+=codeblock('\n'.join(c[n:] for c in code).strip('\n'),'firefly'); 
        code=[]
    for l in d.split('\n'):
        if re.match(r'\s{2,}\S',l) and not (p and not re.search(r'[({;=]',l)):
            if p: fl()
            code.append(l)
        elif not l.strip(): fl()
        else:
            if code: fl()
            p.append(l.strip())
    fl(); return o
def tidy(d):
    d=re.sub(r'rt/src/\S+|\(?(?:see )?src/[\w/]+\.(?:rs|ffx)\)?|\(?std/\w+\.ffx\)?|\(?docs/\S+\.md\S*\)?','',d); d=re.sub(r'\bnew ([A-Z]\w*\()',r'\1',d); d=re.sub(r'\(\s*:?\s+','(',d); return d.replace(' — ',', ')
def signame(s): return re.sub(r'\s+',' ',s.replace('(self, ','(').replace('(self)','()')).strip()
UND=[]
stats=dict(entries=0,described=0)
def row(sig,d,own,nm):
    d=tidy(d) or desc(own,nm); stats['entries']+=1; stats['described']+=bool(d)
    if not d: UND.append((own,nm))
    return f'<li><code>{hl(sig)}</code>'+(f'<span>{inl(re.sub(chr(10)," ",d))}</span>' if d else '')+'</li>'
def tyname(x): return x['name']
bd=[l.split('|') for l in re.sub(r'\|\|','@@OR@@',R('builtin_desc.txt')).split('\n') if l.strip()]
known={b[0].split('.')[-1] for b in bd}
miss=[b['name'] for b in api['builtins'] if b['name'] not in known]; assert not miss,miss
def libpage(id,title,lede,mods,intro=True):
    o='';ent=[]
    for mn in mods:
        M=next(m for m in api['mods'] if m['name']==mn)
        if intro and M['head']:
            h=tidy(M['head']); h=h.split('\n'); h='\n'.join(h[1:] if len(h)>1 and len(h[0])<70 and not h[0].endswith('.') else h)
            o+=docfmt(h.strip('\n'))
        fns=[x for x in M['items'] if x['kind'] in('fn','const','var')]
        types=[x for x in M['items'] if x['kind']=='type']
        if fns:
            o+=f'<h2>{"Functions" if len(mods)==1 else "Functions: "+NAMES.get(mn,mn)}</h2><ul class="api">'
            for x in fns:
                o+=row(signame(x['sig']),x['doc'],'',x['name']); ent.append([x['name'],signame(x['sig'])])
            o+='</ul>'
        for x in types:
            nm=x['name']; stats['entries']+=1
            d=tidy(x['doc']) or desc('',nm); stats['described']+=bool(d)
            o+=f'<h2>{esc(nm)}</h2>'
            if x['sig']!=nm: o+=f'<p class="decl"><code>{hl(signame(x["sig"]))}</code></p>'
            if d: o+=docfmt(d)
            ent.append([nm,x['sig'] if x['sig']!=nm else 'methods'])
            mem=[y for y in x['members'] if '__' not in y[2].split('=')[0]]
            ex_=[b for b in bd if b[0].startswith(nm+'.') and b[3]=='m:'+nm] if mn=='core' else []
            grp=[('Create',[y for y in mem if y[0]=='c']),('Fields',[y for y in mem if y[0]=='f']),('Methods',[y for y in mem if y[0]=='m'])]
            for lab,ys in grp:
                if not ys and not(lab=='Methods' and ex_): continue
                if sum(1 for _,z in grp if z)>1: o+=f'<h4>{lab}</h4>'
                o+='<ul class="api">'
                if lab=='Methods':
                    for b in ex_: o+=row(b[1].replace('@@OR@@','||'),b[2],nm,b[0].split('.')[-1]); ent.append([b[0],b[1]])
                for y in ys:
                    sg=signame(y[2]); sg=re.sub(r'\s*=\s*__\w.*$','',sg)
                    if y[0]=='f': sg=re.sub(r'\s*=.*$','',sg) if len(sg)>70 else sg
                    o+=row(sg,y[3],nm,y[1])
                    if y[0]!='c': ent.append([f'{nm}.{y[1]}',sg])
                o+='</ul>'
    page(id,'Library',title,lede,o,ent)
NAMES=dict(components='widgets',style='styles',app='components and pages',time='dates',csv='CSV',regex='regular expressions',exceptions='throwing versions',toml='TOML',yaml='YAML')
# built-ins
order=['output','text','numbers','collections','program','time','threads','memory','security','raw memory']
T=dict(output='Output',text='Text',numbers='Numbers',collections='Collections',program='Program and files',time='Time',threads='Threads',memory='Memory',security='Security')
T['raw memory']='Raw memory (inside unsafe)'
extra=[('Looking at values',[('string type_name(x)','The name of its class.'),('List<string> fields(x)','The names of its fields.'),('List<string> methods(x)','The names of its methods.'),('string field_value(x, string name)','A field as text.'),('get_field(x, string name)','A field with its own type, taken from where the result goes.'),('void set_field(x, string name, value)','Changes a field.'),('bool is_instance(x, string name)','Checks the class by name.'),('string debug(x)','All fields as text.'),('Map<string, string> x.to_map()','All fields as a map of text.')]),
('JSON',[('Json to_json(x)','Any value as JSON. `x.to_json()` does the same.'),('T from_json(json) throws','A value from JSON text or a `Json`. The type comes from where the result goes.'),('T T.from_json(json) throws','The same for a class you name.')]),
('Units',[('float q.to(unit)','A quantity as a number in another unit.'),('string q.show(unit)','A quantity as text in another unit.')]),
('Assembly',[('asm(string code)','Machine instructions. C backend only.'),('int asm_int(string code, ...)','Instructions that give an `int`.'),('float asm_float(string code, ...)','Instructions that give a `float`.')])]
o='<p>These are part of the compiler and need no import. Methods of strings, lists, maps and arrays are on <a href="#lib-core">Text, lists and maps</a>.</p>';ent=[]
for g in order:
    o+=f'<h2>{T[g]}</h2><ul class="api">'
    for b in bd:
        if b[3]==g: o+=row(b[1],b[2],'',b[0]); ent.append([b[0],b[1]])
    o+='</ul>'
for t,rs in extra:
    o+=f'<h2>{t}</h2><ul class="api">'
    for s_,d in rs: o+=row(s_,d,'','?'); ent.append([re.search(r'(\w+)\(',s_).group(1),s_])
    o+='</ul>'
page('lib-builtins','Library','Built-in functions','Functions that are always there.',o,ent)
libpage('lib-core','Text, lists and maps','Strings, collections, Option and Result, files, threads and basic maths.',['core'],intro=False)
libpage('lib-collections','More collections','Double-ended queues, priority queues, sorted maps, and more methods for lists and maps.',['collections'])
libpage('lib-numbers','Exact numbers','Decimal for money, BigInt for numbers without a limit.',['numbers'])
libpage('lib-files','Files and folders','Folders, file information, and files read piece by piece.',['files'])
libpage('lib-bytes','Bytes','Rows of bytes, for file formats and network protocols.',['bytes'])
libpage('lib-process','Other programs','Starting programs and talking to them.',['process'])
libpage('lib-exceptions','Exceptions','The built-in kinds of exception.',['exceptions'],intro=False)
libpage('lib-time','Dates and times','Moments, durations and calendars.',['time'])
libpage('lib-regex','Regular expressions','Searching text by pattern.',['regex'])
libpage('lib-json','JSON','Reading and writing JSON.',['json'])
libpage('lib-csv','CSV','Reading and writing tables as text.',['csv'])
libpage('lib-settings','TOML and YAML','Settings files, read into your own classes.',['toml','yaml'])
libpage('lib-xml','XML','Reading and writing XML.',['xml'])
libpage('lib-compress','Compression','gzip and deflate.',['compress'])
libpage('lib-cli','Command-line tools','Options, help texts and logging.',['cli'])
libpage('lib-http','HTTP server and client','Serving and fetching over HTTP.',['http'])
libpage('lib-websocket','WebSockets','Connections that stay open.',['websocket'])
libpage('lib-net','Network connections','TCP, TLS and UDP.',['net'])
libpage('lib-web','Web requests from apps','Requests that do not block, in the browser and on the desktop.',['web'])
libpage('lib-db','Databases','SQLite, PostgreSQL and MySQL.',['db'])
libpage('lib-auth','Logins and security','Passwords, sessions, tokens and checksums.',['auth'])
libpage('lib-html','HTML','Building web pages in code.',['html'])
libpage('lib-app','App components','Components, state, views, pages and windows.',['app'])
libpage('lib-components','Widgets','Buttons, lists, menus, dialogs and drawing.',['components'])
libpage('lib-style','Styles and themes','Looks shared between components.',['style'])
libpage('lib-ui','Simple windows','The immediate-mode window and its canvas.',['ui'])
libpage('lib-gfx','Game engine','Drawing, input, cameras, meshes and materials.',['gfx'])
libpage('lib-game','Game kit','Tweens, timers, sprites, particles, scenes and tilemaps.',['game'])
libpage('lib-physics2d','Physics in 2D','Bodies, collisions and rays.',['physics2d'])
libpage('lib-physics3d','Physics in 3D','Bodies, collisions and rays.',['physics3d'])
libpage('lib-model','3D models','glTF and OBJ models with animation.',['model'])
libpage('lib-audio','Sound','Effects, music and the mixer.',['audio'])
libpage('lib-assets','Game files','Loading images, sounds and models once.',['assets'])
libpage('lib-math3d','Vectors and matrices','Vec2, Vec3, Vec4, Quat, Mat4 and Color.',['math3d'])
libpage('lib-autodiff','Automatic differentiation','Exact derivatives. The one-input functions are under Text, lists and maps.',['autodiff'])
libpage('lib-testing','Tests','What a test can check.',['testing'])
libpage('lib-gc','Memory control','Tuning and measuring the garbage collector.',['gc'])
hand('content/04-reference.md')
guide('bootstrap','Building Firefly','How the compiler is made, what of it exists in Firefly, and how to build it from the source archive.','docs/bootstrap.md',group='Reference')
guide('ir','The form of a checked program','What the first half of the compiler hands to the second. For work on compilers.','docs/ir.md',group='Reference')

# ---------------------------------------------------------------- timeline
rich=lambda s:re.sub(r'\[([^\]]+)\]\((#[\w-]+)\)',r'<a href="\2">\1</a>',re.sub(r'\*\*(.+?)\*\*',r'<strong>\1</strong>',inl(s)))
o='<ol class="tl">'
for r in rel['releases']:
    o+=f'<li{" class=next" if r.get("next") else ""}><div class="when"><strong>{r["v"]}</strong><span>{r["date"]}</span></div><div class="what"><h2>{esc(r["title"])}</h2><p>{rich(r["text"])}</p>'
    parts=(('added','Planned' if r.get('next') else 'New'),('changed','Changed'),('fixed','Fixes' if not r.get('next') else 'Being fixed'),('removed','Removed'))
    if r.get('fixes_first'): parts=parts[2:3]+parts[:2]+parts[3:]
    for k,l in parts:
        if r.get(k): o+=f'<h3>{l}</h3><ul>'+''.join(f'<li>{rich(x)}</li>' for x in r[k])+'</ul>'
    if r.get('upgrade'): o+=f'<h3>Upgrading</h3><p>{rich(r["upgrade"])}</p>'
    o+='</div></li>'
page('timeline','Versions','Timeline','Every version of Firefly and what changed in it.',o+'</ol>')

# ---------------------------------------------------------------- check links, write
allids={p['id'] for p in pages}|{'home'}
anchors={a for p in pages for a in re.findall(r' id="([^"]+)"',p['h'])}
for p in pages:
    for u in re.findall(r'href="#([^"]+)"',p['h']):
        if u not in allids and u not in anchors: print('BROKEN LINK',p['id'],u)
    if '@@' in p['h']: print('LEFTOVER',p['id'],re.findall(r'.{30}@@.{30}',p['h'])[:2])
    txt=re.sub(r'<[^>]+>',' ',p['h'])
    for w in ('Ratt','Java-','Java/'):
        if w in txt: print('WORD',w,p['id'],txt[txt.index(w)-40:txt.index(w)+40])
os.makedirs(here+'/dist',exist_ok=True)
nav=[];
for p in pages:
    if not nav or nav[-1][0]!=p['g']: nav.append([p['g'],[]])
    nav[-1][1].append((p['id'],p['t']))
navh=''.join(f'<details{" open" if g in("Start","Language","Versions") else ""}><summary>{g}</summary><div>'+''.join(f'<a href="#{i}">{esc(t)}</a>' for i,t in ps)+'</div></details>' for g,ps in nav)
words=[l.split('|') for l in R('words.txt').split('\n') if l.strip()]
for w in words: assert w[2] in ids,w
json.dump({'version':VER,'words':words,'pages':pages},open(here+'/dist/pages.json','w'),ensure_ascii=False,separators=(',',':'))
last=[r for r in rel['releases'] if not r.get('next')]
mini=''.join(f'<li><a href="#timeline"><strong>{r["v"]}</strong> {esc(r["title"])}</a><span>{r["date"]}</span></li>' for r in last)
# front page: four small programs; the game and the app run in the page (compiled by demos.sh)
script=re.search(r'```firefly home\n(.*?)```',R('content/00-home.md'),re.S).group(1)
sout=ex[hashlib.sha1(script.encode()).hexdigest()[:12]]['out']
home_k=hashlib.sha1(script.encode()).hexdigest()[:12]
demo=lambda f:{'shopping.ffx':'app'}.get(f,f[:-4]) if {'shopping.ffx':'app'}.get(f,f[:-4]) in play['demos'] else ''
HINT='<em>Drag an underlined value</em>'
live=lambda n,label:f'<div class="live" data-src="demo/{n}.html" data-label="{label}"></div>'+(f'<div class="load" data-what="{WHAT[n]}"></div>' if n in WHAT else '')
WHAT=dict(game='fireflies',blocks='blocks',swarm='fireflies')      # demos with a speed test under them
term=lambda s:'<pre class="term">'+s+'</pre>'
curl=[('curl localhost:8080/notes','[{"id":1,"text":"Water the plants"}]'),('curl -d "Buy milk" localhost:8080/notes','saved'),('curl localhost:8080/notes/2','{"id":2,"text":"Buy milk"}'),('curl localhost:8080/notes/9','Not Found')]
SHOW=[('Game','game.ffx',R('content/demos/game.ffx'),live('game','Fireflies, a small game'),'The program, running in your browser. Catch the fireflies with your pointer.'),
 ('Blocks','blocks.ffx',R('content/demos/blocks.ffx'),live('blocks','Blocks to stack and throw'),'Drag a block to throw it. Press an empty spot to add one.'),
 ('Swarm','swarm.ffx',R('content/demos/swarm.ffx'),live('swarm','A swarm to push around'),'Push the swarm with your pointer, then see how big it can get.'),
 ('Beats','beat.ffx',R('content/demos/beat.ffx'),live('beat','A beat maker'),'Press squares to build a beat, then press Play. Every sound is made by the code.'),
 ('App','shopping.ffx',R('content/demos/app.ffx'),live('app','A shopping list app'),'The program, running in your browser. The same code opens a window on the desktop.'),
 ('Server','notes.ffx',R('content/demos/server.ffx'),term(''.join(f'<b>$ {esc(c)}</b>\n{esc(o)}\n\n' for c,o in curl).rstrip()),'What the server answers.'),
 ('Script','tasks.ffx',script,term(esc(sout.rstrip())),'What it prints.')]
stage='<div class="stage"><div class="pick" role="tablist" aria-label="Kind of program">'+''.join(f'<button role="tab" id="tab-{k.lower()}" aria-controls="show-{k.lower()}" aria-selected="{"true" if i==0 else "false"}" tabindex="{0 if i==0 else -1}">{k}</button>' for i,(k,*_) in enumerate(SHOW))+'</div>'
for i,(k,f,c,o,n) in enumerate(SHOW):
    stage+=f'<div class="show" role="tabpanel" id="show-{k.lower()}" aria-labelledby="tab-{k.lower()}"{"" if i==0 else " hidden"}><div class="src"><p>{f}{HINT if demo(f) else ""}</p>{codeblock(c,"firefly",knobs=play["demos"].get(demo(f)) or (play["examples"].get(home_k) if k=="Script" else None),run=f' data-demo="{demo(f)}"' if demo(f) else f' data-run="{home_k}"' if k=="Script" else "")}</div><div class="res">{o}<p>{n}</p></div></div>'
stage+='</div>'
import shutil
shutil.copytree(here+'/assets',here+'/dist',dirs_exist_ok=True)
t=R('shell.html')
# its own address for each content: a browser that kept an older pages.json must not show it under a newer page
PAGES=hashlib.sha1(open(here+"/dist/pages.json","rb").read()).hexdigest()[:12]
for k,v in dict(PAGES=PAGES,NAV=navh,VERSION=VER,RELEASES=mini,STAGE=stage,DATE=last[0]['date'],COUNT=f"{stats['entries']:,}").items(): t=t.replace('{{'+k+'}}',v)
open(here+'/dist/index.html','w').write(t)
print(len(pages),'pages',stats,{f:os.path.getsize(here+'/dist/'+f) for f in os.listdir(here+'/dist') if os.path.isfile(here+'/dist/'+f)})

from collections import defaultdict
g=defaultdict(list)
for o_,n_ in UND: g[o_].append(n_)
open(here+'/undescribed.txt','w').write('\n'.join(f'{k}: '+' '.join(v) for k,v in g.items()))
