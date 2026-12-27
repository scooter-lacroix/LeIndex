#!/usr/bin/env python3
"""Seal only private, verified native npm packsets; no registry publication."""
import argparse,base64,hashlib,json,os,shutil,subprocess,tarfile,tempfile
from pathlib import Path,PurePosixPath

TARGETS={'linux-x64-gnu':'linux-x64','linux-arm64-gnu':'linux-arm64','darwin-arm64':'darwin-arm64','win32-x64':'win32-x64'}
MCP_DIR=Path(__file__).resolve().parent

def metric(path):
    h=hashlib.sha256();s=hashlib.sha512();size=0
    with path.open('rb') as f:
        for b in iter(lambda:f.read(512*1024),b''):h.update(b);s.update(b);size+=len(b)
    return {'sha256':h.hexdigest(),'integrity':'sha512-'+base64.b64encode(s.digest()).decode(),'bytes':size}

def require(x,why):
    if not x:raise ValueError(why)

def pack_members(arc,stage):
    with tarfile.open(arc,'r:gz') as t:
        seen=set();data={}
        for m in t:
            rel=PurePosixPath(m.name)
            require(m.isreg() and rel.parts and rel.parts[0]=='package' and '..' not in rel.parts and m.name not in seen,'unexpected tar member: '+m.name)
            seen.add(m.name);name=PurePosixPath(*rel.parts[1:]).as_posix()
            source=stage/name
            require(source.is_file() and not source.is_symlink(),'tar member outside regular staged files: '+name)
            b=t.extractfile(m).read();require(hashlib.sha256(b).hexdigest()==metric(source)['sha256'] and len(b)==source.stat().st_size,'tar/stage byte mismatch: '+name)
            data[name]={'sha256':hashlib.sha256(b).hexdigest(),'bytes':len(b)}
        return data

def expected_metadata(stage,slug,wrapper,native_lock):
    m=json.loads((stage/'package.json').read_text(encoding='utf8'))
    require(m.get('private') is True,'unreviewed package is not private')
    require(m['version']==wrapper['version'],'staged package version mismatch')
    if slug=='wrapper':
        require(m==wrapper and m['optionalDependencies']=={v['name']:wrapper['version'] for v in native_lock['targets'].values()},'staged wrapper pin changed')
        return m, {'package.json',*wrapper['files']}
    target=TARGETS[slug];pin=native_lock['targets'][target]
    require(m['name']==pin['name'] and m['os']==[target.split('-')[0]] and m['cpu']==[target.split('-')[1]],'native npm package identity mismatch')
    require((m.get('libc')==['glibc']) if target.startswith('linux-') else 'libc' not in m,'native ABI manifest mismatch')
    manifest=json.loads((stage/'manifest.json').read_text(encoding='utf8'));notices=json.loads((stage/'NOTICE-STAGE.json').read_text(encoding='utf8'))
    require(manifest['archiveSha256']==pin['archiveSha256'] and manifest['payload']==pin['payload'] and manifest['target']==target and manifest['package']==pin['name'] and manifest['version']==wrapper['version'],'native archive/payload identity mismatch')
    require(manifest['distributionReview']['publicationPermitted'] is False and notices['distributionReview']==manifest['distributionReview'] and notices['target']==target,'unreviewed notice gate missing')
    require(manifest['noticeStage']==notices['notices'],'staged notice manifest mismatch')
    require({'licenses/leindex/LICENSE','licenses/onnxruntime/LICENSE','licenses/onnxruntime/ThirdPartyNotices.txt'}<=set(notices['notices']),'exact staged wheel/root notices missing')
    for rel,e in {**pin['payload'],**notices['notices']}.items():
        src=stage/rel
        actual=metric(src);require(actual['sha256']==e['sha256'] and actual['bytes']==e.get('size',e.get('bytes')),'staged file hash mismatch: '+rel)
    return m,{'package.json','LICENSE','manifest.json','NOTICE-STAGE.json',*pin['payload'],*notices['notices']}

