#!/usr/bin/env python3
"""Fetch only the exact published native release, reviewed wheel and npm CLI inputs.
Read-only HTTP GET. No install/publish, no registry/settings mutation, no credentials."""
import argparse,base64,datetime,email.utils,hashlib,json,math,os,re,shutil,stat,sys,tarfile,tempfile,time,urllib.error,urllib.request
from pathlib import Path

SPEC=Path(__file__).resolve().with_name('private-inputs-lock.json')

def fingerprint(p):
    h=hashlib.sha256();s=hashlib.sha512();size=0
    with p.open('rb') as f:
        for b in iter(lambda:f.read(512*1024),b''):
            h.update(b);s.update(b);size+=len(b)
    return h.hexdigest(),'sha512-'+base64.b64encode(s.digest()).decode(),size

# One delayed retry per complete acquisition, and only before reading/writing
# a response body. A persistent overload, another HTTP status, transport
# failure, partial transfer or integrity failure stays a hard refusal.
def transient_delay(headers,now=None):
    # HTTP's parser can mark a malformed header as a defect and drop the
    # Retry-After field. That is not a genuinely absent delay policy.
    if headers is not None and headers.defects:return None
    values=[] if headers is None else headers.get_all('Retry-After',[])
    if not values:return 10
    if len(values)!=1 or not isinstance(values[0],str):return None
    value=values[0]
    # Only SP/HTAB are HTTP optional whitespace. Unicode-style strip would
    # erase malformed vertical whitespace or other ASCII control bytes.
    if len(value)>64 or not value.isascii() or any((ord(c)<32 and c!='\t') or ord(c)==127 for c in value):return None
    raw=value.strip(' \t')
    if re.fullmatch(r'[0-9]{1,3}',raw):
        seconds=int(raw)
    else:
        # Accept only canonical IMF-fixdate. Obsolete/ambiguous formats do not
        # earn a retry, and the round-trip rejects mismatching weekdays.
        if not re.fullmatch(r'[A-Z][a-z]{2}, [0-9]{2} [A-Z][a-z]{2} [0-9]{4} [0-9]{2}:[0-9]{2}:[0-9]{2} GMT',raw):return None
        try:
            when=email.utils.parsedate_to_datetime(raw)
            if when is None or email.utils.format_datetime(when,usegmt=True)!=raw:return None
            current=now if now is not None else datetime.datetime.now(datetime.timezone.utc)
            seconds=math.ceil((when-current).total_seconds())
        except (ValueError,TypeError,OverflowError):return None
    # Respect a longer publisher delay by refusing, not retrying too early.
    return max(5,seconds) if seconds<=30 else None

class FetchBudget:
    def __init__(self):self.retry_available=True
    def open(self,url,filename):
        while True:
            try:return urllib.request.urlopen(url,timeout=90)
            except urllib.error.HTTPError as error:
                # Release the failed response connection before backing off.
                code=error.code
                try:delay=transient_delay(error.headers) if code==503 else None
                finally:error.close()
                # Never log redirected signed URLs, response bodies or headers.
                reason=('nontransient status' if code!=503 else
                        'retry budget exhausted' if not self.retry_available else
                        'Retry-After invalid or outside 30s bound' if delay is None else None)
                if reason is not None:
                    raise ValueError(f'publisher input HTTP {code} ({reason}): {filename}') from None
                self.retry_available=False
                print(f'Publisher input HTTP 503: {filename}; one retry after {delay}s',file=sys.stderr,flush=True)
                time.sleep(delay)

def get(url,destination,expected_sha,size=None,integrity=None,*,budget=None):
    budget=budget if budget is not None else FetchBudget()
    with budget.open(url,destination.name) as stream,destination.open('xb') as f:
        shutil.copyfileobj(stream,f,512*1024)
    sha,sri,actual=fingerprint(destination)
    if sha!=expected_sha or (size is not None and actual!=size) or (integrity is not None and sri!=integrity):
        raise ValueError('publisher input checksum/size mismatch: '+destination.name)

