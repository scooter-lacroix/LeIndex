#!/usr/bin/env python3
"""Native installed qualification of one exact five-pack private set.
Only disposable fixtures and read-only loopback registry; no registry publishing.
CI requires active daemon on Unix. Local inline diagnostic can never pass CI.
"""
import argparse,base64,collections,ctypes,hashlib,io,json,os,platform,queue,shutil,socket,stat,subprocess,sys,tarfile,tempfile,threading,time
from http.server import BaseHTTPRequestHandler,ThreadingHTTPServer
from pathlib import Path,PurePosixPath
from urllib.parse import unquote,urlsplit

NODE=shutil.which('node')
WRAPPER='@leindex/mcp'
MAP={'linux-x64':'linux-x64-gnu','linux-arm64':'linux-arm64-gnu','darwin-arm64':'darwin-arm64','win32-x64':'win32-x64'}
VERSION='2.2.2-rc.0'
ROOT=Path(__file__).resolve().parent

def require(value,why):
    if not value:raise ValueError(str(why))

def digest(p,algo='sha256'):
    h=hashlib.new(algo)
    with p.open('rb') as f:
        for b in iter(lambda:f.read(512*1024),b''):h.update(b)
    return h.hexdigest()

def run(argv,cwd,env,timeout=90):
    return subprocess.run([str(x) for x in argv],cwd=cwd,env=env,capture_output=True,text=True,encoding='utf8',errors='strict',timeout=timeout)

def ok(r):
    require(r.returncode==0,(r.args,r.returncode,r.stdout,r.stderr))
    return r.stdout

def write(p,data):
    p.parent.mkdir(parents=True,exist_ok=True);p.write_text(json.dumps(data,sort_keys=True)+'\n',encoding='utf8')

def actual_host():
    js="console.log(JSON.stringify({platform:process.platform,arch:process.arch,glibc:process.report.getReport().header.glibcVersionRuntime||null,node:process.version}))"
    h=json.loads(subprocess.check_output([NODE,'-e',js],text=True))
    target=h['platform']+'-'+h['arch']
    require(target in MAP,'host platform not supported: '+target)
    if h['platform']=='linux':
        require(h['glibc'] is not None and tuple(map(int,h['glibc'].split('.'))) >= (2,39),'GNU native host must have glibc 2.39 or later')
    require(h['node']=='v24.24.0','wrong pinned Node version')
    return target,h

def verify_packset(packs,expected_revision=None,expected_patch=None):
    m=json.loads((packs/'packset.json').read_text(encoding='utf8'))
    require(m['schema']=='leindex-private-native-packset/v1' and m['packageVersion']==VERSION and m['nativeVersion']=='2.2.1' and m['npm']=='12.2.3' and m['publicationPermitted'] is False,'packset metadata mismatch')
    require((expected_revision is not None and expected_patch is None and m['sourceRevision']==expected_revision and m.get('sourcePatchSha256') is None) or (expected_patch is not None and expected_revision is None and m['sourceRevision'] is None and m['sourcePatchSha256']==expected_patch),'tested source mismatch')
    require(set(m['packs'])=={'wrapper',*MAP.values()},'wrong package set')
    for slug,e in m['packs'].items():
        name=e['filename'];require(PurePosixPath(name).name==name and name.endswith('.tgz') and e['packageVersion']==VERSION,'invalid pack name')
        p=packs/name;require(digest(p)==e['sha256'] and p.stat().st_size==e['bytes'] and 'sha512-'+base64.b64encode(bytes.fromhex(digest(p,'sha512'))).decode()==e['integrity'],'pack digest mismatch')
        with tarfile.open(p,'r:gz') as t:
            seen={}
            for item in t:
                path=PurePosixPath(item.name)
                require(item.isreg() and path.parts and path.parts[0]=='package' and '..' not in path.parts,'invalid pack member')
                rel=PurePosixPath(*path.parts[1:]).as_posix();require(rel not in seen,'duplicate pack member')
                data=t.extractfile(item).read();seen[rel]={'sha256':hashlib.sha256(data).hexdigest(),'bytes':len(data)}
            require(seen==e['members'],'sealed pack member mismatch')
            meta=json.load(t.extractfile('package/package.json'));require(meta['name']==e['packageName'] and meta['version']==VERSION and meta.get('private') is True,'candidate is not private or has wrong identity')
            require(not set(meta.get('scripts',{}))&{'preinstall','install','postinstall','prepare'},'install lifecycle in hookless pack')
            if slug!='wrapper':
                nm=json.load(t.extractfile('package/manifest.json'))
                require(nm['distributionReview']['publicationPermitted'] is False and set(nm['noticeStage'])>={'licenses/leindex/LICENSE','licenses/onnxruntime/LICENSE','licenses/onnxruntime/ThirdPartyNotices.txt'},'notice gate missing')
    return m

