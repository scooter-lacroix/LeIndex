// SPDX-License-Identifier: LicenseRef-MITNC-1.0
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs/promises');
const path = require('node:path');
const os = require('node:os');
const { execFileSync } = require('node:child_process');
const { WorkspaceService } = require('../src/service.cjs');

const binary = process.env.LEINDEX_TEST_BINARY;
async function fixture(t, progress) {
  const dir = await fs.mkdtemp(path.join(os.tmpdir(),'leindex-desktop-e2e-'));
  const root = path.join(dir,'source library');
  await fs.cp(path.resolve(__dirname,'fixtures/library'),root,{recursive:true});
  execFileSync('git',['init','--quiet'],{cwd:root});
  execFileSync('git',['add','--','src','spec'],{cwd:root});
  const svc = new WorkspaceService(path.join(dir,'profile'),progress);
  t.after(async () => { svc.close(); await fs.rm(dir,{recursive:true,force:true,maxRetries:3}); });
  await svc.initialize(binary);
  assert.ok(svc.info().engine?.version);
  await svc.open(root);
  const invoke = (name,args = {},confirm) => svc.invoke(name,{ project:svc.info().project?.id,...args },confirm);
  return { svc, dir, root, invoke };
}

test('real CLI and MCP: index, scoped retrieval, dependency graph, review edit, reindex, undo, reconnect',
  { skip: !binary && 'Set LEINDEX_TEST_BINARY to a trusted LeIndex 2.2+ executable', timeout: 95000 }, async t => {
    const { svc, root, invoke } = await fixture(t);
    const absent = await invoke('status'); assert.notEqual(absent.usable,true);
    assert.equal((await invoke('list',{path:'src'})).files.length,2);
    assert.match((await invoke('index')).message,/indexing complete/i);
    const indexed = await invoke('status'); assert.equal(indexed.count,3); assert.equal(indexed.usable,true);
    const results = await invoke('search',{query:'inventory total',mode:'code',scope:'src'});
    assert.ok(results.hits.some(x=>x.name==='inventory_total'&&x.path==='src/inventory.py'));
    assert.ok(results.hits.every(x=>x.path.startsWith('src/')));
    assert.equal(results.backend,'absent');
    const exact = await invoke('search',{query:'inventory_total',mode:'find',scope:'src/inventory.py'});
    assert.ok(exact.hits.length>0);
    assert.ok(exact.hits.every(x=>x.path==='src/inventory.py'));
    const ast = await invoke('search',{query:'inventory_total($X)',mode:'structural',scope:'src',lang:'python'});
    assert.ok(ast.hits.some(x=>x.path==='src/inventory.py'),JSON.stringify(ast));
    assert.equal((await invoke('map')).files.length,3);
    const graph = await invoke('symbol',{symbol:'inventory_total',scope:'src/inventory.py'});
    assert.equal(graph.definition.path,'src/inventory.py');
    assert.ok(graph.callers.some(x=>x.name==='combined_inventory'));
    const impact = await invoke('impact',{symbol:'inventory_total'});
    assert.ok(impact.affected.includes('report_inventory'));
    assert.ok((await invoke('fileSummary',{path:'src/inventory.py'})).symbols.some(x=>x.name==='inventory_total'));
    const cfg = await invoke('agentConfig');
    assert.deepEqual(cfg.mcpServers.leindex.args,['mcp','--project',root]);
    assert.equal(cfg.mcpServers.leindex.env.LEINDEX_FEATURE_REMOTE_EMBEDDINGS,'0');
    await assert.rejects(invoke('run',{command:'echo bad'}),/unknown desktop action/i);
    await assert.rejects(invoke('search',{query:'anything',mode:'find',scope:'../outside'}));
    await invoke('cancelQuery');
    assert.equal((await invoke('status')).count,3);

    const file = await invoke('read',{path:'src/inventory.py'});
    const draft = file.content.replaceAll('inventory_total','warehouse_stock');
    let review = await invoke('preview',{path:file.path,revision:file.revision,draft});
    assert.match(review.diff,/\+def warehouse_stock/);
    assert.deepEqual(await invoke('save',{token:review.token},async()=>false),{canceled:true});
    assert.equal(await fs.readFile(path.join(root,file.path),'utf8'),file.content);
    review = await invoke('preview',{path:file.path,revision:file.revision,draft});
    await invoke('save',{token:review.token},async()=>true);
    assert.equal((await invoke('read',{path:file.path})).canUndo,true);
    assert.equal(svc.info().dirty,true);
    assert.match((await invoke('index')).message,/indexing complete/i);
    assert.equal(svc.info().dirty,false);
    const after = await invoke('symbol',{symbol:'warehouse_stock'});
    assert.equal(after.definition.name,'warehouse_stock');
    await assert.rejects(invoke('symbol',{symbol:'inventory_total'}),/not found/i);

    const restored = await invoke('undo',{path:file.path},async()=>true);
    assert.equal(restored.content,file.content);
    assert.equal(svc.info().dirty,true);
    await invoke('index');
    assert.equal((await invoke('symbol',{symbol:'inventory_total'})).definition.name,'inventory_total');
    assert.equal((await invoke('diagnostics')).backend,'tfidf_only');
    await assert.rejects(svc.invoke('read',{project:'other-id',path:file.path}),/no longer/);
  });

