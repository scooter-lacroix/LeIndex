// SPDX-License-Identifier: LicenseRef-MITNC-1.0
const {app, dialog} = require('electron');
const assert = require('node:assert/strict');
const fs = require('node:fs/promises');
const path = require('node:path');

const project=process.env.LEINDEX_DESKTOP_TEST_PROJECT;
app.setPath('userData',process.env.LEINDEX_DESKTOP_TEST_PROFILE);
// Test substitution for OS dialog input only; the real window, preload, IPC,
// engine and source edits are exercised normally.
dialog.showOpenDialog=async()=>({canceled:false,filePaths:[project]});
let confirmed=0, unloadDialogs=0;
dialog.showMessageBox=async()=>({response:++confirmed>1?1:0});
dialog.showMessageBoxSync=()=>++unloadDialogs>1?1:0;

app.once('browser-window-created',(_event,win)=>{
  const run=code=>win.webContents.executeJavaScript(code,true);
  const click=(selector)=>run("document.querySelector("+JSON.stringify(selector)+")?.click()");
  const edit=(selector,value)=>run("(()=>{const e=document.querySelector("+JSON.stringify(selector)+");if(!e)throw Error('Missing editor');e.value="+JSON.stringify(value)+";e.dispatchEvent(new Event('input',{bubbles:true}));})()");
  const exact=(name,text)=>run("(()=>{const button=Array.from(document.querySelectorAll("+JSON.stringify(name)+")).find(b=>b.textContent.trim()==="+JSON.stringify(text)+");if(!button)throw Error('Button not found');button.click();})()");
  async function waitFor(code) {
    for(let i=0;i<180;i++) {
      if(await run(code)) return;
      await new Promise(r=>setTimeout(r,100));
    }
    throw Error('Native view not ready for: '+code);
  }
  win.webContents.once('did-finish-load',async()=>{
    try {
      await waitFor("document.querySelector('h1')?.textContent==='Start with a project.'");
      assert.deepEqual(await run("[typeof window.require,typeof window.process,typeof window.leindex.search]"),['undefined','undefined','function']);
      await click('#open');
      await waitFor("document.querySelector('#project-label')?.textContent==='example'");
      await click('#start-index');
      await waitFor("document.querySelector('#message')?.textContent.includes('Indexing complete')");
      await click('button[data-view=search]');
      await edit('input[type=search]','inventory total');
      await click('form button[type=submit]');
      await waitFor("Array.from(document.querySelectorAll('.hit-name')).some(b=>b.textContent==='inventory_total')");
      await exact('.hit-name','inventory_total');
      await waitFor("document.querySelector('.code-body')?.textContent.includes('def inventory_total')");
      await exact('button','Edit file');
      const file=path.join(project,'src','inventory.py');
      const first=await fs.readFile(file,'utf8');
      await edit('#draft',first.replace('sum(items)','sum(items) + 1'));
      await exact('button','Review diff');
      await waitFor("document.querySelector('.diff')?.textContent.includes('+    return sum(items) + 1')");
      await exact('button','Save reviewed changes');
      await waitFor("document.querySelector('#draft')?.readOnly===false");
      assert.equal(await fs.readFile(file,'utf8'),first);
      await exact('button','Save reviewed changes');
      await waitFor("document.querySelector('#message')?.textContent.includes('Saved src/inventory.py')");
      assert.match(await fs.readFile(file,'utf8'),/sum\(items\) \+ 1/);
      await exact('button','Undo last save');
      await waitFor("document.querySelector('#message')?.textContent.includes('Reverted')");
      assert.equal(await fs.readFile(file,'utf8'),first);
      await click('button[data-view=graph]');
      await edit('input[placeholder="e.g. inventory_total"]','inventory_total');
      await click('form button[type=submit]');
      await waitFor("document.querySelector('svg.relation-graph')?.textContent.includes('combined_inventory')");
      await exact('button','Analyze impact');
      await waitFor("document.body.innerText.includes('report_inventory')");
      await exact('button','Expand context');
      await waitFor("document.body.innerText.includes('Expanded symbol context')");
      await click('button[data-view=analysis]');
      await edit('input[placeholder="e.g. How is warehouse inventory computed?"]','How is the warehouse inventory total computed?');
      await exact('button','Find evidence');
      await waitFor("document.querySelector('.evidence-row pre')?.textContent.includes('sum(items)')");
      await exact('button','Analyze snapshot');
      await waitFor("document.body.innerText.includes('Snapshot: 3 files copied')");
      await click('button[data-view=graph]');
      await waitFor("document.querySelector('svg.relation-graph')?.textContent.includes('combined_inventory')");
      if(process.env.LEINDEX_DESKTOP_TEST_SCREENSHOT)
        await fs.writeFile(process.env.LEINDEX_DESKTOP_TEST_SCREENSHOT,(await win.capturePage()).toPNG());
      // Re-open a source, leave an unsaved draft, ask to close, first reject
      // and then discard. The service must remain available after rejection.
      await click('button[data-view=source]');
      await exact('button','Edit file');
      await edit('#draft',first+'# unsaved\n');
      app.quit();
      await waitFor("document.querySelector('#draft')?.value.includes('# unsaved')");
      assert.equal(unloadDialogs,1);
      assert.match(await fs.readFile(file,'utf8'),/return sum\(items\)\n/);
      console.log('NATIVE_DESKTOP_WORKFLOW_PASS');
      app.quit();
    }catch(e){console.error(e);app.exit(1);}
  });
});
require('../src/main.cjs');