def stub_pack(root,name,v,metadata,files):
    dst=root/(name.replace('@','').replace('/','-')+'-'+v+'.tgz')
    with tarfile.open(dst,'w:gz') as t:
        for name,b in {'package.json':json.dumps({'name':name,'version':v,**metadata}).encode(),**files}.items():
            m=tarfile.TarInfo('package/'+name);m.size=len(b);m.mode=0o755 if name.endswith('.js') else 0o644;t.addfile(m,io.BytesIO(b))
    return dst

class Registry:
    def __init__(self,packs):
        self.docs={};self.blobs={};self.requests=collections.Counter();self.lock=threading.Lock()
        owner=self
        class Handler(BaseHTTPRequestHandler):
            def do_GET(self):
                key=unquote(urlsplit(self.path).path)
                with owner.lock:owner.requests[key]+=1
                if key in owner.blobs:
                    file=owner.blobs[key];self.send_response(200);self.send_header('Content-Length',str(file.stat().st_size));self.end_headers()
                    with file.open('rb') as f:shutil.copyfileobj(f,self.wfile)
                elif key[1:] in owner.docs:
                    b=json.dumps(owner.docs[key[1:]]).encode();self.send_response(200);self.send_header('Content-Type','application/json');self.send_header('Content-Length',str(len(b)));self.end_headers();self.wfile.write(b)
                else:self.send_error(404)
            def log_message(self,*_):pass
        self.server=ThreadingHTTPServer(('127.0.0.1',0),Handler)
        self.url=f'http://127.0.0.1:{self.server.server_port}'
        for p in packs:
            with tarfile.open(p,'r:gz') as a:meta=json.load(a.extractfile('package/package.json'))
            name,ver=meta['name'],meta['version'];url='/tar/'+p.name
            meta['dist']={'tarball':self.url+url,'shasum':digest(p,'sha1'),'integrity':'sha512-'+base64.b64encode(bytes.fromhex(digest(p,'sha512'))).decode()}
            doc=self.docs.setdefault(name,{'name':name,'dist-tags':{'latest':ver},'versions':{}})
            doc['versions'][ver]=meta
            if ver==VERSION:doc['dist-tags']['latest']=ver
            self.blobs[url]=p
        threading.Thread(target=self.server.serve_forever,daemon=True).start()
    def close(self):self.server.shutdown();self.server.server_close()

def fixture(root,registry):
    root.mkdir()
    home=root/'home';home.mkdir()
    for n in ('state','tmp','config','cache','runtime','stale'):(home/n).mkdir()
    (home/'runtime').chmod(0o700)
    ucfg=home/'empty-user.npmrc';gcfg=home/'empty-global.npmrc';ucfg.touch();gcfg.touch()
    env={k:v for k,v in os.environ.items() if k.upper() in ('SYSTEMROOT','WINDIR','COMSPEC','PATHEXT','SYSTEMDRIVE','OS')}
    syspath=(str(Path(NODE).parent)+os.pathsep+(os.defpath if os.name!='nt' else str(Path(env.get('SYSTEMROOT','C:\\Windows'))/'System32')))
    env.update({'PATH':str(home/'stale')+os.pathsep+syspath,'HOME':str(home),'USERPROFILE':str(home),'APPDATA':str(home/'config'),'LOCALAPPDATA':str(home/'cache'),
        'TMP':str(home/'tmp'),'TEMP':str(home/'tmp'),'TMPDIR':str(home/'tmp'),'LEINDEX_HOME':str(home/'state'),'XDG_CONFIG_HOME':str(home/'config'),'XDG_CACHE_HOME':str(home/'cache'),'XDG_STATE_HOME':str(home/'state'),'XDG_RUNTIME_DIR':str(home/'runtime'),
        'STALE_MARK':str(root/'stale-ran'),'LC_ALL':'C.UTF-8','NPM_CONFIG_USERCONFIG':str(ucfg),'NPM_CONFIG_GLOBALCONFIG':str(gcfg),'NPM_CONFIG_CACHE':str(root/'npm-cache'),
        'NPM_CONFIG_REGISTRY':registry,'NPM_CONFIG_FETCH_RETRIES':'0','LEINDEX_FEATURE_PRECISION_INGEST':'0','LEINDEX_FEATURE_NEURAL_SEARCH':'0','LEINDEX_WATCHER':'0'})
    for n in ('leindex','leindexd','leindex-mcp'):
        if os.name=='nt':
            (home/'stale'/(n+'.cmd')).write_text('@echo stale > "%STALE_MARK%"\r\n@exit /b 86\r\n')
        else:
            p=home/'stale'/n;p.write_text('#!/bin/sh\nprintf stale >"$STALE_MARK"\nexit 86\n');p.chmod(0o755)
    cwd=root/'proj';cwd.mkdir();write(cwd/'package.json',{'name':'leindex-native-fixture','version':'1.0.0'})
    return cwd,env

