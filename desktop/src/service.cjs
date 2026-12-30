// SPDX-License-Identifier: LicenseRef-MITNC-1.0
const fs = require('node:fs/promises');
const path = require('node:path');
const os = require('node:os');
const { randomUUID } = require('node:crypto');
const { captureSource,fingerprint,generation,eligible } = require('./rename-inventory.cjs');
const { namePair,planRename,commitBatch } = require('./rename.cjs');
const { runPhaseSnapshot } = require('./phase.cjs');
const { prepareProfile, processCall, verifyBinary, assertEngine, Mcp, engineEnv } = require('./engine.cjs');
const { selectWorkspace, assertWorkspace, scanDirectory, readFile, relative, enginePath, Edits } = require('./workspace.cjs');

function inputText(value, label, max = 2000) {
  if (typeof value !== 'string' || !value.trim() || value.length > max || value.includes('\0'))
    throw Error(label + ' must be between 1 and ' + max + ' characters.');
  return value.trim();
}
function option(value, options) {
  if (!options.includes(value)) throw Error('Unsupported operation option.');
  return value;
}
const integer = (value, fallback, max) => Number.isInteger(value) ? Math.max(0, Math.min(value, max)) : fallback;
const toArray = value => Array.isArray(value) ? value : [];
const str = (value, max = 4000) => typeof value === 'string' ? value.slice(0, max) : '';
const distinct = items => [...new Map(items.map(x => [x.path+'\u0000'+x.name,x])).values()];
const listStrings = arr => toArray(arr).filter(v => typeof v === 'string').slice(0, 100);

async function eligiblePath(project, value, directories = false) {
  const parts = relative(value);
  let full = project.root;
  for (const [i, part] of parts.entries()) {
    full = path.join(full, part);
    const info = await fs.lstat(full);
    const last = i === parts.length - 1;
    if (info.isSymbolicLink() ||
        !(info.isDirectory() ? (!last || directories) : (last && info.isFile() && info.nlink === 1)))
      throw Error('Not a regular ' + (directories ? 'project location.' : 'project source file.'));
  }
  if (await fs.realpath(full) !== full) throw Error('This path resolved outside its selected location.');
  return full;
}
async function engineLocation(project, value) {
  const rel = enginePath(project, value);
  if (rel) {
    try { await eligiblePath(project, rel); return rel; } catch {}
  }
  return null;
}
async function boundedEntry(project, row, maxText = 600) {
  const file = await engineLocation(project, row?.file_path || row?.file || row?.path);
  if (!file) return null;
  return { path: file, name: str(row.symbol_name || row.name || row.symbol || '', 512),
    line: integer(row.line_number ?? row.line, 1, 10000000),
    type: str(row.symbol_type || row.type || row.kind, 100),
    detail: str(row.signature || row.call_site || row.text, maxText),
    node: str(row.node_id, 4000), score: row.score?.overall };
}
async function prepareProjectStorage(project, signal) {
  const privatePath = path.join(project.root, '.leindex');
  let index;
  try { index = await fs.lstat(privatePath); }
  catch (e) { if (e.code === 'ENOENT') return false; throw e; }
  if (!index.isDirectory() || index.isSymbolicLink() || await fs.realpath(privatePath) !== privatePath)
    throw Error('The project has a linked or irregular .leindex directory. Engine actions are blocked.');
  let count = 0;
  async function visit(dir, depth) {
    if (depth > 12) throw Error('The .leindex metadata exceeds the desktop directory-depth limit.');
    if (await fs.realpath(dir) !== dir) throw Error('The project has a linked .leindex entry. Engine actions are blocked.');
    const entries = await fs.opendir(dir);
    for await (const entry of entries) {
      if (signal?.aborted) throw Error('Operation canceled.');
      if (++count > 125000) throw Error('The .leindex metadata exceeds the desktop validation limit.');
      const full = path.join(dir, entry.name);
      const info = await fs.lstat(full);
      if (info.isSymbolicLink()) throw Error('The project has a linked .leindex entry. Engine actions are blocked.');
      if (info.isDirectory()) await visit(full, depth + 1);
      else if (!info.isFile() || info.nlink !== 1)
        throw Error('The project has linked or special .leindex files. Engine actions are blocked.');
    }
  }
  await visit(privatePath, 0);
  return true;
}

