// SPDX-License-Identifier: LicenseRef-MITNC-1.0
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs/promises');
const path = require('node:path');
const os = require('node:os');
const { selectWorkspace, scanDirectory, readFile, Edits, enginePath } = require('../src/workspace.cjs');

async function fixture(t) {
  const dir = await fs.mkdtemp(path.join(os.tmpdir(),'leindex-desktop-path-'));
  t.after(() => fs.rm(dir,{recursive:true,force:true}));
  const root = path.join(dir,'repo');
  await fs.mkdir(path.join(root,'src'),{recursive:true});
  await fs.writeFile(path.join(root,'src','hello.js'),'const hello = 1;\r\n');
  await fs.writeFile(path.join(root,'.env'),'bogus=placeholder');
  await fs.writeFile(path.join(root,'key.pem'),'synthetic');
  await fs.writeFile(path.join(root,'src','invalid.txt'),Buffer.from([0xf1,0x00]));
  await fs.writeFile(path.join(root,'src','nul.dat'),Buffer.from([0x61,0x00]));
  await fs.writeFile(path.join(root,'src','large.txt'),Buffer.alloc(512*1024+1,0x61));
  await fs.writeFile(path.join(root,'src','mixed.txt'),'first\r\nsecond\n');
  await fs.writeFile(path.join(root,'src','bom.txt'),Buffer.concat([Buffer.from([0xef,0xbb,0xbf]),Buffer.from('hello\n')]));
  await fs.writeFile(path.join(dir,'outside.txt'),'outside');
  await fs.link(path.join(dir,'outside.txt'),path.join(root,'src','hard.txt'));
  if (process.platform !== 'win32') {
    await fs.symlink(dir,path.join(root,'src','external'));
    await fs.symlink(path.join(dir,'outside.txt'),path.join(root,'src','linked.txt'));
  }
  return { dir, root, project: await selectWorkspace(root) };
}

test('source browsing stays inside the selected directory and denies secrets, links and invalid text', async t => {
  const { project, dir } = await fixture(t);
  assert.deepEqual((await scanDirectory(project)).files.map(x=>x.name),['src']);
  for(const value of ['../outside.txt','src/../../outside.txt','.env','key.pem','src/hard.txt',
      'src/invalid.txt','src/large.txt','src/nul.dat','src:stream','src\\hello.js','src/CON.txt',
      'src//hello.js',path.join(dir,'outside.txt')]) await assert.rejects(readFile(project,value), value);
  if (process.platform !== 'win32') {
    await assert.rejects(readFile(project,'src/linked.txt'));
    await assert.rejects(readFile(project,'src/external/outside.txt'));
    await assert.rejects(scanDirectory(project,'src/external'));
  }
  assert.equal(enginePath(project,path.join(dir,'outside.txt')),null);
  assert.equal(enginePath(project,project.root+'/src/hello.js'),'src/hello.js');
  assert.equal((await readFile(project,'src/hello.js')).lineEnding,'crlf');
});

test('preview writes nothing, save preserves CRLF, one-use token, undo restores original bytes', async t => {
  const { project, root } = await fixture(t);
  const edits = new Edits();
  const pathInProject = 'src/hello.js';
  const physical = path.join(root,pathInProject);
  const current = await readFile(project,pathInProject);
  const preview = await edits.preview(project,pathInProject,current.revision,'const hello = 2;\n');
  assert.match(preview.diff,/\+const hello = 2;/);
  assert.equal(await fs.readFile(physical,'utf8'),'const hello = 1;\r\n');
  await edits.save(project,preview.token);
  assert.equal(await fs.readFile(physical,'utf8'),'const hello = 2;\r\n');
  await assert.rejects(edits.save(project,preview.token),/review/i);
  await edits.undoLast(project,pathInProject);
  assert.equal(await fs.readFile(physical,'utf8'),'const hello = 1;\r\n');
  await assert.rejects(edits.undoLast(project,pathInProject),/no desktop save/i);
});

test('external changes between preview and save, or between save and undo, are not overwritten', async t => {
  const { project, root } = await fixture(t);
  const edits = new Edits();
  const value = 'src/hello.js', physical = path.join(root,value);
  let snapshot = await readFile(project,value);
  const review = await edits.preview(project,value,snapshot.revision,'const hello = 2;\n');
  await fs.writeFile(physical,'external edit\r\n');
  await assert.rejects(edits.save(project,review.token),/changed outside/);
  assert.equal(await fs.readFile(physical,'utf8'),'external edit\r\n');
  snapshot = await readFile(project,value);
  await edits.save(project,(await edits.preview(project,value,snapshot.revision,'latest saved\n')).token);
  await fs.writeFile(physical,'another external change\r\n');
  await assert.rejects(edits.undoLast(project,value),/changed outside/);
  assert.equal(await fs.readFile(physical,'utf8'),'another external change\r\n');
});

test('mixed-line-ending documents stay read-only and UTF-8 BOM survives editing', async t => {
  const { project, root } = await fixture(t);
  const edits = new Edits();
  const mixed = await readFile(project,'src/mixed.txt');
  assert.equal(mixed.lineEnding,'mixed');
  await assert.rejects(edits.preview(project,mixed.path,mixed.revision,'other\n'),/read-only/);
  const bom = await readFile(project,'src/bom.txt');
  assert.equal(bom.content.charCodeAt(0),0xfeff);
  await edits.save(project,(await edits.preview(project,bom.path,bom.revision,bom.content.replace('hello','bye'))).token);
  assert.deepEqual((await fs.readFile(path.join(root,bom.path))).subarray(0,3),Buffer.from([0xef,0xbb,0xbf]));
});