class Lines:
    def __init__(self,argv,cwd,env):
        self.err=tempfile.TemporaryFile(mode='w+t',encoding='utf8')
        self.child=subprocess.Popen(argv,cwd=cwd,env=env,stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=self.err,text=True,encoding='utf8',bufsize=1)
        self.queue=queue.Queue()
        def rd():
            try:
                for line in self.child.stdout:self.queue.put(line)
            finally:self.queue.put(None)
        threading.Thread(target=rd,daemon=True).start()
    def send(self,value):self.child.stdin.write(json.dumps(value)+'\n');self.child.stdin.flush()
    def response(self,id):
        try:line=self.queue.get(timeout=30)
        except queue.Empty:raise ValueError('MCP response timeout')
        require(line is not None,'MCP closed before response')
        v=json.loads(line);require(v.get('id')==id and 'result' in v,('unexpected MCP response',v))
        return v['result']
    def initialize(self):
        self.send({'jsonrpc':'2.0','id':1,'method':'initialize','params':{'protocolVersion':'2024-11-05','capabilities':{},'clientInfo':{'name':'private-fixture','version':'1.0'}}})
        r=self.response(1);require(r['serverInfo']['name']=='leindex' and r['serverInfo']['version']=='2.2.1','wrong MCP native version')
        self.send({'jsonrpc':'2.0','method':'notifications/initialized'});self.send({'jsonrpc':'2.0','id':2,'method':'tools/list','params':{}})
        tools={x['name'] for x in self.response(2)['tools']}
        require({'leindex_explore','leindex_analyze','leindex_edit','leindex_manage','leindex_git'}<=tools,'missing MCP routers')
        return {'version':r['serverInfo']['version'],'tools':sorted(tools)}
    def finish(self):
        self.child.stdin.close()
        require(self.child.wait(timeout=20)==0,'MCP process exit failure')
    def close(self):
        if self.child.poll() is None:
            self.child.terminate()
            try:self.child.wait(timeout=10)
            except subprocess.TimeoutExpired:self.child.kill();self.child.wait(timeout=10)
        self.err.close()

def launcher(wrapper,shim,env):
    entry=wrapper/'bin/mcp-wrapper.js'
    if shim is None:return [NODE,str(entry)]
    require(shim.exists(),'npm default launcher missing')
    if os.name!='nt':
        require(shim.resolve()==entry.resolve(),'npm default shim does not identify exact wrapper')
        return [str(shim)]
    rel=os.path.relpath(entry,shim.parent).replace('/','\\').lower()
    text=shim.read_text(encoding='utf8').replace('/','\\').lower()
    require(rel in text and 'node' in text,'Windows npm cmd shim does not identify exact wrapper')
    # The command line is composed solely of a fixture-owned npm shim absolute path.
    require('"' not in str(shim) and not any(c in str(shim) for c in ('\r','\n','%','!')),'unsafe Windows fixture shim path')
    comspec=env.get('COMSPEC',r'C:\Windows\System32\cmd.exe')
    return f'"{comspec}" /D /S /C ""{shim}""'

