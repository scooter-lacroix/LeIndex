#!/usr/bin/env python3
"""Stage only the byte-proven v2.2.1 native root and wheel-supplied notices.
No network, publication, inferred license claims, or execution of native code.
This is NOT an approval for shipping the binary's complete dependency closure.
"""
import argparse,base64,csv,email,hashlib,io,json,os,stat,tempfile,zipfile
from pathlib import Path,PurePosixPath

SPEC=Path(__file__).resolve().with_name('ort-notice-lock.json')

def digest(path):
    h=hashlib.sha256()
    with path.open('rb') as f:
        for b in iter(lambda:f.read(512*1024),b''):h.update(b)
    return {'sha256':h.hexdigest(),'bytes':path.stat().st_size}

def metric(b):return {'sha256':hashlib.sha256(b).hexdigest(),'bytes':len(b)}

def expected(e):return {'sha256':e['sha256'],'bytes':e['bytes']}

def require(value,reason):
    if not value:raise ValueError(reason)

def read_exact(z,name):
    m=[m for m in z.infolist() if m.filename==name]
    require(len(m)==1 and not m[0].is_dir() and stat.S_IFMT(m[0].external_attr >> 16) in (0,stat.S_IFREG),f'nonordinary or duplicate wheel member: {name}')
    return z.read(m[0])

def check_record(records,name,content):
    h='sha256='+base64.urlsafe_b64encode(hashlib.sha256(content).digest()).decode().rstrip('=')
    require(records.get(name)==(h,str(len(content))),f'wheel RECORD mismatch: {name}')

def safe_rel(s):
    p=PurePosixPath(s)
    require(not p.is_absolute() and p.parts and '..' not in p.parts and '\\' not in s and p.as_posix()==s and p.parts[0]=='licenses',f'invalid notice destination: {s}')
    return p

def stage(spec, wheels, native_lock_path, root_license_path, output):
    require(not output.exists() and not output.is_symlink(),'output must be a new path')
    require(spec['schema']=='leindex-v2.2.1-wheel-notice-provenance/v1','unsupported notice spec schema')
    require(set(spec['targets'])=={'linux-x64','linux-arm64','darwin-arm64','win32-x64'},'wrong target set')
    require(digest(native_lock_path)==expected(spec['native_lock']),'wrapper native pin bytes differ')
    require(digest(root_license_path)==expected(spec['source_license']),'native root LICENSE bytes differ')
    license_bytes=root_license_path.read_bytes()
    native=json.loads(native_lock_path.read_text())
    require(native['nativeVersion']=='2.2.1' and set(native['targets'])==set(spec['targets']),'wrong native version/target set')
    staged={}
    # Validate every target and collect the bounded notices before creating final output.
    for target,t in spec['targets'].items():
        np=native['targets'][target]
        require(np['archiveSha256']==t['archive_sha256'],'wrong release archive pin: '+target)
        w=t['wheel'];fname=w['filename']
        require(PurePosixPath(fname).name==fname and fname.endswith('.whl') and not w['yanked'],'wrong/yanked wheel identity: '+target)
        path=wheels/fname
        require(digest(path)=={'sha256':w['sha256'],'bytes':w['size']},'wheel SHA/size mismatch: '+target)
        with zipfile.ZipFile(path) as z:
            md=t['wheel_metadata'];meta=read_exact(z,md['member'])
            require(metric(meta)==expected(md),'wheel metadata hash mismatch')
            message=email.message_from_bytes(meta)
            require(message['Name']==md['name']==w['project'] and message['Version']==md['version']==w['version'],'wheel name/version mismatch')
            require(message['License']==md['license_declared'] and (message.get_all('License-File') or [])==md['license_files_declared'],'wheel license metadata mismatch')
            rec=t['record'];raw=read_exact(z,rec['member'])
            require(metric(raw)==expected(rec),'wheel RECORD hash mismatch')
            records={}
            for name,h,size in csv.reader(io.StringIO(raw.decode('utf8'))):
                require(name not in records,'duplicate wheel RECORD path')
                records[name]=(h,size)
            require(set(t['library_members'])=={k for k in np['payload'] if k.startswith('lib/')},'wrong native library set')
            for rel,info in t['library_members'].items():
                data=read_exact(z,info['member'])
                require(metric(data)==expected(info)=={'sha256':np['payload'][rel]['sha256'],'bytes':np['payload'][rel]['size']},'wheel-native library mismatch: '+rel)
                check_record(records,info['member'],data)
            files={'licenses/leindex/LICENSE':license_bytes}
            for member,n in t['notice_files'].items():
                data=read_exact(z,member)
                require(metric(data)==expected(n),'wheel notice byte mismatch: '+member)
                check_record(records,member,data)
                dest=safe_rel(n['destination']).as_posix()
                require(dest not in files,'duplicate notice destination')
                files[dest]=data
            require({'licenses/onnxruntime/LICENSE','licenses/onnxruntime/ThirdPartyNotices.txt'}<=set(files),'missing expected ORT notices')
            if target=='linux-x64':require('licenses/onnxruntime/AMD-wheel-dist-info-LICENSE.txt' in files,'missing AMD wheel-specific License-File')
            staged[target]=files
    output.parent.mkdir(parents=True,exist_ok=True)
    with tempfile.TemporaryDirectory(prefix='leindex-notices-',dir=output.parent) as scratch:
        root=Path(scratch)/'result';root.mkdir()
        receipt={'schema':'leindex-v221-wheel-notice-stage/v1','release_tag':spec['release_tag'],'tested_native_source_commit':spec['source_commit'],
                 'scope':'wheel-supplied notices and native root LICENSE only; Rust/static third-party closure unreviewed; not publication approval','targets':{}}
        for target,files in staged.items():
            receipt['targets'][target]={}
            for rel,data in files.items():
                dest=root/target/rel
                dest.parent.mkdir(parents=True,exist_ok=True);dest.write_bytes(data)
                receipt['targets'][target][rel]=metric(data)
        (root/'NOTICE-STAGE.json').write_text(json.dumps(receipt,sort_keys=True,indent=2)+'\n')
        # Destination was checked absent before any writes. No overwrite of an existing result.
        require(not output.exists() and not output.is_symlink(),'output appeared during staging')
        root.rename(output)
    return receipt

def main():
    p=argparse.ArgumentParser()
    p.add_argument('--wheels',type=Path,required=True)
    p.add_argument('--native-lock',type=Path,required=True)
    p.add_argument('--root-license',type=Path,required=True)
    p.add_argument('--out',type=Path,required=True)
    a=p.parse_args()
    try:result=stage(json.loads(SPEC.read_text()),a.wheels,a.native_lock,a.root_license,a.out)
    except (ValueError,OSError,KeyError,zipfile.BadZipFile) as error:p.exit(1,str(error)+'\n')
    print('Verified and staged',sum(len(t) for t in result['targets'].values()),'exact notice entries; full distribution closure remains unreviewed')
if __name__=='__main__':main()
