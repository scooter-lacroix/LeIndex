#!/usr/bin/env python3
"""The private forward packaging candidate has no publication-ready path."""
import argparse,json
from pathlib import Path

def read_review(path):
    review=json.loads(path.read_text(encoding='utf8'))
    if review.get('schema')!='leindex-v2.2.1-rust-distribution-review/v1' or review.get('native_source_commit')!='d49fa5e094f138a6e332ae6f1b704b5a5f87617b':
        raise ValueError('Rust distribution review manifest identity mismatch')
    rows=review.get('sources')
    if not isinstance(rows,list) or len(rows)!=429:
        raise ValueError('Rust distribution review manifest must enumerate all 429 observed registry identities')
    allowed={'linux-x64','linux-arm64','darwin-arm64','win32-x64'}
    ids=set()
    counts={t:0 for t in allowed}
    for p in rows:
        ident=(p['name'],p['version'],p['source_checksum'])
        if ident in ids or len(ident[2])!=64 or any(x not in '0123456789abcdef' for x in ident[2]):
            raise ValueError('duplicate or invalid Rust source identity')
        ids.add(ident)
        if not isinstance(p.get('targets'),list) or not p['targets'] or set(p['targets'])-allowed or len(set(p['targets']))!=len(p['targets']):
            raise ValueError('Rust source target coverage invalid')
        for t in p['targets']:counts[t]+=1
        if p.get('decision')!='UNREVIEWED':
            raise ValueError('this source-only candidate does not admit reviewed decisions or publishable pack preparation')
    if counts!={'linux-x64':397,'linux-arm64':397,'darwin-arm64':399,'win32-x64':410}:
        raise ValueError('Rust source target counts differ from exact release build witness')
    if review.get('status')!='UNREVIEWED_DO_NOT_PUBLISH' or review.get('reviewed_notices')!=[]:
        raise ValueError('this source-only candidate has no approved Rust notice closure')
    return {'status':review['status'],'observedRegistrySources':len(ids),'targetCounts':counts,
            'reviewedNoticeCount':0,'publicationPermitted':False}

def require_publication_ready(path):
    read_review(path)
    raise ValueError('Refusing publication: Rust/static dependency notice review is unreviewed; this source-only candidate has no publication-ready mode')

def main():
    p=argparse.ArgumentParser()
    p.add_argument('--manifest',type=Path,default=Path(__file__).resolve().with_name('rust-notice-review.json'))
    p.add_argument('--require-publication-ready',action='store_true')
    a=p.parse_args()
    try:
        if a.require_publication_ready:require_publication_ready(a.manifest)
        print(json.dumps(read_review(a.manifest),sort_keys=True))
    except (ValueError,OSError,KeyError,TypeError) as e:p.exit(1,str(e)+'\n')
if __name__=='__main__':main()