def verify_runtime(wrapper,shim,where,env,target):
    require(not (wrapper/'install.js').exists(),'packed wrapper contains old downloader')
    f=dict(x.split(': ',1) for x in ok(run([NODE,wrapper/'index.js'],where,env)).strip().splitlines())
    require(f['LeIndex MCP npm package']==VERSION and f['Native version']=='leindex 2.2.1','wrong wrapper/native version')
    b=Path(f['Binary']);lib=Path(f['Libraries']);root=b.parents[1]
    pin=json.loads((wrapper/'native-lock.json').read_text(encoding='utf8'))['targets'][target]
    require(root.name==pin['name'].split('/')[-1],'wrong native companion directory')
    meta=json.loads((root/'package.json').read_text(encoding='utf8'));require(meta['name']==pin['name'] and meta['version']==VERSION and meta['private'] is True,'wrong native companion metadata')
    for rel,e in pin['payload'].items():
        p=root/rel;require(p.stat().st_size==e['size'] and digest(p)==e['sha256'],'installed payload hash mismatch: '+rel)
    manifest=json.loads((root/'manifest.json').read_text(encoding='utf8'))
    require(manifest['distributionReview']['publicationPermitted'] is False,'installed distribution review gate missing')
    for rel,e in manifest['noticeStage'].items():
        p=root/rel;require(p.stat().st_size==e['bytes'] and digest(p)==e['sha256'],'installed notice digest mismatch')
    daemon=Path(f['Daemon']) if 'Daemon' in f else None
    if target=='win32-x64':require(daemon is None and not (root/'bin/leindexd.exe').exists(),'Windows pack must not pretend daemon exists')
    else:require(daemon==b.parent/'leindexd','wrong packaged daemon')
    ort=next(lib/Path(x).name for x in pin['payload'] if x in ('lib/libonnxruntime.so','lib/libonnxruntime.dylib','lib/onnxruntime.dll'))
    direct=run([b,'setup','--check'],where,{**env,'ORT_DYLIB_PATH':str(ort)})
    wrapped=run([NODE,wrapper/'bin/setup-wrapper.js','--check'],where,env)
    require((direct.returncode,direct.stdout)==(wrapped.returncode,wrapped.stdout),'Setup --check diverges from exact native executable')
    # Fresh synthetic home is unconfigured. A non-zero exit is expected, not a fake setup success.
    require(wrapped.returncode==1,'unexpected blank fixture Setup status')
    argv=launcher(wrapper,shim,env);client=Lines(argv,where,env)
    try:r=client.initialize();client.finish()
    finally:
        client.close()
        if daemon is not None:stop_private_fixture_daemon(b,daemon,where,env)
    require(not Path(env['STALE_MARK']).exists(),'stale wrapper or executable ran')
    return {'version':r['version'],'tools':r['tools'],'setupExit':wrapped.returncode,'binarySha256':digest(b),'daemonSha256':digest(daemon) if daemon else None,'noticeFiles':len(manifest['noticeStage'])},b,daemon,ort,argv

# A DLL loaded into the qualification parent remains mapped on Windows even
# after its add_dll_directory handle is closed. Let a bounded child own the
# mapping so the OS releases it before the disposable install tree is removed.
ORT_PROBE_CODE=r'''
import ctypes,hashlib,os,sys
from pathlib import Path
ort=Path(sys.argv[1]);expected=sys.argv[2]
def sha256():
    with ort.open('rb') as f:return hashlib.file_digest(f,'sha256').hexdigest()
if not ort.is_absolute() or ort.resolve(strict=True)!=ort or sha256()!=expected:
    raise ValueError('ORT probe path or SHA-256 mismatch')
dll_dir=os.add_dll_directory(str(ort.parent)) if os.name=='nt' else None
try:
    module=ctypes.CDLL(str(ort));fn=module.OrtGetApiBase
    fn.argtypes=[];fn.restype=ctypes.c_void_p
    if not fn():raise ValueError('OrtGetApiBase returned null')
    if sha256()!=expected:raise ValueError('ORT changed during probe')
finally:
    if dll_dir:dll_dir.close()
print(expected)
'''