async function assertLexicalRefreshAllowed(project, attempted) {
  // The offline indexer publishes a new *shared* generation. It must never
  // supersede an existing neural generation. LeIndex v2.2.x writes format-v1
  // generation headers; unknown/legacy stores are deferred to the user's CLI.
  const dir = path.join(project.root, '.leindex');
  const refusal = 'Desktop cannot refresh an existing neural or unrecognized index in offline mode. Use your configured LeIndex CLI to refresh it, then reopen this project.';
  let names;
  try { names = await fs.readdir(dir); }
  catch (e) {
    if (e.code !== 'ENOENT') throw e;
    await fs.access(project.root, require('node:fs').constants.W_OK);
    return;
  }
  if (names.some(name => /^(neural.*embeddings|fragment.*embeddings)/i.test(name))) throw Error(refusal);
  await fs.access(dir, require('node:fs').constants.W_OK);
  if (!names.includes('CURRENT')) {
    if (!attempted && (names.includes('index-state.json') || names.includes('generations'))) throw Error(refusal);
    return;
  }
  try {
    const pointer = path.join(dir, 'CURRENT');
    const pointerInfo = await fs.lstat(pointer);
    if (!pointerInfo.isFile() || pointerInfo.nlink !== 1 || pointerInfo.size > 24) throw Error(refusal);
    const number = (await fs.readFile(pointer, 'utf8')).trim();
    if (!/^\d{1,20}$/.test(number)) throw Error(refusal);
    const manifest = path.join(dir, 'generations', number, 'manifest');
    if (await fs.realpath(manifest) !== manifest) throw Error(refusal);
    const manifestInfo = await fs.lstat(manifest);
    if (!manifestInfo.isFile() || manifestInfo.nlink !== 1 || manifestInfo.size > 65536) throw Error(refusal);
    const data = await fs.readFile(manifest);
    if (data.length < 60 || data.subarray(0, 9).toString() !== 'LIDX-GEN1' ||
        data.readUInt16LE(9) !== 1 || data.readBigUInt64LE(11) !== BigInt(number)) throw Error(refusal);
    let pos = 19;
    const model = () => {
      const len = data.readBigUInt64LE(pos);
      pos += 8;
      if (len > 128n || pos + Number(len) > data.length) throw Error(refusal);
      const string = data.subarray(pos, pos + Number(len)).toString();
      pos += Number(len);
      return string;
    };
    if (model() !== 'tfidf-hybrid' || model() !== '' || data.readUInt32LE(pos) !== 768)
      throw Error(refusal);
    // Same format-v1 LayerKind enum and canonical empty digest verified against
    // both real release engines. Model identity alone is NOT evidence.
    pos += 4 + 32 + 32;
    const entries = data.readBigUInt64LE(pos); pos += 8;
    if (entries < 5n || entries > 8n || data.length !== pos + Number(entries) * 36) throw Error(refusal);
    const layers = new Map();
    for (let i = 0; i < Number(entries); i++) {
      const kind = data.readUInt32LE(pos);
      if (kind > 7 || layers.has(kind)) throw Error(refusal);
      layers.set(kind, data.subarray(pos + 4, pos + 36).toString('hex'));
      pos += 36;
    }
    const emptyNeural = '70c1fe3f300c619a444ccd181c067ca38f773a505ec3861a77218f2727f6e4b9';
    if (![0,1,2,3,4].every(kind => layers.has(kind)) || layers.has(7) ||
        layers.get(2) !== emptyNeural) throw Error(refusal);
    const emptyBlob = path.join(dir, 'cas', '70', emptyNeural);
    const blobInfo = await fs.lstat(emptyBlob);
    if (!blobInfo.isFile() || blobInfo.nlink !== 1 || blobInfo.size !== 116 ||
        await fs.realpath(emptyBlob) !== emptyBlob) throw Error(refusal);
    const buffer = await fs.readFile(emptyBlob);
    if (buffer.length !== 116 || buffer.subarray(0, 9).toString() !== 'LIDX-BLB1' || buffer[9] !== 1 ||
        buffer.subarray(10, 42).toString('hex') !== emptyNeural || buffer.readBigUInt64LE(42) !== 66n ||
        buffer.subarray(50).toString('hex') !== '4c4944582d4e524c31020000000000000000000000000000000000803f00000000af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f326200')
      throw Error(refusal);
  } catch { throw Error(refusal); }
}

class WorkspaceService {
  engine = null;
  project = null;
  session = null;
  sessionEpoch = 0;
  running = null;
  edited = false;
  selectedEngine = '';
  recents = [];
  edits = new Edits();
  closed = false;
  mutation = null;
  indexAttempts = new Set();
  phaseAbort = null;
  renamePlan = null;
  renameSequence = 0;
  renameUndo = null;
  renameBaseline = null;

