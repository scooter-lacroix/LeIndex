#!/usr/bin/env python3
"""Recheck and materialize private *unreviewed* Rust notice candidates.
No network, source execution, packaging, inferred license grants, or legal approval.
Inputs are the exact Cargo.lock, actual build-derived identities and verified archive inventory.
"""
import argparse,hashlib,json,stat,tarfile,tomllib
from pathlib import Path,PurePosixPath

def require(ok,why):
    if not ok:raise ValueError(why)

def metrics(b):return {'sha256':hashlib.sha256(b).hexdigest(),'bytes':len(b)}

def filehash(p):
    h=hashlib.sha256()
    with p.open('rb') as f:
        for b in iter(lambda:f.read(512*1024),b''):h.update(b)
    return h.hexdigest()

def relpath(s):
    p=PurePosixPath(s)
    require(not p.is_absolute() and p.parts and '..' not in p.parts and '\\' not in s and p.as_posix()==s and all(':' not in q for q in p.parts),'unsafe source member')
    return p

def check_and_materialize(lock,compiler,inventory,archives,supplemental,upstream_manifest,out):
    require(not out.exists() and not out.is_symlink(),'new corpus destination required')
    by_id={}
    for p in tomllib.loads(lock.read_text())['package']:
        if p.get('source')=='registry+https://github.com/rust-lang/crates.io-index':
            key=(p['name'],p['version'])
            require(key not in by_id,'ambiguous registry identity')
            by_id[key]=p
    compiled={}
    for row in json.loads(compiler.read_text()):
        target=row['target']
        for ident in row['compiler_identities']:
            name,ver=ident.rsplit('@',1)
            if (name,ver)==('leindex','2.2.1'):continue
            require((name,ver) in by_id,'compiled source not in lock')
            compiled.setdefault((name,ver),set()).add(target)
    rows=json.loads(inventory.read_text())
    keys=[(p['name'],p['version']) for p in rows]
    require(set(keys)==set(compiled) and len(keys)==len(set(keys)),'inventory must exactly cover every observed registry source')
    supplemental_rows=json.loads(upstream_manifest.read_text())
    ext={}
    for x in supplemental_rows:
        key=(x['name'],x['version']);require(key in compiled,'source supplement outside inventory')
        ext.setdefault(key,[]).append(x)
    # Verify all inputs, including raw declared metadata and the upstream VCS origin,
    # before materializing any candidate notices.
    payload={}
    report=[]
    for p in rows:
        n,v=p['name'],p['version'];key=(n,v);root=f'{n}-{v}'
        require(relpath(root).name==root,'unsafe crate identity')
        source=by_id[key];require(p['status']=='source-verified-unreviewed' and source['checksum']==p['sha256'] and source['source']==p['source'] and set(p['targets'])==compiled[key],'source identity or target mismatch: '+root)
        archive=archives/(root+'.crate')
        require(filehash(archive)==source['checksum'] and archive.stat().st_size==p['archive_bytes'],'archive SHA/size mismatch: '+root)
        kept={}
        with tarfile.open(archive,'r:gz') as t:
            members={}
            for m in t.getmembers():
                if not m.isreg():continue
                full=PurePosixPath(m.name)
                if full.parts and full.parts[0]==root and not full.is_absolute() and '..' not in full.parts:
                    relative=PurePosixPath(*full.parts[1:]).as_posix()
                    require(relative not in members,'duplicate notice source path')
                    members[relative]=m
            meta=tomllib.loads(t.extractfile(members['Cargo.toml']).read().decode('utf8'))['package']
            require((meta['name'],meta['version'])==key and meta.get('license')==p['license_expression_declared'] and meta.get('license-file')==p['license_file_declared'],'license declaration mismatch: '+root)
            for rel,expected in p['notice_candidates'].items():
                safe=relpath(rel)
                require(rel in members,'notice candidate is not an ordinary archive member')
                data=t.extractfile(members[rel]).read()
                require(metrics(data)==expected,'notice member digest mismatch: '+root+'/'+rel)
                dest=str(PurePosixPath(root,'registry',safe))
                require(dest not in payload,'duplicate payload destination')
                payload[dest]=data;kept[dest]=expected
            if key in ext:
                require('.cargo_vcs_info.json' in members,'no crate-publisher VCS evidence for supplemental source')
                vcs=json.loads(t.extractfile(members['.cargo_vcs_info.json']).read())
                for e in ext[key]:
                    require(vcs['git']['sha1']==e['commit'],'supplemental source commit mismatch: '+root)
                    rel=relpath(e['path']);f=supplemental/root/str(rel)
                    data=f.read_bytes()
                    require(metrics(data)=={'sha256':e['sha256'],'bytes':e['bytes']},'supplemental source digest mismatch')
                    gitblob=hashlib.sha1(b"blob %d\x00"%len(data)+data).hexdigest()
                    require(gitblob==e['blob'],'supplemental source Git blob mismatch')
                    dest=str(PurePosixPath(root,'upstream',rel));require(dest not in payload,'duplicate supplemental path')
                    payload[dest]=data;kept[dest]=metrics(data)
        source_text_status='registry-notice-candidates' if p['notice_candidates'] else ('exact-upstream-license-candidate' if any(x['role']=='exact-upstream-license-candidate' for x in ext.get(key,[])) else ('upstream-guidance-not-full-license-text' if ext.get(key) else 'no-exact-notice-text-found'))
        report.append({'identity':root,'archive_sha256':source['checksum'],'targets':sorted(compiled[key]),'declared_license':p['license_expression_declared'],'declared_license_file':p['license_file_declared'],'source_text_status':source_text_status,'decision':'UNREVIEWED','candidate_files':kept})
    out.mkdir(parents=True,exist_ok=False)
    for rel,data in sorted(payload.items()):
        p=out/rel;p.parent.mkdir(parents=True,exist_ok=True);p.write_bytes(data)
    result={'schema':'leindex-rust-notice-review-corpus/v1','review_status':'UNREVIEWED_DO_NOT_PACKAGE','scope':'all observed compiled registry inputs, including build-time/proc-macro packages; NOT a linked-component legal determination','rows':report}
    (out/'REVIEW-INDEX.json').write_text(json.dumps(result,sort_keys=True,indent=2)+'\n')
    print('Verified',len(report),'crate source archives and materialized',len(payload),'candidate notices, pending independent selection and distribution review')
    return result

def main():
    p=argparse.ArgumentParser()
    for arg in ('lock','compiler','inventory','archives','supplemental','upstream-manifest','out'):p.add_argument('--'+arg,type=Path,required=True)
    a=p.parse_args()
    try:check_and_materialize(a.lock,a.compiler,a.inventory,a.archives,a.supplemental,a.upstream_manifest,a.out)
    except (ValueError, OSError, KeyError, tarfile.TarError) as e:p.exit(1,str(e)+'\n')
if __name__=='__main__':main()