def check_ort(ort,expected,cwd,env):
    ort=ort.resolve(strict=True)
    require(digest(ort)==expected,'installed ORT SHA-256 mismatch before probe')
    require(Path(sys.executable).is_absolute(),'ORT probe requires the qualification interpreter')
    # subprocess.run waits for normal exit, or kills and waits on timeout.
    # The child uses the same private fixture environment and an absolute path.
    r=run([sys.executable,'-I','-S','-B','-X','utf8','-c',ORT_PROBE_CODE,ort,expected],cwd,env,timeout=30)
    require(r.returncode==0,('ORT probe failed',r.returncode,r.stderr))
    require(r.stdout==expected+'\n','ORT probe returned an invalid receipt')
    require(digest(ort)==expected,'installed ORT SHA-256 mismatch after probe')
    return {'sha256':expected,'OrtGetApiBase':True,'gpuWorkloadProven':False}

def refuse(wrapper,cwd,env,reason):
    x=run([NODE,wrapper/'bin/mcp-wrapper.js'],cwd,env)
    require(x.returncode==1 and x.stdout=='' and reason in x.stderr,('refusal failed',x.returncode,x.stdout,x.stderr))
    return {'exit':x.returncode,'reason':reason,'protocolStdoutEmpty':True}

def recv_json(f):
    b=f.readline(1024*1024+1);require(b and len(b)<=1024*1024,'missing/oversized daemon frame');return json.loads(b)
def send_json(f,msg):f.write(json.dumps(msg).encode()+b'\n');f.flush()
def direct_socket(sock,pid,cwd):
    s=socket.socket(socket.AF_UNIX,socket.SOCK_STREAM);s.settimeout(20);s.connect(str(sock));f=s.makefile('rwb')
    try:
        send_json(f,{'leindex_hello':{'wire':2,'version':'2.2.1','cwd':str(cwd),'pid':os.getpid()}})
        ack=recv_json(f)['leindex_ack']
        require(ack['ok'] is True and ack['wire']==2 and ack['version']=='2.2.1' and ack['pid']==pid,'daemon ack identity mismatch')
        send_json(f,{'jsonrpc':'2.0','id':9,'method':'ping'});pong=recv_json(f)
        require(pong['id']==9 and isinstance(pong['result'],dict),'daemon ping not answered')
        return s,f,ack
    except BaseException:f.close();s.close();raise

def wait_endpoint(home,child=None):
    side=home/'run/daemon.endpoint';sock=home/'run/leindexd.sock'
    deadline=time.monotonic()+25
    while time.monotonic()<deadline:
        if child is not None:require(child.poll() is None,'exact foreground daemon exited before readiness')
        if side.is_file() and sock.exists():
            try:
                e=json.loads(side.read_text(encoding='utf8'))
                require(Path(e['socket_path']).resolve()==sock.resolve() and e['leindex_version']=='2.2.1','daemon endpoint identity mismatch')
                require(stat.S_ISSOCK(sock.stat().st_mode),'daemon endpoint is not a Unix socket')
                return e,sock
            except (OSError,json.JSONDecodeError):pass
        time.sleep(.05)
    raise ValueError('private daemon endpoint readiness timed out')

def process_path(pid):
    if platform.system()=='Linux':
        return Path(os.readlink(f'/proc/{pid}/exe')).resolve()
    if platform.system()=='Darwin':
        lib=ctypes.CDLL('/usr/lib/libproc.dylib');f=lib.proc_pidpath;f.argtypes=[ctypes.c_int,ctypes.c_void_p,ctypes.c_uint32];f.restype=ctypes.c_int
        b=ctypes.create_string_buffer(4096);n=f(pid,b,len(b))
        if n<=0:
            # Distinguish a genuinely gone PID (safe stale-sidecar cleanup)
            # from a live process whose executable cannot be proved.
            try:os.kill(pid,0)
            except ProcessLookupError:raise FileNotFoundError('daemon process has exited')
            raise ValueError('macOS live PID executable path not available')
        return Path(os.fsdecode(b.value)).resolve()
    raise ValueError('no process identity API for this daemon target')