test('canceling the real index subprocess leaves the companion recoverable; metadata links are rejected',
  { skip: !binary && 'Set LEINDEX_TEST_BINARY to a trusted LeIndex 2.2+ executable', timeout: 45000 }, async t => {
    let cancel = true, started = false, invoke;
    const f = await fixture(t,event => {
      if (cancel && event.message.startsWith('Starting')) {
        started=true;
        setTimeout(() => void invoke('cancelIndex'), 25);
      }
    });
    invoke = f.invoke;
    await assert.rejects(invoke('index'),/canceled/i);
    assert.ok(started);
    assert.equal(f.svc.running,null);
    cancel = false;
    assert.match((await invoke('index')).message,/complete/);
    assert.equal((await invoke('status')).count,3);
    if (process.platform!=='win32') {
      const trap = path.join(f.dir,'trap');
      await fs.mkdir(trap);
      await fs.symlink(path.join(f.root,'.leindex'),path.join(trap,'.leindex'));
      await f.svc.open(trap);
      await assert.rejects(invoke('index'),/linked or irregular/);
      const nested=path.join(f.dir,'nested');
      await fs.mkdir(path.join(nested,'.leindex','cas'),{recursive:true});
      await fs.symlink(path.join(f.root,'.leindex','cas'),path.join(nested,'.leindex','cas','escape'));
      await f.svc.open(nested);
      await assert.rejects(invoke('index'),/linked .leindex entry/);
      await assert.rejects(invoke('status'),/linked .leindex entry/);
    }
  });

test('an existing neural generation cannot be overwritten by the offline desktop indexer',
  { skip: !binary && 'Set LEINDEX_TEST_BINARY to a trusted LeIndex 2.2+ executable', timeout: 25000 }, async t => {
    const { root, invoke } = await fixture(t);
    await invoke('index');
    const privateDir=path.join(root,'.leindex');
    const pointer=await fs.readFile(path.join(privateDir,'CURRENT'),'utf8');
    const manifest=path.join(privateDir,'generations',pointer.trim(),'manifest');
    const content=await fs.readFile(manifest);
    const altered=Buffer.from(content);
    const emptyNeural = Buffer.from('70c1fe3f300c619a444ccd181c067ca38f773a505ec3861a77218f2727f6e4b9','hex');
    const vectorReference = altered.indexOf(emptyNeural);
    assert.ok(vectorReference > 50);
    altered[vectorReference] ^= 1;
    await fs.writeFile(manifest,altered);
    await assert.rejects(invoke('index',{force:true}),/cannot refresh.*neural/i);
    assert.equal(await fs.readFile(path.join(privateDir,'CURRENT'),'utf8'),pointer);
    assert.deepEqual(await fs.readFile(manifest),altered);
    await fs.writeFile(manifest,content);
    await invoke('index',{force:true});
  });

test('project switches and index writers are excluded while a reviewed save is awaiting confirmation',
  { skip: !binary && 'Set LEINDEX_TEST_BINARY to a trusted LeIndex 2.2+ executable', timeout: 25000 }, async t => {
    const { root, svc, dir, invoke } = await fixture(t);
    const second = path.join(dir,'second');
    await fs.mkdir(second);
    const f = await invoke('read',{path:'src/inventory.py'});
    const review = await invoke('preview',{path:f.path,revision:f.revision,draft:f.content.replace('sum(items)','sum(items) + 1')});
    let allow, inDialog;
    const entered = new Promise(resolve => { inDialog=resolve; });
    const confirmation = new Promise(resolve => { allow=resolve; });
    const saving = invoke('save',{token:review.token},async()=>{inDialog();return confirmation;});
    await entered;
    await assert.rejects(svc.open(second),/complete.*source save/i);
    await assert.rejects(invoke('index'),/complete.*source save/i);
    await assert.rejects(invoke('undo',{path:f.path}),/complete.*source save/i);
    assert.equal(await fs.readFile(path.join(root,f.path),'utf8'),f.content);
    allow(true);
    assert.match((await saving).content,/sum\(items\) \+ 1/);
    await svc.open(second);
    assert.equal(svc.info().project.root,second);
  });

