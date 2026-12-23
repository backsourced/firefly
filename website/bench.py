"""Race Firefly against Rust for the speed page. usage: python3 bench.py <firefly program> <version>   (needs rustc and a C compiler)
Builds the programs in ../bench in both languages, runs each 15 times in turn and writes the best time in milliseconds to speed.json."""
import subprocess,time,os,json,tempfile,sys,re,datetime
F,ver=os.path.abspath(sys.argv[1]),sys.argv[2]; here=os.path.dirname(os.path.abspath(__file__)); o=tempfile.mkdtemp(); os.chdir(here+'/../bench'); R={}
for n in ('fib','mandel','sieve','matmul','nbody'):
    subprocess.run([F,'build',n+'.ffx','-o',f'{o}/f_{n}'],check=True,stdout=subprocess.DEVNULL); subprocess.run(['rustc','-C','opt-level=3','-o',f'{o}/r_{n}',n+'.rs'],check=True,stderr=subprocess.DEVNULL)
    t={'f':[],'r':[]}; out={}
    for i in range(15):
        for k in 'fr': s=time.perf_counter(); out[k]=subprocess.run([f'{o}/{k}_{n}'],capture_output=True,check=True).stdout; t[k].append((time.perf_counter()-s)*1000)
    assert out['f']==out['r'],n+': the two programs print different results'
    R[n]=[round(min(t['f'])),round(min(t['r']))]; print(n,R[n])
cpu=re.search(r'model name\s*: (.*)',open('/proc/cpuinfo').read()).group(1)
json.dump({'version':ver,'date':str(datetime.date.today()),'rust':subprocess.run(['rustc','--version'],capture_output=True,text=True).stdout.split()[1],'cpu':cpu,'cores':os.cpu_count(),'ms':R},open(here+'/speed.json','w'),indent=1)