def validate_local(path,sha,size=None,integrity=None):
    got,sri,actual=fingerprint(path)
    if got!=sha or (size is not None and actual!=size) or (integrity is not None and sri!=integrity):
        raise ValueError('publisher input checksum/size mismatch: '+path.name)

def extract_npm(archive,out):
    with tarfile.open(archive,'r:gz') as t:
        seen=set()
        for m in t.getmembers():
            path=Path(m.name)
            if not path.parts or path.parts[0]!='package' or path.is_absolute() or '..' in path.parts or m.name in seen or not (m.isfile() or m.isdir()):
                raise ValueError('unsafe npm CLI archive member: '+m.name)
            seen.add(m.name)
        t.extractall(out,filter='data')
    npm=json.loads((out/'package/package.json').read_text(encoding='utf8'))
    if npm.get('name')!='npm' or npm.get('version')!='12.2.3':
        raise ValueError('npm runner identity mismatch')

def prepare(out,source=None):
    spec=json.loads(SPEC.read_text(encoding='utf8'))
    if out.exists() or out.is_symlink():
        raise ValueError('private input output must not exist')
    out.parent.mkdir(parents=True,exist_ok=True)
    budget=FetchBudget()
    with tempfile.TemporaryDirectory(prefix='leindex-inputs-',dir=out.parent) as scratch:
        dest=Path(scratch)/'result';dest.mkdir()
        for sub in ('archives','wheels','npm','native-root'):
            (dest/sub).mkdir()
        for row in spec['archive_assets']:
            name=row['name'];sha=row['digest'].removeprefix('sha256:');file=dest/'archives'/name
            if source:validate_local(source/'archives'/name,sha,row['size']);shutil.copyfile(source/'archives'/name,file)
            else:get(row['browser_download_url'],file,sha,row['size'],budget=budget)
        published={name.lstrip('*'):sha for sha,name in (line.split() for line in (dest/'archives/SHA256SUMS').read_text(encoding='utf8').splitlines())}
        reviewed={r['name']:r['digest'].removeprefix('sha256:') for r in spec['archive_assets'] if r['name']!='SHA256SUMS'}
        if published!=reviewed:raise ValueError('release SHA256SUMS differs from reviewed archive list')
        native=spec['native_root_license'];file=dest/'native-root'/native['name']
        if source:validate_local(source/'native-root'/native['name'],native['sha256'],native['size']);shutil.copyfile(source/'native-root'/native['name'],file)
        else:get(native['url'],file,native['sha256'],native['size'],budget=budget)
        for row in spec['wheels']:
            name=row['filename'];file=dest/'wheels'/name
            if source:validate_local(source/'wheels'/name,row['sha256'],row['size']);shutil.copyfile(source/'wheels'/name,file)
            else:get(row['url'],file,row['sha256'],row['size'],budget=budget)
        row=spec['npm'];name=row['filename'];file=dest/'npm'/name
        if source:validate_local(source/'npm'/name,row['sha256'],integrity=row['integrity']);shutil.copyfile(source/'npm'/name,file)
        else:get(row['url'],file,row['sha256'],integrity=row['integrity'],budget=budget)
        extract_npm(file,dest/'npm')
        if out.exists() or out.is_symlink():raise ValueError('private input output appeared during staging')
        dest.rename(out)
    print('Verified four native release archives, publisher checksum file, four exact wheels, and official npm 12.2.3 runner')

def main():
    p=argparse.ArgumentParser();p.add_argument('--out',type=Path,required=True);mode=p.add_mutually_exclusive_group();mode.add_argument('--verified-local',type=Path,help='recheck local input bodies without network');mode.add_argument('--extract-npm-only',type=Path,help='verify and extract exact sealed npm runner without network')
    a=p.parse_args()
    try:
        if a.extract_npm_only:
            spec=json.loads(SPEC.read_text(encoding='utf8'))['npm'];validate_local(a.extract_npm_only,spec['sha256'],integrity=spec['integrity'])
            a.out.mkdir(parents=True,exist_ok=False);extract_npm(a.extract_npm_only,a.out)
        else:prepare(a.out,a.verified_local)
    except (ValueError,OSError,tarfile.TarError) as e:p.exit(1,str(e)+'\n')
if __name__=='__main__':main()
