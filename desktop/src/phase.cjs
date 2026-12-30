// SPDX-License-Identifier: LicenseRef-MITNC-1.0
const path = require('node:path');
const fs = require('node:fs/promises');
const { scanDirectory, readFile, relative } = require('./workspace.cjs');
const { Mcp } = require('./engine.cjs');

const MAX_COPY_FILES = 240;
const MAX_COPY_BYTES = 24 * 1024 * 1024;
const MAX_VISITS = 2400;
const EXTENSIONS = /\.(rs|py|pyi|go|js|mjs|cjs|jsx|ts|tsx|java|kt|kts|c|h|cc|cpp|hpp|cs|rb|php|lua|swift|sh|bash|ex|exs|erl|zig|dart|r|scala|json|yml|yaml|toml|css|html|svelte|sql|md|txt)$/i;

async function snapshot(workspace, dir, target, signal) {
  const folders = target?.file ? [] : [target?.relative || ''];
  const paths = new Set();
  let bytes=0, limited=false, skipped=0, visited=0;
  const check = () => { if (signal.aborted) throw Error('Phase analysis canceled.'); };
  const copy = async value => {
    check();
    if (paths.size >= MAX_COPY_FILES || bytes >= MAX_COPY_BYTES) { limited=true; return; }
    if ((!target?.file && !EXTENSIONS.test(value))) { skipped++; return; }
    let file;
    try { file = await readFile(workspace,value); }
    catch (error) {
      if (target?.file) throw error;
      skipped++; return;
    }
    const cost = Buffer.byteLength(file.content,'utf8');
    if (bytes+cost > MAX_COPY_BYTES) { limited=true; return; }
    const dest = path.join(dir,...relative(value));
    await fs.mkdir(path.dirname(dest),{recursive:true,mode:0o700});
    await fs.writeFile(dest,file.content,{mode:0o600,flag:'wx'});
    paths.add(value);
    bytes+=cost;
  };
  if (target?.file) await copy(target.relative);
  while (folders.length && !limited) {
    check();
    const directory=folders.shift();
    const children=await scanDirectory(workspace,directory);
    if(children.truncated) limited=true;
    for(const row of children.files) {
      check();
      if(++visited>MAX_VISITS) {limited=true;break;}
      if(row.type==='directory') folders.push(row.path);
      else await copy(row.path);
      if(paths.size>=MAX_COPY_FILES) {limited=true;break;}
    }
  }
  if(!paths.size) throw Error('No source files are eligible for the analysis snapshot.');
  return {paths,bytes,skipped,limited};
}

function portableId(raw, scratch, scope, allowed) {
  if(typeof raw!=='string') return null;
  const prefix=scratch+path.sep;
  let node=raw.startsWith(prefix)?raw.slice(prefix.length):raw;
  const sep=node.indexOf(':');
  if(sep<1) return null;
  let file=node.slice(0,sep).replaceAll(path.sep,'/');
  if(!allowed.has(file) && scope) file=scope+'/'+file;
  if(!allowed.has(file)) return null;
  const name=node.slice(sep+1).replace(/^:/,'');
  if(!name||name.startsWith('__external__')) return null;
  return {path:file,name:name.slice(0,512)};
}

const num=value=>Number.isFinite(value)?value:0;
const arr=value=>Array.isArray(value)?value:[];
const text=(value,max=1400)=>typeof value==='string'?value.slice(0,max):'';

async function runPhaseSnapshot({ workspace, target, requestedPhase, engine, home, signal }) {
  const parent=path.join(home,'phase-snapshots');
  await fs.mkdir(parent,{recursive:true,mode:0o700});
  const scratch=await fs.mkdtemp(path.join(parent,'analysis-'));
  let session, cancel;
  try {
    const copied=await snapshot(workspace,scratch,target,signal);
    if(signal.aborted) throw Error('Phase analysis canceled.');
    session=new Mcp(engine,scratch,home);
    cancel=()=>session.close();
    signal.addEventListener('abort',cancel,{once:true});
    const data=await session.tool('leindex_analyze',{
      mode:'phase',phase:requestedPhase,format:'balanced',
      max_files:MAX_COPY_FILES,max_chars:12000,max_latency_ms:10000,top_n:16,
      project_path:scratch,tier:'l2',
      ...(target?.relative?{path:target.relative}:{})
    });
    if(signal.aborted) throw Error('Phase analysis canceled.');
    const scope=target?.file?target.relative.split('/').slice(0,-1).join('/'):target?.relative;
    const entries=arr(data.phase3?.entry_points).slice(0,30).map(node=>portableId(node,scratch,scope,copied.paths)).filter(Boolean);
    const hotspots=arr(data.phase4?.hotspots).slice(0,20).map(row=>{
      const node=portableId(row?.node_id,scratch,scope,copied.paths);
      return node&&{...node,complexity:num(row.complexity),impact:num(row.impact_size)};
    }).filter(Boolean);
    const recommendations=arr(data.phase5?.recommendations).slice(0,12).map(row=>({
      message:text(row?.message).split(scratch+path.sep).join(''),
      rationale:text(row?.rationale),confidence:text(row?.confidence,60)
    }));
    return {
      copied:copied.paths.size,skipped:copied.skipped,limited:copied.limited,
      complete:data.complete===true,steps:arr(data.executed_phases).filter(x=>Number.isInteger(x)&&x>=1&&x<=5),
      parse:data.phase1?{files:num(data.phase1.total_files),signatures:num(data.phase1.signatures),failures:num(data.phase1.parse_failures)}:null,
      imports:data.phase2?{internal:num(data.phase2.internal_import_edges),external:num(data.phase2.external_import_edges),unresolved:num(data.phase2.unresolved_modules)}:null,
      entries,impacted:num(data.phase3?.impacted_nodes),hotspots,recommendations,
    };
  } catch(e) {
    if(signal.aborted) throw Error('Phase analysis canceled.');
    throw e;
  } finally {
    if(cancel) signal.removeEventListener('abort',cancel);
    if(session) {
      const closed=session.child.exitCode===null&&session.child.signalCode===null
        ?new Promise(resolve=>session.child.once('close',resolve)):null;
      session.close();
      if(closed) await closed;
    }
    await fs.rm(scratch,{recursive:true,force:true,maxRetries:2});
  }
}
module.exports={runPhaseSnapshot};
