// SPDX-License-Identifier: LicenseRef-MITNC-1.0
const { createTwoFilesPatch } = require('diff');
const { readFile, replaceFile, enginePath } = require('./workspace.cjs');

const FILE_LIMIT=20, DATA_LIMIT=4*1024*1024, DIFF_LIMIT=1024*1024;
const IDENTIFIER=/^[A-Za-z_][A-Za-z0-9_]{0,79}$/;
function namePair(oldName,newName){
  if(!IDENTIFIER.test(oldName)||!IDENTIFIER.test(newName)||oldName===newName)
    throw Error('Choose two different simple identifiers (letters, digits, underscore).');
  return {oldName,newName};
}
function transformed(text,oldName,newName){
  return text.replace(new RegExp('(?<![\\p{Alphabetic}\\p{Number}_])'+oldName+'(?![\\p{Alphabetic}\\p{Number}_])','gu'),newName);
}

function proveDiff(before,after,native) {
  if(!native||!Array.isArray(native.hunks)||!native.hunks.length)
    throw Error('LeIndex did not return a complete rename diff.');
  const rows=source=>source.split(/\r\n|\n/);
  const oldRows=rows(before),newRows=rows(after);
  if(oldRows.length!==newRows.length)throw Error('A rename may not change line counts.');
  const changed=new Set();
  for(let i=0;i<oldRows.length;i++)if(oldRows[i]!==newRows[i])changed.add(i+1);
  const removed=new Set(),added=new Set();
  const at=(table,index,value)=>Number.isInteger(index)&&index>=1&&index<=table.length&&table[index-1]===value;
  for(const hunk of native.hunks) {
    if(!Array.isArray(hunk?.lines)||!hunk.lines.length)throw Error('A native rename hunk was empty.');
    for(const row of hunk.lines) {
      if(row?.op==='context'){
        if(!at(oldRows,row.old_line,row.content)||!at(newRows,row.new_line,row.content))
          throw Error('Rename context changed. Refresh the index and preview again.');
      }else if(row?.op==='remove'){
        if(!at(oldRows,row.old_line,row.content)||!changed.has(row.old_line)||removed.has(row.old_line))
          throw Error('A native rename deletion did not match the reviewed file.');
        removed.add(row.old_line);
      }else if(row?.op==='add'){
        if(!at(newRows,row.new_line,row.content)||!changed.has(row.new_line)||added.has(row.new_line))
          throw Error('A native rename addition contained changes outside the requested identifier.');
        added.add(row.new_line);
      }else throw Error('A native rename hunk contained an unsupported operation.');
    }
  }
  if(!changed.size||removed.size!==changed.size||added.size!==changed.size||
      native.additions!==added.size||native.deletions!==removed.size)
    throw Error('LeIndex did not report every changed line. Nothing can be applied.');
}

async function planRename(project, oldName, newName, selectedPath, report) {
  namePair(oldName,newName);
  const items=report?.diffs;
  if(report?.preview_only!==true||report?.applied!==false||
     report?.old_name!==oldName||report?.new_name!==newName||
     !Array.isArray(items)||items.length!==report.files_affected||items.length<1||items.length>FILE_LIMIT)
    throw Error('The native rename response is incomplete or exceeds the '+FILE_LIMIT+'-file review limit.');
  let size=0,diffBytes=0;
  const paths=new Set(), plan=[];
  for(const item of items) {
    const rel=enginePath(project,item?.file);
    if(!rel||rel!==enginePath(project,item?.diff?.file_path)||paths.has(rel))
      throw Error('The native rename targeted an ineligible or duplicate file. Nothing was changed.');
    paths.add(rel);
    const snapshot=await readFile(project,rel);
    if(snapshot.lineEnding==='mixed')throw Error('Rename cannot write mixed-line-ending files.');
    const content=transformed(snapshot.content,oldName,newName);
    size+=Buffer.byteLength(snapshot.content)+Buffer.byteLength(content);
    if(Buffer.byteLength(content)>512*1024||size>DATA_LIMIT)
      throw Error('The complete rename exceeds the desktop review byte limit.');
    proveDiff(snapshot.content,content,item.diff);
    const diff=createTwoFilesPatch(rel,rel,snapshot.content,content,'on disk','proposed',{context:3,timeout:850});
    diffBytes+=Buffer.byteLength(diff||'');
    if(!diff||diffBytes>DIFF_LIMIT)throw Error('Could not render the complete rename diff.');
    plan.push({path:rel,revision:snapshot.revision,content,original:snapshot.content,diff});
  }
  if(!paths.has(selectedPath))throw Error('The reviewed definition was not in the engine’s rename plan.');
  return plan.sort((a,b)=>a.path.localeCompare(b.path));
}

async function commitBatch(project, plans, writer = replaceFile, verifyTree) {
  for(const item of plans) {
    const current=await readFile(project,item.path);
    if(current.revision!==item.revision)
      throw Error(item.path+' changed after the review. No files were changed.');
  }
  const done=[];
  try {
    for(const item of plans) {
      const outcome=await writer(project,item.path,item.revision,item.content);
      done.push({path:item.path,revision:outcome.revision,content:item.original,original:item.content});
    }
    for(const item of done) {
      const current=await readFile(project,item.path);
      if(current.revision!==item.revision)throw Error(item.path+' changed during the batch.');
    }
    if(verifyTree)await verifyTree(done);
    return done;
  } catch(error) {
    const unrecovered=[];
    for(const item of [...done].reverse()) {
      try { await writer(project,item.path,item.revision,item.content); }
      catch { unrecovered.push(item.path); }
    }
    if(unrecovered.length) {
      const fault=Error('A file changed during rollback. Review these files manually: '+unrecovered.join(', '));
      fault.rollbackIncomplete=true;
      throw fault;
    }
    throw Error('The batch stopped; completed writes were rolled back. '+error.message);
  }
}
module.exports={namePair,planRename,commitBatch};
