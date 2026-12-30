// SPDX-License-Identifier: LicenseRef-MITNC-1.0
const fs = require('node:fs/promises');
const path = require('node:path');
const { createHash } = require('node:crypto');
const { scanDirectory, readFile } = require('./workspace.cjs');

const EXT = /\.(rs|py|pyi|go|js|mjs|cjs|jsx|ts|tsx|mts|cts|java|kt|kts|c|h|cc|cpp|cxx|hpp|cs|rb|php|lua|swift|sh|bash|ex|exs|erl|hrl|graphql|gql|hcl|tfvars|d|di|glsl|vert|frag|comp|ejs|erb|liquid|zig|dart|r|scala|sc|json|yml|yaml|toml|css|scss|html|htm|svelte|sql|md|markdown|rst|adoc|asciidoc|txt|m|mm|vue|proto|el|clj|cljs|groovy|pl|pm|fs|fsx|vb|f|f90|jl|hs|lhs|pas|ps1|fish|nix|cmake|asm|s|v|sv|tf|xml)$/i;
const MAX_FILES = 2600, MAX_VISITS = 10000, MAX_BYTES = 64 * 1024 * 1024;
const refusal = 'Desktop cannot prove rename freshness within the current source bounds. Refresh the index, or use your CLI for this project.';
const wordRegex=word=>new RegExp('(?<![\\p{Alphabetic}\\p{Number}_])'+word+'(?![\\p{Alphabetic}\\p{Number}_])','u');
const eligible = filename => EXT.test(filename) || /(?:^|\/)(makefile|dockerfile|cmakelists\.txt|gemfile|rakefile|cargo\.lock|package-lock\.json|npm-shrinkwrap\.json|yarn\.lock|pnpm-lock\.yaml|bun\.lock|go\.mod|go\.sum|pipfile\.lock|poetry\.lock|composer\.lock)$/i.test(filename);
const abortIfNeeded=signal=>{if(signal?.aborted)throw Error('Operation canceled.');};

async function captureSource(project, word, signal) {
  let bytes=0, visits=0;
  const pending=[''], files=new Map(), references=new Set();
  const expression=word?wordRegex(word):null;
  while(pending.length){
    abortIfNeeded(signal);
    const listing=await scanDirectory(project,pending.pop(),{inventory:true});
    visits+=listing.scanned;
    if(listing.truncated||listing.blocked||visits>MAX_VISITS||
       listing.excluded.some(row=>row.directory||eligible(row.path)))throw Error(refusal);
    for(const row of listing.files) {
      abortIfNeeded(signal);
      if(row.type==='directory') {pending.push(row.path);continue;}
      if(!eligible(row.path))continue;
      let data;
      try{data=await readFile(project,row.path);}catch{throw Error(refusal);}
      bytes+=Buffer.byteLength(data.content);
      if(files.size>=MAX_FILES||bytes>MAX_BYTES)throw Error(refusal);
      files.set(row.path,data.revision);
      if(expression?.test(data.content))references.add(row.path);
    }
  }
  return {files,references,fingerprint:fingerprint(files)};
}
function fingerprint(files) {
  const hash=createHash('sha256');
  for(const [name,revision] of [...files.entries()].sort((a,b)=>Buffer.compare(Buffer.from(a[0]),Buffer.from(b[0]))))
    hash.update(JSON.stringify([name,revision])+'\n','utf8');
  return hash.digest('hex');
}
async function generation(project) {
  const file=path.join(project.root,'.leindex','CURRENT');
  let info;
  try{info=await fs.lstat(file);}catch{throw Error('A completed in-project generation is required for rename.');}
  if(!info.isFile()||info.nlink!==1||info.size>24||await fs.realpath(file)!==file)
    throw Error('The in-project generation pointer is not safe to use.');
  const id=(await fs.readFile(file,'utf8')).trim();
  if(!/^\d{1,20}$/.test(id))throw Error('The in-project generation pointer is invalid.');
  const manifest=path.join(project.root,'.leindex','generations',id,'manifest');
  if(await fs.realpath(manifest)!==manifest)throw Error('The in-project generation manifest moved.');
  const meta=await fs.lstat(manifest);
  if(!meta.isFile()||meta.nlink!==1||meta.size>65536)throw Error('The in-project generation manifest is not safe to use.');
  const hash=createHash('sha256').update(await fs.readFile(manifest)).digest('hex');
  return { id, key:id+':'+hash };
}
module.exports={captureSource,fingerprint,generation,eligible};