test('project switches and saves are excluded during index validation and execution',
  { skip: !binary && 'Set LEINDEX_TEST_BINARY to a trusted LeIndex 2.2+ executable', timeout: 25000 }, async t => {
    let preflight;
    const checking = new Promise(resolve => { preflight=resolve; });
    const { root, svc, dir, invoke } = await fixture(t,data => {
      if(data.message==='Checking project index') preflight();
    });
    const f = await invoke('read',{path:'src/inventory.py'});
    const review = await invoke('preview',{path:f.path,revision:f.revision,draft:f.content+'# synthetic\n'});
    const second=path.join(dir,'second');
    await fs.mkdir(second);
    const indexing=invoke('index');
    await checking;
    await assert.rejects(svc.open(second),/complete.*index operation/i);
    await assert.rejects(invoke('save',{token:review.token},async()=>true),/complete.*index operation/i);
    await indexing;
    assert.equal(await fs.readFile(path.join(root,f.path),'utf8'),f.content);
  });

test('desktop never sends an uninitialized project to the engine’s existing fallback store',
  { skip: (!binary || process.platform !== 'linux') && 'Needs the official engine and Linux permission semantics', timeout: 35000 },
  async t => {
    const { root, svc, invoke } = await fixture(t);
    const { Mcp } = require('../src/engine.cjs');
    await fs.chmod(root,0o555);
    let daemon;
    try {
      // Exercise LeIndex’s own fallback resolution before handing the folder
      // back to Desktop. It opens an isolated fallback catalog for this path.
      daemon = new Mcp(svc.engine,root,svc.profile);
      await daemon.tool('leindex_analyze',{mode:'diagnostics',project_path:root,tier:'l2'});
    } finally {
      daemon?.close();
      await fs.chmod(root,0o755);
    }
    const names = await fs.readdir(svc.profile);
    const alternate = names.find(n=>n.startsWith(path.basename(root)+'-'));
    assert.ok(alternate,'The real engine must have produced its fallback location');
    const fallbackDB = path.join(svc.profile,alternate,'leindex.db');
    assert.equal((await fs.stat(fallbackDB)).isFile(),true);
    // Let the original process close its SQLite WAL before taking the baseline.
    if(daemon.child.exitCode===null && daemon.child.signalCode===null)
      await new Promise(resolve=>daemon.child.once('close',resolve));
    const original = await fs.readFile(fallbackDB);
    assert.equal((await invoke('status')).status,'not_indexed');
    await assert.rejects(invoke('search',{mode:'find',query:'inventory'}),/build the project index/i);
    await assert.rejects(fs.stat(path.join(root,'.leindex')),{code:'ENOENT'});
    await invoke('index');
    assert.equal((await invoke('status')).count,3);
    assert.equal((await fs.stat(path.join(root,'.leindex','CURRENT'))).isFile(),true);
    assert.deepEqual(await fs.readFile(fallbackDB),original);
  });

test('canceling during the first request preflight cannot spawn a late MCP child',
  {skip:!binary && 'Set LEINDEX_TEST_BINARY',timeout:25000},async t=>{
    const {svc,invoke}=await fixture(t);
    await invoke('index');
    assert.equal(svc.session,null);
    const lstat=fs.lstat;
    let release, entered;
    const blocked=new Promise(resolve=>{entered=resolve;});
    const continuePreflight=new Promise(resolve=>{release=resolve;});
    fs.lstat=async(filename,...args)=>{
      if(filename===svc.engine.binary) {entered();await continuePreflight;}
      return lstat(filename,...args);
    };
    try {
      const searching=invoke('search',{mode:'code',query:'inventory'});
      await blocked;
      await invoke('cancelQuery');
      release();
      await assert.rejects(searching,/canceled before the engine connected/i);
      assert.equal(svc.session,null);
    } finally {release();fs.lstat=lstat;}
    assert.equal((await invoke('status')).count,3);
  });