def stop_private_fixture_daemon(binary,daemon,cwd,env):
    """Stop only the daemon whose PID and executable are proven inside this test home."""
    home=Path(env['LEINDEX_HOME']).resolve()
    side=home/'run/daemon.endpoint'
    if side.is_file():
        ep=json.loads(side.read_text(encoding='utf8'))
        pid=ep['pid']
        require(Path(ep['socket_path']).resolve().parent==(home/'run').resolve(),'fixture daemon sidecar points outside private home')
        try:actual=process_path(pid)
        except (FileNotFoundError,ProcessLookupError):actual=None
        # On macOS the product's status helper only checks PID liveness. Don't
        # allow its stop command to act on a live process with another path.
        if actual is not None:require(actual==daemon.resolve(),'refusing cleanup of unrelated process')
        elif platform.system()=='Darwin':
            try:os.kill(pid,0)
            except ProcessLookupError:pass
            else:raise ValueError('refusing cleanup: live PID has no verifiable executable')
        ok(run([binary,'daemon','stop'],cwd,env))
        require(not side.exists(),'private daemon endpoint survived cleanup')
    status=ok(run([binary,'daemon','status'],cwd,env))
    require('stopped' in status.lower(),'fixture daemon did not report stopped')


def qualify_daemon(binary,daemon,ort,argv,cwd,env):
    # The process test uses a fresh shorter path and no actual user/project state.
    with tempfile.TemporaryDirectory(prefix='li-daemon-',dir='/tmp') as tmp:
        home=Path(tmp).resolve();work=home/'project';work.mkdir()
        d=dict(env);d.update({'LEINDEX_HOME':str(home),'HOME':str(home),'USERPROFILE':str(home),'XDG_CONFIG_HOME':str(home/'config'),'XDG_CACHE_HOME':str(home/'cache'),'XDG_STATE_HOME':str(home),'XDG_RUNTIME_DIR':str(home/'runtime'),'ORT_DYLIB_PATH':str(ort)})
        (home/'runtime').mkdir(mode=0o700)
        d.pop('LEINDEXD_BIN',None);d.pop('LEINDEX_FEATURE_DAEMON_CLIENT',None)
        probe=home/'bind.sock'
        with socket.socket(socket.AF_UNIX,socket.SOCK_STREAM) as s:s.bind(str(probe))
        probe.unlink()
        err=tempfile.TemporaryFile(mode='w+t',encoding='utf8')
        child=subprocess.Popen([str(daemon),'--idle-timeout-secs','60'],cwd=work,env=d,stdin=subprocess.DEVNULL,stdout=err,stderr=err)
        direct=[];wrapper=None
        try:
            endpoint,sock=wait_endpoint(home,child)
            require(endpoint['pid']==child.pid and process_path(child.pid)==daemon.resolve(),'foreground daemon is not exact packaged sibling')
            direct.append(direct_socket(sock,child.pid,work))
            wrapper=Lines(argv,work,d)
            via_wrapper=wrapper.initialize()
            direct.append(direct_socket(sock,child.pid,work))
            observed_clients=direct[-1][2]['clients']
            require(observed_clients>=3,'wrapper was not attached to the same daemon (possible inline fallback)')
            require(run([binary,'daemon','start'],work,d).returncode!=0,'second daemon start unexpectedly succeeded')
            require(json.loads((home/'run/daemon.endpoint').read_text())['pid']==child.pid,'daemon identity changed during wrapper session')
            for s,f,_ in direct:f.close();s.close()
            direct=[];wrapper.finish();wrapper.close();wrapper=None
            # Reap owned child concurrently with CLI stop's signal-zero wait.
            stopper=subprocess.Popen([str(binary),'daemon','stop'],cwd=work,env=d,stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True)
            child.wait(timeout=15);status_out,status_err=stopper.communicate(timeout=15)
            require(stopper.returncode==0,('foreground daemon CLI stop failed',status_out,status_err))
            require(not (home/'run/daemon.endpoint').exists() and 'stopped' in ok(run([binary,'daemon','status'],work,d)).lower(),'foreground stop did not remove endpoint')
            # Separate detached CLI start/stop control: only inspect/stop the private verified PID.
            ok(run([binary,'daemon','start'],work,d));ep,sock=wait_endpoint(home)
            pid=ep['pid'];require(process_path(pid)==daemon.resolve(),'detached daemon is not exact packaged sibling')
            s,f,ack=direct_socket(sock,pid,work);f.close();s.close()
            ok(run([binary,'daemon','stop'],work,d))
            require(not (home/'run/daemon.endpoint').exists() and 'stopped' in ok(run([binary,'daemon','status'],work,d)).lower(),'detached stop did not remove endpoint')
            return {'activeDaemonProven':True,'wire':2,'version':'2.2.1','foregroundPid':child.pid,'detachedPid':pid,'wrapperVersion':via_wrapper['version'],'sameDaemonClientCount':observed_clients,'secondStartRefused':True,'endpointRemoved':True}
        finally:
            for s,f,_ in direct:f.close();s.close()
            if wrapper:wrapper.close()
            if child.poll() is None:
                child.terminate()
                try:child.wait(timeout=10)
                except subprocess.TimeoutExpired:child.kill();child.wait(timeout=10)
            err.close()
            # Only a PID in this fresh private sidecar with the exact packaged path may be stopped.
            side=home/'run/daemon.endpoint'
            if side.is_file():
                try:
                    p=json.loads(side.read_text())['pid']
                    if process_path(p)==daemon.resolve():run([binary,'daemon','stop'],work,d)
                except (OSError,ValueError,ProcessLookupError):pass