def make_packs(stage,output,npm_cli,revision=None,patch_sha=None):
    require(not output.exists() and not output.is_symlink(),'pack output exists')
    require((isinstance(revision,str) and len(revision)==40 and all(c in '0123456789abcdef' for c in revision) and patch_sha is None) or (isinstance(patch_sha,str) and len(patch_sha)==64 and all(c in '0123456789abcdef' for c in patch_sha) and revision is None),'require either exact CI candidate commit or explicit local patch hash')
    wrapper=json.loads((MCP_DIR/'package.json').read_text(encoding='utf8'))
    native_lock=json.loads((MCP_DIR/'native-lock.json').read_text(encoding='utf8'))
    output.parent.mkdir(parents=True,exist_ok=True)
    node=shutil.which('node');require(node is not None,'Node unavailable')
    with tempfile.TemporaryDirectory(prefix='li-pack-',dir=output.parent) as scratch:
        root=Path(scratch);result=root/'result';result.mkdir()
        home=root/'home';home.mkdir();userconfig=home/'empty-user.npmrc';globalconfig=home/'empty-global.npmrc';userconfig.touch();globalconfig.touch()
        # npm pack offline, isolated, no externally injected lifecycle or registry options.
        env={k:v for k,v in os.environ.items() if k.upper() in ('PATH','SYSTEMROOT','WINDIR','COMSPEC','PATHEXT','SYSTEMDRIVE','OS','TEMP','TMP')}
        env.update({'HOME':str(home),'USERPROFILE':str(home),'APPDATA':str(home),'LOCALAPPDATA':str(home),
                    'NPM_CONFIG_USERCONFIG':str(userconfig),'NPM_CONFIG_GLOBALCONFIG':str(globalconfig),'NPM_CONFIG_CACHE':str(home/'cache')})
        version=subprocess.check_output([node,str(npm_cli),'--version'],env=env,text=True).strip()
        require(version=='12.2.3','wrong pinned npm runner: '+version)
        manifest={'schema':'leindex-private-native-packset/v1','sourceRevision':revision,'sourcePatchSha256':patch_sha,'nativeVersion':'2.2.1','packageVersion':wrapper['version'],'npm':version,'publicationPermitted':False,'packs':{}}
        for slug in ['wrapper',*TARGETS]:
            sub=stage/slug;m,names=expected_metadata(sub,slug,wrapper,native_lock)
            raw=subprocess.check_output([node,str(npm_cli),'pack','--offline','--json','--pack-destination',str(result),str(sub)],env=env,text=True)
            report=json.loads(raw)
            require(isinstance(report,dict) and list(report)==[m['name']],'unexpected npm 12 pack report shape')
            entry=report[m['name']];archive=result/entry['filename']
            members=pack_members(archive,sub)
            require(set(members)==names,'unexpected/missing packed files: '+str(set(members)^names))
            fp=metric(archive);require(fp['integrity']==entry['integrity'],'npm pack SRI mismatch')
            manifest['packs'][slug]={'filename':archive.name,'packageName':m['name'],'packageVersion':m['version'],**fp,'members':members}
        (result/'packset.json').write_text(json.dumps(manifest,sort_keys=True,indent=2)+'\n',encoding='utf8')
        require(not output.exists() and not output.is_symlink(),'pack output appeared during preparation')
        result.rename(output)
    print('Verified five private native packs; publication is not permitted')

if __name__=='__main__':
    p=argparse.ArgumentParser();p.add_argument('--stage',type=Path,required=True);p.add_argument('--out',type=Path,required=True);p.add_argument('--npm-cli',type=Path,required=True);source=p.add_mutually_exclusive_group(required=True);source.add_argument('--source-revision');source.add_argument('--source-patch-sha')
    a=p.parse_args()
    try:make_packs(a.stage.resolve(),a.out.absolute(),a.npm_cli.resolve(),a.source_revision,a.source_patch_sha)
    except (ValueError,OSError,subprocess.CalledProcessError,tarfile.TarError) as e:p.exit(1,str(e)+'\n')