test('actual symbol detail, graph context, and deep evidence stay in the selected project',
  {skip:!binary && 'Set LEINDEX_TEST_BINARY',timeout:30000},async t=>{
    const {invoke}=await fixture(t);
    await invoke('index');
    const symbol=await invoke('readSymbol',{symbol:'inventory_total',path:'src/inventory.py'});
    assert.match(symbol.code,/return sum\(items\)/);
    assert.equal(symbol.first,1);
    assert.equal(symbol.last,3);
    assert.ok(symbol.callers.some(row=>row.name==='combined_inventory'&&row.path==='src/inventory.py'));
    await assert.rejects(invoke('readSymbol',{symbol:'inventory_total',path:'src/report.py'}));
    const context=await invoke('nodeContext',{symbol:'inventory_total',path:'src/inventory.py'});
    assert.ok(context.tokens>0);
    assert.ok(context.related.some(row=>row.name==='inventory_total'));
    assert.ok(context.related.every(row=>row.path.startsWith('src/')));
    const deep=await invoke('deep',{query:'How is the warehouse inventory total computed?'});
    assert.ok(deep.items.some(row=>row.name==='inventory_total'&&row.code.includes('sum(items)')));
    assert.ok(deep.items.every(row=>!row.path.startsWith('/')&&!row.path.includes('..')));
  });

test('native phase analysis runs on a bounded copy and never changes original source or index files',
  {skip:!binary && 'Set LEINDEX_TEST_BINARY',timeout:35000},async t=>{
    const {root,svc,invoke}=await fixture(t);
    await invoke('index');
    const files=['.leindex/CURRENT','.leindex/leindex.db','src/inventory.py','src/report.py','spec/test_inventory.py'];
    const before=await Promise.all(files.map(filename=>fs.readFile(path.join(root,filename))));
    const phase=await invoke('phase',{phase:'all'});
    assert.deepEqual(phase.steps,[1,2,3,4,5]);
    assert.equal(phase.copied,3);
    assert.equal(phase.parse.files,3);
    assert.ok(phase.hotspots.some(row=>row.path==='src/inventory.py'));
    assert.ok(phase.recommendations.length>0);
    assert.ok(!JSON.stringify(phase).includes('phase-snapshots'));
    const focused=await invoke('phase',{phase:'all',scope:'src/report.py'});
    assert.equal(focused.copied,1);
    assert.equal(focused.parse.files,1);
    assert.ok(focused.entries.some(row=>row.path==='src/report.py'&&row.name==='report_inventory'));
    await assert.rejects(invoke('phase',{scope:'../outside'}));
    await assert.rejects(fs.stat(path.join(root,'src','.leindex')),{code:'ENOENT'});
    assert.deepEqual(await Promise.all(files.map(filename=>fs.readFile(path.join(root,filename)))),before);
    assert.deepEqual(await fs.readdir(path.join(svc.profile,'phase-snapshots')),[]);
  });

test('real two-file rename validates, previews, confirms, reindexes, and undoes without using native apply',
  {skip:!binary&&'Set LEINDEX_TEST_BINARY',timeout:35000},async t=>{
    const {svc,dir,invoke}=await fixture(t);
    const root=path.join(dir,'go-package');
    await fs.cp(path.join(__dirname,'fixtures','rename-go'),root,{recursive:true});
    execFileSync('git',['init','--quiet'],{cwd:root});
    execFileSync('git',['add','--','warehouse.go','report.go'],{cwd:root});
    await svc.open(root);
    await invoke('index');
    const originals=await Promise.all(['report.go','warehouse.go'].map(f=>fs.readFile(path.join(root,f),'utf8')));
    await assert.rejects(invoke('renamePreview',{symbol:'stockTotal',newName:'reportTotal',path:'warehouse.go'}),/conflict/i);
    await assert.rejects(invoke('renamePreview',{symbol:'stockTotal',newName:'countInventory',path:'report.go'}),/exactly one current definition/i);
    const review=await invoke('renamePreview',{symbol:'stockTotal',newName:'countInventory',path:'warehouse.go'});
    assert.equal(review.accepted,true,JSON.stringify(review.diagnostics));
    assert.ok(review.diagnostics.some(row=>row.kind==='Change'&&row.message.includes('countInventory')));
    assert.deepEqual(review.files.map(row=>row.path),['report.go','warehouse.go']);
    assert.ok(review.files.every(row=>row.diff.includes('countInventory')));
    assert.deepEqual(await Promise.all(['report.go','warehouse.go'].map(f=>fs.readFile(path.join(root,f),'utf8'))),originals);
    assert.deepEqual(await invoke('renameApply',{token:review.token},async()=>false),{canceled:true});
    const applied=await invoke('renameApply',{token:review.token},async()=>true);
    assert.deepEqual(applied.paths,['report.go','warehouse.go']);
    assert.equal(svc.info().dirty,true);
    assert.equal(svc.info().canUndoRename,true);
    assert.match(await fs.readFile(path.join(root,'report.go'),'utf8'),/return countInventory\(6\)/);
    assert.match(await fs.readFile(path.join(root,'warehouse.go'),'utf8'),/func countInventory/);
    await assert.rejects(invoke('renameApply',{token:review.token},async()=>true),/preview.*again/i);
    await invoke('index');
    assert.equal((await invoke('symbol',{symbol:'countInventory'})).definition.path,'warehouse.go');
    await assert.rejects(invoke('symbol',{symbol:'stockTotal'}),/not found/i);
    await invoke('renameUndo',{},async()=>true);
    assert.deepEqual(await Promise.all(['report.go','warehouse.go'].map(f=>fs.readFile(path.join(root,f),'utf8'))),originals);
    await invoke('index');
    assert.equal((await invoke('symbol',{symbol:'stockTotal'})).definition.path,'warehouse.go');
  });