  constructor(dir, onProgress = () => {}) {
    this.profile = path.join(dir, 'engine');
    this.settingsFile = path.join(dir, 'settings.json');
    this.onProgress = onProgress;
  }
  async initialize(explicitBinary) {
    await prepareProfile(this.profile);
    let saved = {};
    try { saved = JSON.parse(await fs.readFile(this.settingsFile, 'utf8')) || {}; } catch {}
    this.recents = toArray(saved.recent).filter(p => typeof p === 'string' && path.isAbsolute(p)).slice(0, 8);
    const binaryName = process.platform === 'win32' ? 'leindex.exe' : 'leindex';
    const candidates = [explicitBinary, saved.binary, path.join(os.homedir(), '.leindex','bin',binaryName),
      path.join(os.homedir(), '.cargo','bin',binaryName), path.join(os.homedir(), '.local','bin',binaryName),
      ...process.platform === 'win32' ? [] : ['/usr/local/bin/leindex', '/usr/bin/leindex', '/opt/homebrew/bin/leindex']];
    for (const candidate of candidates.filter(Boolean)) {
      try {
        this.engine = await verifyBinary(candidate, this.profile);
        this.selectedEngine = candidate;
        break;
      } catch (e) {
        if (candidate === explicitBinary || candidate === saved.binary)
          this.engineError = e.code === 'ENOENT' ? 'The previously selected engine was not found.' : e.message;
      }
    }
    return this.info();
  }
  async persist() {
    const temp = this.settingsFile + '-' + randomUUID();
    await fs.writeFile(temp, JSON.stringify({ recent: this.recents, binary: this.selectedEngine }), { flag: 'wx', mode: 0o600 });
    try { await fs.rename(temp, this.settingsFile); } finally { await fs.rm(temp, { force: true }); }
  }
  info() {
    return { project: this.project && { name: this.project.name, root: this.project.root, id: this.project.id },
      engine: this.engine && { version: this.engine.version, path: this.engine.binary },
      renameReady: this.renameBaseline?.project===this.project?.id && !!this.renameBaseline,
      canUndoRename: !!this.renameUndo && this.renameUndo.project===this.project?.id,
      engineError: this.engine ? '' : this.engineError || '', recents: [...this.recents], offline: true, dirty: this.edited };
  }
  invalidate() { this.sessionEpoch++; this.session?.close(); this.session = null; this.renamePlan = null; }
  async mutate(name, act) {
    if (this.closed) throw Error('LeIndex Desktop is closing.');
    if (this.mutation) throw Error('Complete the current ' + this.mutation + ' before starting another project change.');
    this.mutation = name;
    try { return await act(); } finally { this.mutation = null; }
  }
  async open(dir) {
    return this.mutate('project change', async () => {
      const project = await selectWorkspace(dir);
      if (this.closed) throw Error('LeIndex Desktop is closing.');
      this.invalidate(); this.edits.clear(); this.renameUndo = null; this.renameBaseline = null; this.project = project; this.edited = false;
      this.recents = [project.root, ...this.recents.filter(p => p !== project.root)].slice(0, 8);
      await this.persist();
      return this.info();
    });
  }
  async openRecent(dir) {
    if (!this.recents.includes(dir)) throw Error('This is not a recent project. Choose a folder to open it.');
    return this.open(dir);
  }
  async forgetRecent(dir) {
    return this.mutate('settings change', async () => {
      this.recents = this.recents.filter(item => item !== dir);
      if (!this.closed) await this.persist();
      return this.info();
    });
  }
  async useEngine(binary) {
    return this.mutate('engine change', async () => {
      const verified = await verifyBinary(binary, this.profile);
      if (this.closed) throw Error('LeIndex Desktop is closing.');
      this.invalidate(); this.renameBaseline = null; this.engine = verified; this.selectedEngine = binary;
      await this.persist();
      return this.info();
    });
  }
  async checked(projectId) {
    const project = this.project;
    if (!project || project.id !== projectId) throw Error('This request is no longer for the selected project.');
    await assertWorkspace(project);
    if (this.project !== project || this.closed) throw Error('Project selection changed.');
    return project;
  }
  async tool(project, name, args, sessionEpoch) {
    if (sessionEpoch !== this.sessionEpoch) throw Error('Operation canceled before the engine connected.');
    if (this.mutation) throw Error('A project change is active. Wait for it to finish before retrying.');
    const engine = this.engine;
    await assertEngine(engine);
    await assertWorkspace(project);
    if (!this.session || this.session.status === 'closed') {
      if (!await prepareProjectStorage(project)) {
        if (name === 'leindex_manage' && args.action === 'state') return { status: 'not_indexed', usable: false };
        throw Error('Build the project index before using engine-backed tools.');
      }
    } else {
      const storage = path.join(project.root, '.leindex');
      if (await fs.realpath(storage) !== storage)
        throw Error('Project index location changed. Reopen the project.');
    }
    if (sessionEpoch !== this.sessionEpoch) throw Error('Operation canceled before the engine connected.');
    if (this.project !== project || this.engine !== engine || this.mutation || this.closed)
      throw Error('The project, engine, or index operation changed. Retry.');
    if (!this.session || this.session.status === 'closed')
      this.session = new Mcp(engine, project.root, this.profile);
    const session = this.session;
    const data = await session.tool(name, { ...args, project_path: project.root, tier: 'l2' });
    if (session !== this.session || project !== this.project) throw Error('Project changed. Discarding the previous result.');
    return data;
  }

