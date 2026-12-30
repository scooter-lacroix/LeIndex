// SPDX-License-Identifier: LicenseRef-MITNC-1.0
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs/promises');
const path = require('node:path');
const os = require('node:os');
const {spawn,execFileSync} = require('node:child_process');

test('native Electron source, search, graph, editable snapshot and undo',
  {skip:!process.env.LEINDEX_TEST_BINARY && 'Set LEINDEX_TEST_BINARY',timeout:100000}, async t=>{
    const dir=await fs.mkdtemp(path.join(os.tmpdir(),'leindex-desktop-native-'));
    t.after(()=>fs.rm(dir,{recursive:true,force:true,maxRetries:2}));
    const project=path.join(dir,'example');
    await fs.cp(path.join(__dirname,'fixtures/library'),project,{recursive:true});
    execFileSync('git',['init','--quiet'],{cwd:project});
    execFileSync('git',['add','--','src','spec'],{cwd:project});
    const program=spawn(require('electron'),[path.join(__dirname,'native-driver.cjs')],{
      env:{...process.env,LEINDEX_DESKTOP_BINARY:process.env.LEINDEX_TEST_BINARY,
        LEINDEX_DESKTOP_TEST_PROJECT:project,LEINDEX_DESKTOP_TEST_PROFILE:path.join(dir,'desktop-profile')},
      stdio:['ignore','pipe','pipe']
    });
    t.after(()=>program.kill());
    let log='';
    program.stdout.on('data',value=>{log+=value;});
    program.stderr.on('data',value=>{log+=value;});
    const [code,signal] = await new Promise((resolve,reject)=>{
      program.once('close',(c,s)=>resolve([c,s])); program.once('error',reject);
    });
    assert.equal(code,0,'Native driver terminated: '+signal+'\n'+log);
    assert.match(log,/NATIVE_DESKTOP_WORKFLOW_PASS/,log);
  });
