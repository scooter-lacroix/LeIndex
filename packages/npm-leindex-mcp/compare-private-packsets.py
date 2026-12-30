#!/usr/bin/env python3
"""Compare the text-only preparation manifest to local private pack contents.
Archives are regenerated locally on each host, never distributed as CI artifacts."""
import json,sys
from pathlib import Path

def compare(a,b):
    for k in ('schema','sourceRevision','sourcePatchSha256','nativeVersion','packageVersion','npm','publicationPermitted'):
        if a.get(k)!=b.get(k):raise ValueError('prepared/local packset identity mismatch: '+k)
    if a['publicationPermitted'] is not False or set(a['packs'])!=set(b['packs']):
        raise ValueError('unsafe or incomplete private packset')
    out={}
    for slug, left in a['packs'].items():
        right=b['packs'][slug]
        for key in ('filename','packageName','packageVersion','members'):
            if left[key]!=right[key]:raise ValueError('prepared/local pack member identity differs: '+slug+'/'+key)
        out[slug]={'preparedArchiveSha256':left['sha256'],'localArchiveSha256':right['sha256'],
                   'archiveBytesEqualByHash':left['sha256']==right['sha256'],'exactMemberBytesEqual':True}
    return {'sourceRevision':a['sourceRevision'],'publicationPermitted':False,'packs':out}
if __name__=='__main__':
    try:
        a,b=[json.loads(Path(x).read_text(encoding='utf8')) for x in sys.argv[1:]]
        print(json.dumps(compare(a,b),indent=2,sort_keys=True))
    except (OSError,ValueError,KeyError,TypeError) as e:sys.exit(str(e))