  async verifyRenameLive(project, baseline, word) {
    if(!baseline||baseline.project!==project.id)
      throw Error('A checked Desktop index is required for rename. Force a full reindex in Settings first.');
    const now=await generation(project);
    if(now.key!==baseline.generation)
      throw Error('The index generation changed since review. Reindex and review again.');
    const state=await captureSource(project,word);
    if(state.fingerprint!==baseline.fingerprint)
      throw Error('Unreviewed project source changed. No files were changed. Refresh the index and preview again.');
    if((await generation(project)).key!==now.key)
      throw Error('The index generation changed during source verification. Review again.');
    return { ...state,generation:now };
  }
  async verifyIndexedRenameScope(project, state, count, sessionEpoch) {
    if(!Number.isInteger(count)||count<1||count>state.files.size)
      throw Error('The live source inventory does not cover the engine index. Use the CLI for this project.');
    const seen=new Set();
    let offset=0, more=true;
    while(more) {
      const data=await this.tool(project,'leindex_explore',{mode:'project_map',depth:10,offset,limit:180,
        token_budget:20000,include_symbols:false},sessionEpoch);
      const entries=toArray(data.files);
      if(data.total_files_in_scope!==count||!entries.length||offset>=count)
        throw Error('The full indexed file set could not be verified. Use the CLI for this project.');
      for(const row of entries) {
        const value=enginePath(project,row.relative_path||row.path);
        if(!value||!state.files.has(value)||seen.has(value))
          throw Error('The index includes files Desktop cannot safely inspect. Use the CLI for this project.');
        seen.add(value);
      }
      offset+=entries.length;
      more=data.has_more===true;
    }
    if(seen.size!==count)
      throw Error('The full indexed file set could not be verified. Use the CLI for this project.');
  }
  async verifyRenameTreeAfterWrite(project, state, done) {
    const expected=new Map(state.files);
    for(const item of done)if(eligible(item.path))expected.set(item.path,item.revision);
    const after=await captureSource(project);
    if(after.fingerprint!==fingerprint(expected)||(await generation(project)).key!==state.generation.key)
      throw Error('The project or index changed during the rename.');
  }

  async runIndex(project, force = false) {
    return this.mutate('index operation', async () => {
      const engine = this.engine;
      const abort = new AbortController();
      this.running = abort;
      const priorBaseline=this.renameBaseline;
      this.renameBaseline=null;
      this.invalidate();
      const started = Date.now();
      const notify = message => this.onProgress({ id: project.id, elapsed: Date.now() - started, message });
      let timer;
      const key = project.root + ':' + project.stat.dev + ':' + project.stat.ino;
      try {
        notify('Checking project index');
        await assertEngine(engine);
        await assertWorkspace(project);
        if (abort.signal.aborted) throw Error('Operation canceled.');
        // An explicit build authorizes in-project metadata. Create it before
        // starting LeIndex so an existing alternate cache is never selected.
        try { await fs.mkdir(path.join(project.root, '.leindex'), { mode: 0o700 }); }
        catch (e) { if (e.code !== 'EEXIST') throw e; }
        if (!await prepareProjectStorage(project, abort.signal))
          throw Error('The project index directory disappeared during validation.');
        await assertLexicalRefreshAllowed(project, this.indexAttempts.has(key));
        let before;
        try{before=await captureSource(project,undefined,abort.signal);}catch{if(abort.signal.aborted)throw Error('Operation canceled.');}
        await assertWorkspace(project);
        if (abort.signal.aborted) throw Error('Operation canceled.');
        if (this.project !== project || this.engine !== engine || this.closed)
          throw Error('The project or engine changed.');
        this.indexAttempts.add(key);
        notify('Starting the LeIndex indexer');
        timer = setInterval(() => notify('Indexing local source'), 1000);
        const result = await processCall(engine.binary, ['index', project.root, '--progress', ...(force === true ? ['--force'] : [])],
          { cwd: project.root, home: this.profile, timeout: 30 * 60 * 1000, signal: abort.signal });
        this.edited = false;
        if(before&&!abort.signal.aborted)try {
          const after=await captureSource(project,undefined,abort.signal);
          const current=await generation(project);
          const completed=/indexing complete/i.test(result.stdout);
          const reused=priorBaseline?.project===project.id&&priorBaseline.fingerprint===after.fingerprint&&priorBaseline.generation===current.key;
          if(after.fingerprint===before.fingerprint&&(completed||reused))
            this.renameBaseline={project:project.id,generation:current.key,fingerprint:after.fingerprint};
        }catch{}
        return { message: result.stdout.trim().slice(0, 1300), completed: true,renameReady:!!this.renameBaseline };
      } finally {
        clearInterval(timer);
        this.running = null;
        notify('');
      }
    });
  }
  close() {
    this.closed = true;
    this.running?.abort(); this.phaseAbort?.abort(); this.invalidate(); this.edits.clear();
  }