def qualify(packs,manifest,npm_cli,out,expected_target,diagnostic=False):
    target,host=actual_host();require(target==expected_target,'CI host architecture/OS mismatch')
    platform_package=WRAPPER+'-'+MAP[target]
    require(not out.exists(),'receipt output must not exist')
    out.mkdir(parents=True)
    fixture_packs=out/'fixture-packs';fixture_packs.mkdir()
    old=stub_pack(fixture_packs,WRAPPER,'1.9.5',{'bin':{'leindex-mcp':'old.js'},'optionalDependencies':{platform_package:'1.9.5'}},{'old.js':b'#!/usr/bin/env node\nrequire("fs").writeFileSync(process.env.STALE_MARK,"old");process.exit(86);\n'})
    extra={'os':[host['platform']],'cpu':[host['arch']]}
    if target.startswith('linux-'):extra['libc']=['glibc']
    oldp=stub_pack(fixture_packs,platform_package,'1.9.5',extra,{})
    consumer=stub_pack(fixture_packs,'leindex-synthetic-consumer','1.0.0',{'dependencies':{WRAPPER:VERSION}},{})
    registry=Registry([packs/e['filename'] for e in manifest['packs'].values()]+[old,oldp,consumer])
    result={'testedSourceRevision':manifest['sourceRevision'],'testedSourcePatchSha256':manifest.get('sourcePatchSha256'),'nativeHost':host,'target':target,'npm':'12.2.3','cases':{},'qualified':False,'publicationPermitted':False}
    def install(cwd,env,*args):return ok(run([NODE,npm_cli,'install','--no-audit','--no-fund',*args],cwd,env,timeout=150))
    def shim_path(parent):return parent/('leindex-mcp.cmd' if os.name=='nt' else 'leindex-mcp')
    try:
        with tempfile.TemporaryDirectory(prefix='li-native-',dir='/tmp' if os.name!='nt' else None) as tmp:
            work=Path(tmp).resolve()
            for name in ('clean','warm','global','nested'):
                cwd,e=fixture(work/name,registry.url)
                require(ok(run([NODE,npm_cli,'--version'],cwd,e)).strip()=='12.2.3','wrong pinned npm runner')
                if name=='clean':
                    install(cwd,e,WRAPPER);node_modules=cwd/'node_modules';wrapper=node_modules/WRAPPER;shim=shim_path(node_modules/'.bin')
                elif name=='warm':
                    install(cwd,e,WRAPPER+'@1.9.5');install(cwd,e,WRAPPER+'@'+VERSION);node_modules=cwd/'node_modules';wrapper=node_modules/WRAPPER;shim=shim_path(node_modules/'.bin')
                elif name=='global':
                    prefix=work/name/'custom prefix';install(cwd,e,'--global','--prefix',str(prefix),WRAPPER+'@'+VERSION)
                    node_modules=Path(ok(run([NODE,npm_cli,'root','--global','--prefix',str(prefix)],cwd,e)).strip())
                    wrapper=node_modules/WRAPPER;shim=shim_path(prefix if os.name=='nt' else prefix/'bin')
                else:
                    write(cwd/'package.json',{'name':'nested-fixture','version':'1.0.0','dependencies':{WRAPPER:'1.9.5',platform_package:'1.9.5','leindex-synthetic-consumer':'1.0.0'}})
                    install(cwd,e);node_modules=cwd/'node_modules'
                    require(json.loads((node_modules/WRAPPER/'package.json').read_text())['version']=='1.9.5','old root wrapper absent')
                    require(json.loads((node_modules/platform_package/'package.json').read_text())['version']=='1.9.5','old root companion absent')
                    wrapper=node_modules/'leindex-synthetic-consumer/node_modules'/WRAPPER;shim=None
                entry,b,daemon,ort,argv=verify_runtime(wrapper,shim,cwd,e,target);result['cases'][name]=entry
                if name=='clean':
                    expected_ort=manifest['packs'][MAP[target]]['members']['lib/'+ort.name]['sha256']
                    result['ortLoad']=check_ort(ort,expected_ort,cwd,e)
                    if os.name=='nt':result['daemon']={'activeDaemonProven':False,'inlineOnlyWindows':True}
                    elif diagnostic:result['daemon']={'activeDaemonProven':False,'localInlineDiagnostic':True}
                    else:result['daemon']=qualify_daemon(b,daemon,ort,argv,cwd,e)
                    entry['wrongSelector']=refuse(wrapper,cwd,{**e,'LEINDEX_BINARY_VERSION':'99.0.0'},'pins native')
                if name=='warm':
                    suspect=daemon if daemon else b
                    with suspect.open('r+b') as f:
                        byte=f.read(1);f.seek(0);f.write(bytes([byte[0]^1]))
                    entry['sameSizePayloadRefusal']=refuse(wrapper,cwd,e,'wrapper pin: bin/')
                if name=='global':
                    p=b.parents[1]/'package.json';meta=json.loads(p.read_text());meta['version']='1.0.0';write(p,meta)
                    entry['wrongPackageRefusal']=refuse(wrapper,cwd,e,'package identity')
            cwd,e=fixture(work/'omitted',registry.url);install(cwd,e,WRAPPER,'--omit=optional')
            result['cases']['omittedOptional']=refuse(cwd/'node_modules'/WRAPPER,cwd,e,'optional dependencies')
            selected='/tar/'+manifest['packs'][MAP[target]]['filename']
            require(registry.requests[selected]>=4,'all four independent caches must fetch target payload')
            others=['/tar/'+m['filename'] for slug,m in manifest['packs'].items() if slug not in ('wrapper',MAP[target])]
            require(not any(registry.requests[k] for k in others),'wrong-target native tarball fetched')
        result['qualified']=not diagnostic
    except BaseException as error:
        result['failure']=str(error)
        raise
    finally:
        result['requests']=dict(registry.requests);write(out/'receipt.json',result);registry.close()
    return result

