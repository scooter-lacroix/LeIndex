#!/usr/bin/env python3
"""Fetch only the exact published native release, reviewed wheel and npm CLI inputs.
Read-only HTTP GET. No install/publish, no registry/settings mutation, no credentials."""
import argparse,base64,hashlib,json,os,shutil,stat,tarfile,tempfile,urllib.request
from pathlib import Path

SPEC=Path(__file__).resolve().with_name('private-inputs-lock.json')

def fingerprint(p):
    h=hashlib.sha256();s=hashlib.sha512();size=0
    with p.open('rb') as f:
        for b in iter(lambda:f.read(512*1024),b''):
            h.update(b);s.update(b);size+=len(b)
    return h.hexdigest(),'sha512-'+base64.b64encode(s.digest()).decode(),size

def get(url,destination,expected_sha,size=None,integrity=None):
    with urllib.request.urlopen(url,timeout=90) as stream,destination.open('xb') as f:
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
    with tempfile.TemporaryDirectory(prefix='leindex-inputs-',dir=out.parent) as scratch:
        dest=Path(scratch)/'result';dest.mkdir()
        for sub in ('archives','wheels','npm','native-root'):
            (dest/sub).mkdir()
        for row in spec['archive_assets']:
            name=row['name'];sha=row['digest'].removeprefix('sha256:');file=dest/'archives'/name
            if source:validate_local(source/'archives'/name,sha,row['size']);shutil.copyfile(source/'archives'/name,file)
            else:get(row['browser_download_url'],file,sha,row['size'])
        published={name.lstrip('*'):sha for sha,name in (line.split() for line in (dest/'archives/SHA256SUMS').read_text(encoding='utf8').splitlines())}
        reviewed={r['name']:r['digest'].removeprefix('sha256:') for r in spec['archive_assets'] if r['name']!='SHA256SUMS'}
        if published!=reviewed:raise ValueError('release SHA256SUMS differs from reviewed archive list')
        native=spec['native_root_license'];file=dest/'native-root'/native['name']
        if source:validate_local(source/'native-root'/native['name'],native['sha256'],native['size']);shutil.copyfile(source/'native-root'/native['name'],file)
        else:get(native['url'],file,native['sha256'],native['size'])
        for row in spec['wheels']:
            name=row['filename'];file=dest/'wheels'/name
            if source:validate_local(source/'wheels'/name,row['sha256'],row['size']);shutil.copyfile(source/'wheels'/name,file)
            else:get(row['url'],file,row['sha256'],row['size'])
        row=spec['npm'];name=row['filename'];file=dest/'npm'/name
        if source:validate_local(source/'npm'/name,row['sha256'],integrity=row['integrity']);shutil.copyfile(source/'npm'/name,file)
        else:get(row['url'],file,row['sha256'],integrity=row['integrity'])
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
