"""Run every ```firefly block and store its real output. usage: python3 -I examples.py <firefly> <content dir> <out.json>"""
import re,sys,json,subprocess,os,tempfile,glob,hashlib
ff,cd,out=sys.argv[1:4]
old=json.load(open(out)) if os.path.exists(out) else {}
new={};bad=0
for f in sorted(glob.glob(cd+'/*.md')):
    pg=''
    txt=open(f).read()
    for m in re.finditer(r'^=== (\S+)|^```firefly([^\n]*)\n(.*?)^```',txt,re.M|re.S):
        if m.group(1): pg=m.group(1); continue
        flags,code=m.group(2),m.group(3)
        if 'norun' in flags: continue
        k=hashlib.sha1(code.encode()).hexdigest()[:12]
        if k in old and old[k]['ok']: new[k]=old[k]; continue
        d=tempfile.mkdtemp(); open(d+'/example.ffx','w').write(code)
        try: r=subprocess.run([ff,'run','example.ffx'],cwd=d,capture_output=True,text=True,timeout=60); ok=r.returncode==0 and not r.stderr.strip()
        except subprocess.TimeoutExpired: r=None; ok=False
        new[k]=dict(ok=ok,page=pg,out=r.stdout if r else 'TIMEOUT')
        if not ok: bad+=1; print('---',pg,'\n',(r.stdout[-300:]+r.stderr[:600]) if r else 'timeout')
json.dump(new,open(out,'w'),indent=1,ensure_ascii=False)
print(len(new),'examples',bad,'failed')
