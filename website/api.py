"""Extract the public API of Firefly's standard library from src/std/*.ffx and the compiler's
built-in table. usage: python3 -I api.py <firefly source dir> <out.json>"""
import re, sys, json, os
root, out = sys.argv[1], sys.argv[2]
KW = {'if','for','while','return','match','else','var','unsafe','try','catch','throw','break','continue','finally','import','outer','print'}

def strip_code(l):
    """blank strings/comments/chars so braces can be counted"""
    o=[];i=0;n=len(l)
    while i<n:
        c=l[i]
        if l.startswith('//',i): break
        if c=='"' :
            j=i+1
            while j<n and l[j]!='"':
                j+=2 if l[j]=='\\' else 1
            o.append('"'+'_'*max(0,j-i-1)+'"'); i=j+1; continue
        if c=="'" and i+2<n:
            j=i+1
            j+=2 if l[j]=='\\' else 1
            if j<n and l[j]=="'": o.append('_'*(j-i+1)); i=j+1; continue
        o.append(c); i+=1
    return ''.join(o)

def clean_doc(ls):
    t=[re.sub(r'^//+/?\s?','',x.strip()) for x in ls]
    if any(re.match(r'^[-=]{5,}',x) for x in t): 
        k=[i for i,x in enumerate(t) if re.match(r'^[-=]{5,}',x)][-1]; t=t[k+1:]
    t=[x for x in t if not x.startswith(('lint:','=='))]
    return '\n'.join(t).strip()

def sig_of(lines,i):
    """declaration text from line i up to its body/end; returns (sig, has_body_brace)"""
    s='';d=0
    for k in range(i,min(i+14,len(lines))):
        c=strip_code(lines[k]); raw=lines[k]
        for p,ch in enumerate(c):
            if ch in '([': d+=1
            elif ch in ')]': d-=1
            elif ch=='{' and d==0:
                return (s+raw[:p]).strip(), True
        s+=raw[:len(c)].rstrip()+' '
        if d==0: return s.strip(), False
    return s.strip(), False

TYPE=r'[A-Za-z_][\w.]*(?:<[^()=]*>)?(?:\[\])*\??|fn\([^)]*\)\s*->\s*[\w<>\[\], ]+|\([\w<>, \[\]?]+\)'
FUN=re.compile(r'^(?P<mods>(?:(?:public|private|protected|static|abstract|final|override|async|extern)\s+)*)(?P<ret>'+TYPE+r')\s+(?P<name>\w+)\s*(?P<gen><[^()]*>)?\s*\(')
CTOR=re.compile(r'^(?P<mods>(?:(?:public|private|protected)\s+)*)(?P<name>[A-Za-z]\w*)\s*\(')
FIELD=re.compile(r'^(?P<mods>(?:(?:public|private|protected|static|final|const)\s+)*)(?P<ret>'+TYPE+r')\s+(?P<name>\w+)\s*(?:=|,|$|//)')
CLS=re.compile(r'^(?P<mods>(?:(?:private|abstract|final|data|value|extern)\s+)*)(?P<kind>class|struct|enum|interface|trait)\s+(?P<name>\w+)(?P<rest>.*)$')
IMPL=re.compile(r'^impl\s*(<[^>]*>)?\s*(?P<ty>.+?)\s*$')