if __name__=='__main__':
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument('--packs',type=Path,required=True);p.add_argument('--npm-cli',type=Path,required=True);p.add_argument('--out',type=Path,required=True);p.add_argument('--target',choices=tuple(MAP),required=True)
    source=p.add_mutually_exclusive_group(required=True);source.add_argument('--expected-revision');source.add_argument('--expected-patch-sha')
    p.add_argument('--local-inline-diagnostic',action='store_true',help='local-only nonqualification output; exit 2, never use in CI')
    a=p.parse_args()
    try:
        if os.environ.get('GITHUB_ACTIONS')=='true':
            require(not a.local_inline_diagnostic and a.expected_revision==os.environ.get('GITHUB_SHA'),'hosted CI requires exact source SHA and actual daemon qualification')
        require(NODE is not None,'Node required')
        m=verify_packset(a.packs,a.expected_revision,a.expected_patch_sha)
        r=qualify(a.packs.resolve(),m,a.npm_cli.resolve(),a.out.absolute(),a.target,a.local_inline_diagnostic)
        print(json.dumps(r,indent=2,sort_keys=True))
        if not r['qualified']:p.exit(2,'Local inline-only diagnostic, not platform qualification\n')
    except (ValueError,OSError,KeyError,TypeError,subprocess.SubprocessError) as e:p.exit(1,str(e)+'\n')