test('the actual engine’s rejected Python rename is viewable but cannot be written',
  {skip:!binary&&'Set LEINDEX_TEST_BINARY',timeout:30000},async t=>{
    const {root,invoke}=await fixture(t);
    await invoke('index');
    const f=path.join(root,'src','inventory.py'),original=await fs.readFile(f,'utf8');
    const review=await invoke('renamePreview',{symbol:'combined_inventory',newName:'combine_amounts',path:'src/inventory.py'});
    assert.equal(review.accepted,false);
    assert.equal(review.token,null);
    assert.equal(review.files.length,2);
    assert.ok(review.diagnostics.some(row=>row.kind==='Reference'));
    await assert.rejects(invoke('renameApply',{token:null},async()=>true),/preview.*again/i);
    assert.equal(await fs.readFile(f,'utf8'),original);
  });

test('adding an unreviewed caller during the confirmation invalidates the entire real rename',
  {skip:!binary&&'Set LEINDEX_TEST_BINARY',timeout:35000},async t=>{
    const {svc,dir,invoke}=await fixture(t);
    const root=path.join(dir,'late-caller');
    await fs.cp(path.join(__dirname,'fixtures','rename-go'),root,{recursive:true});
    execFileSync('git',['init','--quiet'],{cwd:root});
    execFileSync('git',['add','--','warehouse.go','report.go'],{cwd:root});
    await svc.open(root);
    await invoke('index');
    assert.equal(svc.info().renameReady,true);
    const files=['report.go','warehouse.go'];
    const original=await Promise.all(files.map(f=>fs.readFile(path.join(root,f),'utf8')));
    const review=await invoke('renamePreview',{symbol:'stockTotal',newName:'countInventory',path:'warehouse.go'});
    assert.ok(review.accepted);
    const third=path.join(root,'late.go');
    const added='package inventory\n\nfunc lateCaller() int { return stockTotal(9) }\n';
    await assert.rejects(invoke('renameApply',{token:review.token},async()=>{
      await fs.writeFile(third,added);
      return true;
    }),/unreviewed project source changed/i);
    assert.deepEqual(await Promise.all(files.map(f=>fs.readFile(path.join(root,f),'utf8'))),original);
    assert.equal(await fs.readFile(third,'utf8'),added);
    assert.equal(svc.info().renameReady,false);
    await assert.rejects(invoke('renameApply',{token:review.token},async()=>true),/preview.*again/i);
  });

test('source changing during a real index run disables rename while indexing remains usable',
  {skip:!binary&&'Set LEINDEX_TEST_BINARY',timeout:35000},async t=>{
    let root, injected=false;
    const {svc,dir,invoke}=await fixture(t,event=>{
      if(root&&!injected&&event.message.startsWith('Starting')){
        injected=true;
        require('node:fs').writeFileSync(path.join(root,'during.go'),
          'package inventory\n\nfunc duringIndex() int { return stockTotal(2) }\n');
      }
    });
    root=path.join(dir,'changed-during-index');
    await fs.cp(path.join(__dirname,'fixtures','rename-go'),root,{recursive:true});
    execFileSync('git',['init','--quiet'],{cwd:root});
    execFileSync('git',['add','--','warehouse.go','report.go'],{cwd:root});
    await svc.open(root);
    const indexed=await invoke('index');
    assert.equal(indexed.completed,true);
    assert.equal(indexed.renameReady,false);
    assert.equal((await invoke('status')).usable,true);
    await assert.rejects(invoke('renamePreview',{symbol:'stockTotal',newName:'countInventory',path:'warehouse.go'}),/checked desktop index/i);
  });
