// SPDX-License-Identifier: LicenseRef-MITNC-1.0
const test=require('node:test');
const assert=require('node:assert/strict');
const fs=require('node:fs/promises');
const os=require('node:os');
const path=require('node:path');
const {selectWorkspace,readFile,replaceFile}=require('../src/workspace.cjs');
const {commitBatch}=require('../src/rename.cjs');

async function fixture(t) {
  const root=await fs.mkdtemp(path.join(os.tmpdir(),'leindex-batch-'));
  t.after(()=>fs.rm(root,{recursive:true,force:true}));
  const workspace=await selectWorkspace(root);
  const files=['a.js','b.js'];
  for(const p of files) await fs.writeFile(path.join(root,p),'original '+p+'\n');
  const plan=await Promise.all(files.map(async p=>{
    const file=await readFile(workspace,p);
    return {path:p,revision:file.revision,original:file.content,content:'reviewed '+p+'\n'};
  }));
  return {root,workspace,plan};
}
test('an externally modified second file prevents all batch writes before apply',async t=>{
  const {root,workspace,plan}=await fixture(t);
  await fs.writeFile(path.join(root,'b.js'),'external\n');
  await assert.rejects(commitBatch(workspace,plan),/no files were changed/i);
  assert.equal(await fs.readFile(path.join(root,'a.js'),'utf8'),plan[0].original);
  assert.equal(await fs.readFile(path.join(root,'b.js'),'utf8'),'external\n');
});
test('partial failure restores the exact first file bytes when its revision remains owned',async t=>{
  const {root,workspace,plan}=await fixture(t);
  const writer=(ws,p,...args)=>p==='b.js'?Promise.reject(Error('Synthetic write refusal')):replaceFile(ws,p,...args);
  await assert.rejects(commitBatch(workspace,plan,writer),/completed writes were rolled back/i);
  assert.equal(await fs.readFile(path.join(root,'a.js'),'utf8'),plan[0].original);
  assert.equal(await fs.readFile(path.join(root,'b.js'),'utf8'),plan[1].original);
});
test('rollback refuses overwriting a concurrent external edit and names the affected path',async t=>{
  const {root,workspace,plan}=await fixture(t);
  const writer=async(ws,p,...args)=>{
    if(p==='b.js'){
      await fs.writeFile(path.join(root,'a.js'),'external after first write\n');
      throw Error('Synthetic second write failure');
    }
    return replaceFile(ws,p,...args);
  };
  await assert.rejects(commitBatch(workspace,plan,writer),{message:/during rollback.*a\.js/,rollbackIncomplete:true});
  assert.equal(await fs.readFile(path.join(root,'a.js'),'utf8'),'external after first write\n');
});

test('a first path externally changed while the second write succeeds is not reported as batch success',async t=>{
  const {root,workspace,plan}=await fixture(t);
  const writer=async(ws,p,...args)=>{
    const result=await replaceFile(ws,p,...args);
    if(p==='b.js'&&args[1]===plan[1].content)await fs.writeFile(path.join(root,'a.js'),'outside edit\n');
    return result;
  };
  await assert.rejects(commitBatch(workspace,plan,writer),{message:/during rollback.*a\.js/,rollbackIncomplete:true});
  assert.equal(await fs.readFile(path.join(root,'a.js'),'utf8'),'outside edit\n');
  assert.equal(await fs.readFile(path.join(root,'b.js'),'utf8'),plan[1].original);
});