  async invoke(op, payload, confirm = async () => false) {
    const sessionEpoch = this.sessionEpoch;
    const p = payload && typeof payload === 'object' ? payload : {};
    if (op === 'info') return this.info();
    if (op === 'openRecent') return this.openRecent(p.path);
    if (op === 'forgetRecent') return this.forgetRecent(p.path);
    const project = await this.checked(p.project);
    const scope = async value => {
      if (!value) return undefined;
      return eligiblePath(project, value, true);
    };
    const exploration = (mode, args) => this.tool(project, 'leindex_explore', { mode, ...args }, sessionEpoch);
    const analysis = (mode, args) => this.tool(project, 'leindex_analyze', { mode, ...args }, sessionEpoch);
    switch (op) {
      case 'list': return scanDirectory(project, p.path || '');
      case 'read': {
        const data = await readFile(project, p.path);
        return { ...data, canUndo: this.edits.undo?.project === project.id && this.edits.undo.path === p.path };
      }
      case 'preview': return this.edits.preview(project, p.path, p.revision, p.draft);
      case 'save': return this.mutate('source save', async () => {
        if (this.project !== project) throw Error('Project state changed. Review the edit again.');
        const token = inputText(p.token, 'Review token', 40);
        const record = this.edits.previews.get(token);
        if (!record || record.project !== project.id) throw Error('Review the change before saving.');
        if (!await confirm('Save reviewed changes?', record.value)) return { canceled: true };
        if (this.closed || this.project !== project) throw Error('Project state changed. Review the edit again.');
        const out = await this.edits.save(project, token);
        this.renameUndo = null; this.renameBaseline = null;
        this.edited = true; this.invalidate();
        return { ...out, canUndo: true };
      });
      case 'undo': return this.mutate('source undo', async () => {
        if (this.project !== project) throw Error('Project state changed. Reopen the file.');
        const value = relative(p.path).join('/');
        if (!await confirm('Undo the last desktop save?', value)) return { canceled: true };
        if (this.closed || this.project !== project) throw Error('Project state changed. Reopen the file.');
        const out = await this.edits.undoLast(project, value);
        this.renameUndo = null; this.renameBaseline = null;
        this.edited = true; this.invalidate();
        return { ...out, canUndo: false };
      });
      case 'index': return this.runIndex(project, p.force === true);
      case 'cancelIndex': this.running?.abort(); return {};
      case 'cancelQuery': this.phaseAbort?.abort(); this.invalidate(); return {};
      case 'status': {
        const s = await this.tool(project, 'leindex_manage', { action: 'state' }, sessionEpoch);
        return { status: str(s.status), count: s.indexed_file_count, generation: s.generation,
          changed: s.dirty_file_count, unindexed: s.changed_unindexed_count, problem: str(s.last_failure), phase: str(s.phase),
          usable: s.usable === true, dirty: this.edited };
      }
      case 'search': {
        const query = inputText(p.query, 'Query');
        const subdir = await scope(p.scope);
        const offset = integer(p.offset, 0, 10000);
        const mode = option(p.mode, ['code', 'prose', 'exact', 'semantic', 'auto', 'find', 'structural']);
        let data, rows;
        if (mode === 'find' || mode === 'structural') {
          data = await exploration(mode, { pattern: query, scope: p.scope || undefined, limit: 50, offset,
            ...(mode === 'find' ? { context_lines: 0, include_tests: true } :
              p.lang ? { lang: option(p.lang, ['rust','python','javascript','typescript','go','java','c','cpp','json','html','css','yaml']) } : {}) });
          rows = [];
          for (const group of toArray(data.files)) {
            for (const hit of toArray(group.hits || group.matches))
              rows.push({ ...hit, file: group.file || group.path, name: hit.symbol || hit.name || (mode === 'structural' ? 'AST match' : 'Text match') });
          }
          if (!rows.length) rows = toArray(data.results || data.matches);
        } else {
          data = await exploration('search', { query, scope: subdir, search_mode: mode, top_k: 20, offset });
          rows = toArray(data.results);
        }
        const hits = (await Promise.all(rows.slice(0, 80).map(row => boundedEntry(project, row)))).filter(Boolean);
        return { hits, offset, more: data.has_more === true,
          next: data.next_offset ?? (offset + (mode === 'find' || mode === 'structural' ? 50 : 20)),
          filtered: Math.max(0, rows.length - hits.length), partial: data.retrieval?.partial === true || data.complete === false,
          backend: str(data.retrieval?.neural_status || (mode === 'find' ? data.source_freshness : ''), 80),
          freshness: str(data._meta?.freshness?.warning, 220) };
      }
      case 'map': {
        const offset = integer(p.offset, 0, 20000);
        const data = await exploration('project_map', { path: await scope(p.scope), depth: 6, include_symbols: true, limit: 30, offset });
        const files = (await Promise.all(toArray(data.files).slice(0, 30).map(async row => {
          const value = await engineLocation(project, row.relative_path || row.path);
          return value && { path: value, in: row.incoming_dependencies, out: row.outgoing_dependencies,
            count: row.symbol_count, symbols: listStrings(row.top_symbols).slice(0, 12) };
        }))).filter(Boolean);
        return { files, offset, more: data.has_more === true, next: offset + 30, count: data.total_files_in_scope,
          freshness: str(data._meta?.freshness?.warning, 220) };
      }
      case 'symbol': {
        const symbol = inputText(p.symbol, 'Symbol', 512);
        const subdir = await scope(p.scope);
        const data = await exploration('symbol_lookup', { symbol, scope: subdir, depth: 2, include_source: false, max_latency_ms: 2500 });
        const map = rows => Promise.all(toArray(rows).slice(0, 60).map(record => boundedEntry(project, record)));
        const [callers, callees] = await Promise.all([map(data.callers), map(data.callees)]);
        const definition = await boundedEntry(project, data);
        if (definition && Array.isArray(data.byte_range) && Number.isInteger(data.byte_range[0])) {
          try {
            const text = (await readFile(project, definition.path)).content;
            const prefix = Buffer.from(text).subarray(0, data.byte_range[0]).toString('utf8');
            definition.line = prefix.split('\n').length;
          } catch {} // source can change or exceed the editor limit
        }
        if (!definition) throw Error('LeIndex found no definition inside a browseable file in this project.');
        return { definition, callers: callers.filter(Boolean), callees: callees.filter(Boolean),
          truncated: data.callers_truncated === true || data.callees_truncated === true,
          freshness: str(data._meta?.freshness?.warning, 220) };
      }
      case 'impact': {
        const symbol = inputText(p.symbol, 'Symbol', 512);
        const data = await analysis('impact', { symbol, depth: integer(p.depth, 3, 5) || 1,
          change_type: option(p.change || 'modify', ['modify', 'delete', 'rename']) });
        const target = await engineLocation(project, data.file);
        if (!target) throw Error('Impact target is outside a browseable project file.');
        if (p.path && target !== p.path)
          throw Error('LeIndex resolved the impact target to a different definition. Use a fully qualified symbol.');
        return { symbol: str(data.symbol, 512), risk: str(data.risk_level, 80), summary: str(data.summary),
          files: data.transitive_affected_files, callers: listStrings(data.direct_callers),
          affected: listStrings(data.transitive_affected_symbols), freshness: str(data._meta?.freshness?.warning, 220) };
      }
      case 'fileSummary': {
        const file = await eligiblePath(project, p.path);
        const data = await exploration('file_summary', { file_path: file });
        return { role: str(data.module_role, 150), language: str(data.language, 60), count: data.symbol_count,
          truncated: data.symbols_truncated === true,
          symbols: toArray(data.symbols).slice(0, 120).filter(x => x.type !== 'file_summary').map(x => ({
            name: str(x.name, 500), type: str(x.type, 60), callers: toArray(x.dependents).length, callees: toArray(x.dependencies).length
          })) };
      }
      case 'renamePreview': {
        if(this.edited) throw Error('Refresh the index after Desktop writes before previewing a rename.');
        this.renamePlan=null;
        const sequence=++this.renameSequence;
        const {oldName,newName}=namePair(inputText(p.symbol,'Current symbol',80),inputText(p.newName,'New name',80));
        await eligiblePath(project,p.path);
        const baseline=this.renameBaseline;
        const start=await this.verifyRenameLive(project,baseline,oldName);
        const current=await this.tool(project,'leindex_manage',{action:'state'},sessionEpoch);
        if(current.usable!==true||String(current.generation)!==baseline.generation.split(':')[0])
          throw Error('LeIndex does not report the verified current generation. Refresh the index before renaming.');
        await this.verifyIndexedRenameScope(project,start,current.indexed_file_count,sessionEpoch);
        const found=await exploration('find',{target:'symbols',pattern:oldName,output:'definitions',
          word:true,case:'sensitive',include_tests:true,limit:30});
        const names=toArray(found.symbols).filter(row=>row.exact===true&&row.name===oldName);
        if(found.has_more||found.total_symbols!==1||names.length!==1||names[0].stale||
           await engineLocation(project,names[0].file)!==p.path)
          throw Error('Rename needs exactly one current definition matching the selected file. Ambiguous definitions are not applied.');
        const report=await this.tool(project,'leindex_edit',{action:'rename',old_name:oldName,
          new_name:newName,preview_only:true,scope:project.root},sessionEpoch);
        const files=await planRename(project,oldName,newName,p.path,report);
        const live=await this.verifyRenameLive(project,baseline,oldName);
        const reviewed=new Set(files.map(row=>row.path));
        if(files.some(row=>!live.files.has(row.path)||live.files.get(row.path)!==row.revision)||
           [...live.references].some(candidate=>!reviewed.has(candidate)))
          throw Error('Live source has references outside the reviewed plan. No files were changed. Refresh or use your CLI.');
        const v=report.validation;
        const accepted=v?.has_errors===false &&
          Array.isArray(v.syntax_errors) && Array.isArray(v.reference_issues) && Array.isArray(v.semantic_drift) &&
          !v.syntax_errors.some(row=>row.severity==='Error') && report.pdg_status!=='not_loaded';
        const token=accepted?randomUUID():null;
        const diagnostics=[];
        for(const [rows,label] of [[report.validation?.syntax_errors,'Syntax'],[report.validation?.reference_issues,'Reference'],
          [report.validation?.semantic_drift,'Change']]) {
          for(const row of toArray(rows).slice(0,14)){
            const value=row.file?await engineLocation(project,row.file):null;
            diagnostics.push({kind:label,message:str(row.message||row.description||row.impact,500),path:value,
              location:str(row.location||row.line?.toString(),60)});
          }
        }
        if(report.warning)diagnostics.push({kind:'Engine',message:str(report.warning,700),path:null});
        if(this.project!==project||this.sessionEpoch!==sessionEpoch||this.mutation||sequence!==this.renameSequence)
          throw Error('Project or index changed during review. Preview the rename again.');
        if(token)this.renamePlan={token,project:project.id,epoch:sessionEpoch,files,baseline,oldName,until:Date.now()+5*60*1000};
        return {oldName,newName,accepted,token,files:files.map(({path,diff})=>({path,diff})),
          risk:str(report.validation?.impact_report?.risk_level,80),diagnostics};
      }
      case 'renameApply': return this.mutate('reviewed multi-file rename',async()=>{
        const review=this.renamePlan;
        if(!review||review.token!==p.token||review.epoch!==this.sessionEpoch||review.project!==project.id||
           review.until<Date.now()||this.project!==project)
          throw Error('Preview the current rename again before applying it.');
        try { await this.verifyRenameLive(project,review.baseline,review.oldName); }
        catch(e) { this.renamePlan=null;this.renameBaseline=null;throw e; }
        if(!await confirm('Apply the reviewed rename?',review.files.map(row=>row.path).join('\n')))
          return {canceled:true};
        if(this.closed||this.project!==project||review.epoch!==this.sessionEpoch||review!==this.renamePlan)
          throw Error('Project state changed. Review the rename again.');
        this.invalidate();
        this.renameBaseline=null;
        try {
          const live=await this.verifyRenameLive(project,review.baseline,review.oldName);
          if(this.closed||this.project!==project)throw Error('Project closed during review.');
          const rollback=await commitBatch(project,review.files,undefined,done=>this.verifyRenameTreeAfterWrite(project,live,done));
          this.edits.clear();this.edited=true;this.renameUndo={project:project.id,files:rollback};
          return {paths:rollback.map(x=>x.path),canUndo:true};
        }catch(e){if(e.rollbackIncomplete)this.edited=true;throw e;}
      });
      case 'renameUndo': return this.mutate('reviewed rename undo',async()=>{
        const last=this.renameUndo;
        if(!last||last.project!==project.id||this.project!==project)throw Error('No rename is available to undo.');
        if(!await confirm('Undo the last reviewed rename?',last.files.map(row=>row.path).join('\n')))
          return {canceled:true};
        if(this.closed||this.project!==project||last!==this.renameUndo)
          throw Error('Project state changed. Reopen the project.');
        this.invalidate();
        try {
          await commitBatch(project,last.files);
          this.edits.clear();this.edited=true;this.renameUndo=null;this.renameBaseline=null;
          return {paths:last.files.map(x=>x.path),canUndo:false};
        }catch(e){if(e.rollbackIncomplete)this.edited=true;throw e;}
      });
      case 'readSymbol':
      case 'nodeContext': {
        const symbol = inputText(p.symbol,'Symbol',512);
        const abs = await eligiblePath(project,p.path);
        const data = await exploration('read_symbol',{
          symbol,file_path:abs,include_dependencies:true,max_latency_ms:2200,token_budget:3300
        });
        const value = await engineLocation(project,data.file);
        if (!value || value !== p.path) throw Error('LeIndex resolved a different file for this symbol.');
        const relations = async rows => (await Promise.all(toArray(rows).slice(0,40)
          .map(row=>boundedEntry(project,row)))).filter(Boolean);
        const sym = {name:str(data.qualified_name||data.symbol,512),path:value,
          first:integer(data.line_start,1,10000000),last:integer(data.line_end,1,10000000),
          code:str(data.source,32000),language:str(data.language,80),type:str(data.type,80),
          sourceTruncated:data.source_truncated===true,partial:data.retrieval?.partial===true,
          callers:await relations(data.callers),callees:await relations(data.callees),dependencies:await relations(data.dependencies)};
        if (op === 'readSymbol') return sym;
        if (typeof data.node_id !== 'string' || data.symbol_index_miss)
          throw Error('There is no indexed graph node for this live symbol. Refresh the index and try again.');
        const extra = await exploration('context',{node_id:data.node_id,token_budget:3300,max_latency_ms:2200});
        const linked = await relations(extra.results);
        return { ...sym, related:distinct(linked), tokens:extra.tokens_used,
          partial:sym.partial||extra.retrieval?.pdg_status==='partial',
          freshness:str(extra._meta?.freshness?.warning,240) };
      }
      case 'deep': {
        const query=inputText(p.query,'Question',1600);
        const context=typeof p.context==='string'&&p.context.trim()?inputText(p.context,'Task context',1600):undefined;
        const data=await analysis('deep',{query,task_context:context,token_budget:3300,max_latency_ms:3500});
        const items=(await Promise.all(toArray(data.results).slice(0,24).map(async row=>{
          const entry=await boundedEntry(project,row);
          return entry&&{...entry,code:str(row.context,6000)};
        }))).filter(Boolean);
        return { items,tokens:data.tokens_used,partial:data.retrieval?.pdg_status==='partial',
          freshness:str(data._meta?.freshness?.warning,240) };
      }
      case 'phase': return this.mutate('snapshot analysis',async()=>{
        if(this.project!==project) throw Error('Project selection changed. Retry.');
        const engine=this.engine;
        await assertEngine(engine);
        await assertWorkspace(project);
        if(sessionEpoch!==this.sessionEpoch) throw Error('Phase analysis canceled.');
        const abort=new AbortController();
        this.phaseAbort=abort;
        try {
          const abs=await scope(p.scope);
          const target=abs?{relative:p.scope,file:(await fs.stat(abs)).isFile()}:null;
          const chosen=option(String(p.phase||'all'),['all','1','2','3','4','5']);
          return await runPhaseSnapshot({workspace:project,target,requestedPhase:chosen,engine,
            home:this.profile,signal:abort.signal});
        }finally{this.phaseAbort=null;}
      });
      case 'diagnostics': {
        const data = await analysis('diagnostics', {});
        return { status: str(data.index_health, 90), backend: str(data.embedding_model, 120),
          files: data.indexed_files, nodes: data.pdg_nodes, edges: data.pdg_edges, size: data.db_size_bytes,
          cache: data.cache_hit_rate, issues: toArray(data.issues).map(i => str(typeof i === 'string' ? i : i?.message)).filter(Boolean).slice(0, 16) };
      }
      case 'agentConfig': {
        await assertEngine(this.engine);
        const env = Object.fromEntries(Object.entries(engineEnv(this.profile)).filter(([key]) => key.startsWith('LEINDEX_') || key === 'OTEL_SDK_DISABLED'));
        return { mcpServers: { leindex: { command: this.engine.binary, args: ['mcp','--project',project.root], env } } };
      }
      default: throw Error('Unknown desktop action.');
    }
  }
}

module.exports = { WorkspaceService };