mods=[]
def parse(path):
    lines=open(path,encoding='utf8').read().split('\n')
    name=os.path.basename(path)[:-4]
    M=dict(name=name,items=[]); byname={}
    depth=0; doc=[]; cur=None; section=''
    head=[]
    for l in lines:
        if l.startswith('//'): head.append(l)
        elif not l.strip(): 
            if head: break
        else: break
    M['head']=re.sub(r'^-{5,}\s*','','\n'.join(re.sub(r'^//+/?\s?','',h) for h in head)).strip()
    skip_until=None
    def item(kind,nm,sig,d):
        key=(kind=='type',nm)
        if kind=='type' and key in byname:
            if d and not byname[key]['doc']: byname[key]['doc']=d
            return byname[key]
        it=dict(kind=kind,name=nm,sig=sig,doc=d,sec=section,members=[])
        if kind=='type': byname[key]=it
        M['items'].append(it); return it
    i=0
    while i<len(lines):
        raw=lines[i]; s=raw.strip(); c=strip_code(raw)
        if depth==0:
            m=re.match(r'^//\s*-{5,}\s*(.*?)\s*-*$',s)
            if m and m.group(1): section=m.group(1); doc=[]
        if s.startswith('//'): doc.append(s)
        elif not s: doc=[]
        else:
            tail=raw[len(c.rstrip()):]; tm=re.search(r'//+/?\s*(.*)$',raw[len(c):]) 
            trail=tm.group(1).strip() if tm else ''
            if trail.startswith('lint:'): trail=''
            d=clean_doc(doc) or trail
            if depth==0:
                sig,body=sig_of(lines,i)
                mi=IMPL.match(sig); mc=CLS.match(sig)
                if mi:
                    ty=mi.group('ty'); 
                    ty=re.sub(r'^(\w+)\s+for\s+','',ty)
                    cur=item('type',ty,ty,'') if not ty.startswith('__') else None
                elif mc:
                    if 'private' in mc.group('mods') or mc.group('name').startswith('__'): cur=None
                    else:
                        cur=item('type',mc.group('name'),sig,d)
                        if mc.group('kind')=='enum' :
                            full=' '.join(strip_code(x).strip() for x in lines[i:i+40])
                            a=full.index('{'); b=full.index('}',a); cur['sig']=sig+' { '+full[a+1:b].strip()+' }'
                        cur['k']=(mc.group('mods')+mc.group('kind')).strip()
                elif s.startswith('unit '): item('unit',re.split(r'[ ,=]',s[5:])[0],c.strip(),d)
                elif s.startswith('const '):
                    nm=re.split(r'\s*=',s[6:])[0].split()[-1]; 
                    if not nm.startswith('_'): item('const',nm,c.strip(),d)
                else:
                    mf=FUN.match(sig)
                    if mf and mf.group('ret') not in KW and not mf.group('name').startswith('__') and 'private' not in mf.group('mods'):
                        item('fn',mf.group('name'),sig,d)
                    elif not mf and not s.startswith(('import','macro','}')):
                        mv=FIELD.match(sig)
                        if mv and not mv.group('name').startswith('_') and mv.group('ret') not in KW: item('var',mv.group('name'),c.strip().split(' = ')[0],d)
            elif depth==1 and cur is not None:
                isenum=cur.get('k','').endswith('enum')
                sig,body=sig_of(lines,i)
                mf=FUN.match(sig); mk=CTOR.match(sig)
                if mf and '=' in mf.group(0): mf=None   # a field with a default value
                priv='private' in sig.split('(')[0]
                if mf and mf.group('ret') not in KW and not mf.group('name').startswith('_') and not priv:
                    sg=re.sub(r'\(self(,\s*)?','(',re.sub(r'\s*=>?.*$','',sig) if False else sig)
                    cur['members'].append(['m',mf.group('name'),re.sub(r'^(override|public)\s+','',sg),d])
                elif mk and mk.group('name')==cur['name']:
                    cur['members'].append(['c',mk.group('name'),sig,d])
                elif not isenum and not mf and not mk and not priv and not s.startswith('}'):
                    txt=c.strip().rstrip('{').strip()
                    # `int a, float b` lists fields
                    if FIELD.match(txt):
                        parts=[];dd=0;b=''
                        for ch in txt:
                            if ch in '<([': dd+=1
                            if ch in '>)]': dd-=1
                            if ch==',' and dd==0: parts.append(b.strip()); b=''
                            else: b+=ch
                        if b.strip(): parts.append(b.strip())
                        last=''
                        for p in parts:
                            f=FIELD.match(p)
                            if f: last=(f.group('mods')+f.group('ret')).strip(); nm=f.group('name')
                            else: 
                                nm=re.split(r'\W',p)[0]; p=last+' '+p
                            if nm and not nm.startswith('_'):
                                # original text keeps string defaults
                                cur['members'].append(['f',nm,p if '"' not in p else re.sub(r'\s*//.*$','',raw.strip()),d])
            # one-line data class bodies
            if depth==0 and cur is not None and CLS.match(sig) and c.count('{')==c.count('}') and '{' in c and not cur.get('k','').endswith('enum'):
                inner=raw[raw.index('{')+1:raw.rindex('}')].strip()
                for p in re.split(r',\s*(?![^<]*>)|;\s*',inner):
                    p=p.strip()
                    if p and FIELD.match(p): cur['members'].append(['f',FIELD.match(p).group('name'),p,''])
            doc=[]
        depth+=c.count('{')-c.count('}')
        if depth==0 and c.count('}'): cur=None
        i+=1
    for x in M['items']:     # how a thread keeps its result; not for programs
        if x['name'] in('Thread','LightTask'): x['members']=[y for y in x['members'] if y[1] not in('slot','failed')]
    M['items']=[x for x in M['items'] if not(x['kind']=='type' and not x['members'] and x['sig']==x['name'])]
    return M
for f in sorted(os.listdir(root+'/src/std')):
    if f.endswith('.ffx'): mods.append(parse(root+'/src/std/'+f))

# ---- compiler built-ins
tb=open(root+'/src/check/builtins.rs').read()
T={'i':'int','f':'float','s':'string','b':'bool','v':'void','c':'char','z':'fn() -> void','A':'T','B':'V'}
def dec(sig,ismap):
    p=0
    def ty():
        nonlocal p
        ch=sig[p]
        if ch=='L': p+=2; t=ty(); p+=1; return f'List<{t}>'
        if ch=='M': p+=2; a=ty(); p+=1; b=ty(); p+=1; return f'Map<{a}, {b}>'
        if ch=='[': p+=1; t=ty(); p+=1; return t+'[]'
        p+=1
        if ismap and ch=='A': return 'K'
        return T[ch]
    ps=[]
    while not sig.startswith('->',p):
        ps.append(ty())
        if sig[p]==',': p+=1
    p+=2
    return ps,ty()
bi=[]
for nm,rt,sg,ln,meth in re.findall(r'\("(\w+)", "(\w+)", "([^"]*)", (true|false), (true|false)\)',tb):
    if nm.startswith('__'): continue
    ps,r=dec(sg,'M<' in sg)
    bi.append(dict(name=nm,params=ps,ret=r,method=meth=='true'))
json.dump(dict(mods=mods,builtins=bi),open(out,'w'),indent=1,ensure_ascii=False)
if __name__=='__main__':
    tot=0;und=0
    for m in mods:
        n=sum(1+len(x['members']) for x in m['items']); u=sum((not x['doc'])+sum(1 for y in x['members'] if not y[3]) for x in m['items'])
        tot+=n;und+=u
        print(m['name'],len(m['items']),n,'undocumented',u)
    print(tot,und,'builtins',len(bi))
