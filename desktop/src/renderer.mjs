// SPDX-License-Identifier: LicenseRef-MITNC-1.0
import { takeDraftSnapshot, isCurrentDraft, isSourceLocked, canClearBatchDraft } from './review-state.mjs';

const api = window.leindex;
const $ = id => document.getElementById(id);
const root = $('view');
const s = {
  info: null, view: 'source', status: null, progress: null, folder: '', tree: null, file: null, draft: null,
  review: null, draftVersion: 0, currentLine: 1, summary: null, search: null, graph: null, map: null, impact: null, diag: null,
  q: '', mode: 'code', scope: '', lang: '', symbol: '', symbolScope: '', impactChange: 'modify', depth: 3,
  renameName: '', renameReview: null, renameChanges: 0,
  symbolDetail: null, deepResult: null, phaseResult: null, question: '', taskContext: '', phaseScope: '', phaseSelection: 'all',
  message: '', messageError: false, pending: new Set(),
};
const epoch = {};
function el(tag, text, klass) {
  const node = document.createElement(tag);
  if (text !== undefined && text !== null) node.textContent = String(text);
  if (klass) node.className = klass;
  return node;
}
function append(parent, ...children) { children.filter(Boolean).forEach(child => parent.append(child)); return parent; }
function btn(label, action, klass = '', disabled = false) {
  const node = el('button', label, klass);
  node.disabled = disabled; node.addEventListener('click', action); return node;
}
function field(label, control) { return append(el('label', null, 'field'), el('span', label), control); }
function input(value, placeholder, set) {
  const node = el('input'); node.value = value; node.placeholder = placeholder;
  node.addEventListener('input', () => set(node.value)); return node;
}
function select(choices, value, set) {
  const node = el('select');
  for (const [val, name] of choices) { const option = el('option', name); option.value = val; node.append(option); }
  node.value = String(value); node.addEventListener('change', () => set(node.value)); return node;
}
function form(fields, action, label, disabled = false) {
  const node = append(el('form', null, 'toolform'), ...fields);
  const submit = el('button', label, 'primary'); submit.type = 'submit'; submit.disabled = disabled;
  node.append(submit);
  node.addEventListener('submit', e => { e.preventDefault(); if (!disabled) void action(); });
  return node;
}
const heading = (tag, title, description) => append(el('div', null, 'section-title'),
  el('span', tag, 'eyebrow'), el('h1', title), el('p', description, 'muted'));
function card(title, ...children) { return append(el('section', null, 'card'), title && el('h2', title), ...children); }
function message(text, error = false) {
  s.message = text || ''; s.messageError = error;
  $('message').textContent = s.message;
  $('message').hidden = !s.message;
  $('message').classList.toggle('is-error', error);
  $('message').setAttribute('role', error ? 'alert' : 'status');
}
const isDirty = () => s.file && s.draft !== null && s.draft.replace(/\r\n|\r/g,'\n') !== s.file.content.replace(/\r\n|\r/g,'\n');
const okToLeave = () => !isDirty() || window.confirm('Discard unsaved edits from ' + s.file.path + '?');
function request(op, payload = {}) { return api[op]({ project: s.info?.project?.id, ...payload }); }
async function run(key, action, consume, { render = true, quiet = false } = {}) {
  const id = (epoch[key] || 0) + 1;
  epoch[key] = id;
  const project = s.info?.project?.id;
  s.pending.add(key);
  if (render) draw();
  try {
    const value = await action();
    if (epoch[key] === id && project === s.info?.project?.id) await consume?.(value);
  } catch (e) {
    if (epoch[key] === id && project === s.info?.project?.id && !quiet) message(e.message, true);
  } finally {
    if (epoch[key] === id) {
      s.pending.delete(key);
      if (render) draw();
    }
  }
}
function labelName(path) { return path.split(/[\\/]/).filter(Boolean).at(-1) || path; }
async function selectProject(method, path) {
  if (s.pending.has('project') || s.progress || s.pending.has('save') || s.pending.has('renameApply') || !okToLeave()) return;
  s.pending.add('project'); draw();
  try {
    const info = await api[method](path ? { path } : {});
    if (!info) return;
    for (const key of Object.keys(epoch)) epoch[key]++;
    s.pending.clear();
    Object.assign(s, { info, view: 'source', folder: '', tree: null, file: null, summary: null, draft: null,
      review: null, status: null, progress: null, search: null, graph: null, map: null, impact: null,
      diag: null, q: '', scope: '', symbol: '', symbolScope: '', symbolDetail: null,
      deepResult: null, phaseResult: null, question: '', taskContext: '', phaseScope: '', renameName: '', renameReview: null });
    message('');
    await Promise.all([list(''), status(true)]);
  } catch (e) { message(e.message, true); }
  finally { s.pending.delete('project'); draw(); }
}
const list = folder => run('tree', () => request('list', { path: folder }), tree => { s.folder = folder; s.tree = tree; });
const status = (quiet = false) => {
  if (!s.info?.engine || !s.info?.project) return;
  return run('status', () => request('status'), value => { s.status = value; }, { render: false, quiet }).then(draw);
};
const diagnostics = () => run('diag', () => request('diagnostics'), data => { s.diag = data; });
async function chooseEngine() {
  await run('engine', () => api.chooseEngine(), info => {
    if (!info) return;
    s.info = info; s.status = null; s.diag = null; s.agentConfig = null;
    s.search = null; s.graph = null; s.impact = null; s.map = null; s.summary = null;
    s.symbolDetail = null; s.deepResult = null; s.phaseResult = null; s.renameReview = null;
    message('Connected to LeIndex ' + info.engine.version + '.');
    void status(true);
  });
}
async function index(force = false) {
  if (force && !window.confirm('Rebuild the index from scratch for this project? This does not edit its source files.')) return;
  if (s.pending.has('index')) return;
  message('');
  await run('index', () => request('index', { force }), value => {
    s.info.dirty = false; s.info.renameReady=value.renameReady; s.status = null; s.summary = null; s.diag = null;
    s.map = null; s.graph = null; s.impact = null; s.search = null;
    s.symbolDetail = null; s.deepResult = null; s.phaseResult = null; s.renameReview = null;
    message(value.message.split('\n').find(line => /complete|up-to-date/i.test(line)) || 'Indexing finished.');
    void status();
  });
}
async function openFile(path, line = 1) {
  if (isSourceLocked(s) || !okToLeave()) return;
  s.view = 'source'; s.summary = null; s.file = null; s.draft = null; s.review = null;
  await run('file', () => request('read', { path }), file => {
    s.file = file; s.currentLine = line;
    requestAnimationFrame(() => $('active-line')?.scrollIntoView({ block: 'center' }));
  });
}
async function loadSummary() {
  const path = s.file?.path;
  if (!path) return;
  await run('summary', () => request('fileSummary', { path }), value => {
    if (s.file?.path === path) s.summary = value;
  });
}
async function preview() {
  if (isSourceLocked(s)) return;
  const snapshot = takeDraftSnapshot(s);
  if (!snapshot.file || snapshot.draft === null) return;
  await run('preview', () => request('preview', {
    path: snapshot.file.path, revision: snapshot.revision, draft: snapshot.draft
  }), value => {
    if (!isCurrentDraft(s, snapshot)) return;
    s.review = { ...value, snapshot };
  });
}
async function save() {
  const file = s.file;
  if (!file || !s.review || !isCurrentDraft(s, s.review.snapshot)) {
    s.review = null; message('The draft changed. Review the current diff before saving.'); draw(); return;
  }
  await run('save', () => request('save', { token: s.review.token }), out => {
    if (out.canceled || s.file !== file) return;
    s.file = { ...file, ...out }; s.draft = null; s.review = null; s.info.dirty = true; s.info.canUndoRename = false; s.info.renameReady = false; s.renameReview = null; s.summary = null;
    s.graph = null; s.impact = null; s.search = null; s.symbolDetail = null; s.deepResult = null; s.phaseResult = null; s.renameReview = null;
    message('Saved ' + file.path + '. Refresh the index to reflect this change.');
  });
}
async function undo() {
  const file = s.file;
  if (!file || !okToLeave()) return;
  await run('save', () => request('undo', { path: file.path }), out => {
    if (out.canceled || s.file !== file) return;
    s.file = { ...file, ...out }; s.draft = null; s.review = null; s.info.dirty = true; s.info.canUndoRename = false; s.info.renameReady = false; s.renameReview = null; s.summary = null;
    s.graph = null; s.impact = null; s.search = null; s.symbolDetail = null; s.deepResult = null; s.phaseResult = null; s.renameReview = null;
    message('Reverted the last desktop save. Refresh the index to reflect the restored file.');
  });
}
async function search(offset = 0) {
  if (s.pending.has('search')) return;
  const query = s.q.trim();
  if (!query) return message('Enter a query to search.', true);
  if (!offset) s.search = null;
  await run('search', () => request('search', { query, mode: s.mode, scope: s.scope.trim(), lang: s.lang, offset }),
    data => { s.search = { ...data, query, mode: s.mode }; });
}
function openGraph(symbol, scope = '') {
  if (!symbol) return;
  s.view = 'graph'; s.symbol = symbol; s.symbolScope = scope; s.impact = null; draw(); void graph();
}
async function graph() {
  if (!s.symbol.trim()) return message('Enter a symbol to inspect.', true);
  const symbol = s.symbol.trim();
  s.graph = null; s.impact = null; s.symbolDetail = null; s.renameReview=null; s.renameName='';
  await run('graph', () => request('symbol', { symbol, scope: s.symbolScope.trim() }), data => { s.graph = data; });
}
async function impact() {
  const symbol = s.graph?.definition.name;
  if (!symbol) return message('Load a definition before analyzing its impact.', true);
  await run('impact', () => request('impact', { symbol, path: s.graph.definition.path, change: s.impactChange, depth: Number(s.depth) }), result => {
    if (s.graph?.definition.name === symbol) s.impact = result;
  });
}
const projectMap = (offset = 0) => run('map', () => request('map', { offset }), data => { s.map = data; });

function drawBar() {
  const project = s.info?.project;
  const engine = s.info?.engine;
  $('project-label').textContent = project?.name || 'No project selected';
  $('project-path').textContent = project?.root || 'Open the folder that contains your source.';
  const healthy = s.status?.usable && s.status?.status === 'fresh' && !s.info?.dirty && !s.status.unindexed;
  const count = s.status?.count ? Number(s.status.count).toLocaleString() + ' indexed files' : '';
  const statusText = s.pending.has('index') ? 'Indexing' : s.info?.dirty ? 'Refresh needed' : !engine ? 'Engine not configured' :
    s.status && !s.status.usable ? 'Index not usable' : s.status?.status && s.status.status !== 'fresh' ?
      s.status.status.replaceAll('_', ' ') + (count ? ' · ' + count : '') :
    s.status?.unindexed ? 'Worktree has unindexed changes' : count || 'No index loaded';
  $('index-status').textContent = statusText;
  $('index-status').title = s.status?.problem || (s.status?.changed ?
    s.status.changed + ' worktree changes reported; ' + (s.status.unindexed ?? 0) + ' not in the index.' : statusText);
  $('index-status').dataset.state = (s.info?.dirty || s.pending.has('index') || s.status?.unindexed) ? 'busy' : healthy ? 'ok' : 'idle';
  $('start-index').disabled = !project || !engine || s.pending.has('index') || s.pending.has('phase') || s.pending.has('renameApply');
  $('start-index').textContent = (s.info?.dirty || s.status?.count) ? 'Refresh index' : 'Build index';
  $('cancel-index').hidden = !s.pending.has('index');
  $('progress').hidden = !s.progress;
  if (s.progress) $('progress').querySelector('span').textContent = s.progress.message + ' · ' + Math.floor(s.progress.elapsed / 1000) + 's';
  $('open').disabled = s.pending.has('project') || s.pending.has('index');
  for (const node of $('nav').querySelectorAll('button')) {
    if (node.dataset.view === s.view) node.setAttribute('aria-current','page'); else node.removeAttribute('aria-current');
  }
  const recent = $('recents'); recent.replaceChildren();
  const recents = s.info?.recents ?? [];
  if (!recents.length) recent.append(el('p', 'Folders you open appear here.', 'sidebar-note'));
  for (const path of recents) {
    const line = el('div', null, 'recent-line');
    const open = btn(labelName(path), () => selectProject('openRecent', path), 'recent-open', s.pending.has('index'));
    open.title = path;
    const remove = btn('×', () => run('forget', () => api.forgetRecent({ path }), info => { s.info = info; }), 'recent-forget');
    remove.setAttribute('aria-label', 'Forget ' + labelName(path));
    append(recent, append(line, open, remove));
  }
}
function empty() {
  return append(el('section', null, 'empty hero'), el('span','01  /  WORKSPACE','eyebrow'),
    el('h1','Start with a project.'),
    el('p','Open a local folder to read its source. Build an index to search, trace dependencies, and see what a change can reach.'),
    btn('Open project folder', () => selectProject('chooseProject'), 'primary', s.pending.has('project')),
    el('small','LeIndex runs locally. Nothing is uploaded.','muted'));
}
function engineTip() {
  if (s.info?.engine) return null;
  return append(el('div', null, 'notice'), el('p','The source browser works without an engine. Choose your installed LeIndex executable to index and analyze this project.'),
    btn('Connect engine', chooseEngine, 'subtle', s.pending.has('engine')));
}
function fileBrowser() {
  const pane = el('section', null, 'file-browser');
  append(pane, el('h2','Files'), el('div', s.folder || '/', 'crumb mono'), s.folder &&
    btn('↑  Parent directory', () => list(s.folder.split('/').slice(0,-1).join('/')), 'tree-row'));
  if (s.pending.has('tree')) pane.append(el('p','Loading folder…','muted'));
  for (const row of s.tree?.files || []) {
    const item = btn((row.type === 'directory' ? '▸  ' : '·  ') + row.name,
      () => row.type === 'directory' ? list(row.path) : openFile(row.path), 'tree-row', s.pending.has('save') || isSourceLocked(s));
    item.title = row.path;
    if (s.file?.path === row.path) item.setAttribute('aria-current','true');
    pane.append(item);
  }
  if (!s.pending.has('tree') && !s.tree?.files.length) pane.append(el('p', 'No browseable entries in this folder.', 'muted'));
  if (s.tree?.truncated) pane.append(el('p','Folder listing reached its ' + s.tree.limit + '-entry limit. Use scoped Search to find files not shown.','muted'));
  return pane;
}
function renderCode(file) {
  const view = el('pre',null,'code-body');
  const text = file.content;
  const parts = text.split('\n');
  const line = Math.max(1, Math.min(s.currentLine || 1, parts.length));
  if (line > 1) view.append(document.createTextNode(parts.slice(0,line-1).join('\n') + '\n'));
  const highlight = el('mark', parts[line-1] || ' ');
  highlight.id = 'active-line'; view.append(highlight);
  if (line < parts.length) view.append(document.createTextNode('\n' + parts.slice(line).join('\n')));
  view.tabIndex = 0; view.setAttribute('aria-label', file.path + ', starting at line ' + line);
  return view;
}
function sourcePane() {
  if (!s.file) return append(el('section',null,'blank source-pane'),
    el('h2',s.pending.has('file') ? 'Opening file…' : 'Select a source file.'),
    el('p','Read files from this workspace or use Search and open a match directly.','muted'));
  const file = s.file;
  const pane = el('section',null,'source-pane');
  const tools = el('div', null,'source-tools');
  const actions = el('div',null,'button-row');
  append(actions, s.draft === null && btn('Edit file', () => { s.draft = file.content; s.draftVersion++; draw({ draftFocus: true }); },'', file.lineEnding === 'mixed' || s.pending.has('index') || isSourceLocked(s)),
    s.draft !== null && btn('Review diff', preview, 'primary', !isDirty() || s.pending.has('preview') || s.pending.has('save') || isSourceLocked(s)),
    s.draft !== null && btn('Discard edit', () => { if (okToLeave()) { s.draft=null; s.review=null; draw(); } },'',s.pending.has('save') || isSourceLocked(s)),
    s.draft === null && file.canUndo && btn('Undo last save', undo,'', s.pending.has('save') || s.pending.has('index') || isSourceLocked(s)),
    btn('Symbols', loadSummary, '', !s.info.engine || s.pending.has('summary') || isSourceLocked(s)));
  append(tools, append(el('div'), el('h2',labelName(file.path)), el('div',file.path,'muted mono')), actions);
  pane.append(tools);
  if (file.lineEnding === 'mixed') pane.append(el('p','Mixed or legacy line endings: reading only.','notice'));
  if (s.draft === null) pane.append(renderCode(file));
  else {
    const editor = el('textarea',null,'code-body editor');
    editor.id = 'draft'; editor.value = s.draft; editor.spellcheck = false; editor.wrap = 'off'; editor.readOnly = s.pending.has('save') || isSourceLocked(s);
    editor.setAttribute('aria-label','Edit ' + file.path);
    const previewButton = Array.from(actions.children).find(node => node.textContent === 'Review diff');
    editor.addEventListener('input', () => {
      if(isSourceLocked(s)){editor.value=s.draft;return;}
      s.draft = editor.value;
      s.draftVersion++;
      if (s.review) { s.review = null; $('review-pane')?.remove(); }
      previewButton.disabled = !isDirty();
    });
    pane.append(editor);
  }
  if (s.review) {
    const review = card('Review on-disk changes', el('p','Only the changes below will be written.','muted'),
      el('pre',s.review.diff,'diff'),
      btn('Save reviewed changes',save,'primary',s.pending.has('save') || s.pending.has('index') || isSourceLocked(s)));
    review.id = 'review-pane'; pane.append(review);
  }
  if (s.summary) {
    pane.append(card('File symbols', el('p',(s.summary.role || s.summary.language) +
      ' · ' + (s.summary.count ?? 0) + ' indexed entries','muted'),
      ...s.summary.symbols.map(x => btn(x.name + '  ·  ' + x.type + '  ·  ' + x.callers + ' in / ' + x.callees + ' out',
        () => openGraph(x.name,file.path),'symbol-row')), s.summary.truncated && el('p','Symbol catalog is truncated.','muted')));
  }
  return pane;
}
function sourceView() {
  return append(el('div', null,'content-stack'), engineTip(),
    append(el('div',null,'source-grid'),fileBrowser(),sourcePane()));
}

function searchView() {
  const modes = [['code','Ranked code'],['prose','Ranked prose'],['exact','Ranked exact symbols'],['semantic','Conceptual ranking'],
    ['auto','Automatic ranking'],['find','Exact source text'],['structural','AST pattern']];
  const controls = form([
    field('Query', input(s.q, 'e.g. inventory total', v => { s.q = v; })),
    field('Mode', select(modes, s.mode, v => { s.mode = v; draw(); })),
    field('Scope (optional)', input(s.scope, 'e.g. src or src/report.py', v => { s.scope = v; })),
    s.mode === 'structural' && field('AST language', select([['','Infer from scope'],
      ...['rust','python','javascript','typescript','go','java','c','cpp','json','html','css','yaml'].map(v => [v,v])],
      s.lang, v => { s.lang = v; })),
  ], search, s.pending.has('search') ? 'Searching…' : 'Search', !s.info.engine || s.pending.has('search') || s.pending.has('index'));
  controls.querySelector('input').type = 'search';
  const page = append(el('div',null,'content-stack'), heading('02  /  RETRIEVAL','Search your project',
    'Use ranked search for concepts and symbols, exact text for live source, or AST patterns for structural matches.'),
    engineTip(), controls,
    el('p','Desktop profile: local text and code structure. Neural embeddings and remote services are disabled.','muted'));
  if (s.pending.has('search'))
    page.append(btn('Cancel search', async () => {
      try {
        epoch.search++;
        await request('cancelQuery');
        message('Search canceled.');
      } catch(e) { message(e.message,true); }
      finally { s.pending.delete('search'); draw(); }
    }, 'subtle'));
  if (s.search) {
    const r = s.search;
    if (r.partial || r.freshness) page.append(el('p', [r.partial && 'Partial results.',r.freshness].filter(Boolean).join(' '), 'notice'));
    if (!r.hits.length) page.append(el('p','No browseable matches for ' + r.query + '.', 'blank compact'));
    else {
      const result = card(r.hits.length + ' matches on this page');
      for (const hit of r.hits) {
        const go = btn(hit.name || labelName(hit.path),() => openFile(hit.path,hit.line),'hit-name');
        const row = append(el('div', null, 'result-row'),append(el('div'),go,el('div',hit.path + ':' + hit.line,'muted mono'),
          hit.detail && el('code',hit.detail)), hit.name && !['Text match','AST match'].includes(hit.name) &&
          btn('Graph',() => openGraph(hit.name,hit.path),'subtle'));
        result.append(row);
      }
      page.append(result);
    }
    if (r.filtered) page.append(el('p',r.filtered + ' matches were excluded by desktop path rules.','muted'));
    page.append(append(el('div',null,'button-row'), r.offset > 0 && btn('Start of results',() => search()),
      r.more && btn('Next page',() => search(r.next), '', s.pending.has('search'))));
  }
  return page;
}

function renderGraph(data) {
  const ns = 'http://www.w3.org/2000/svg';
  const svg = document.createElementNS(ns, 'svg');
  svg.setAttribute('role', 'group');
  svg.setAttribute('aria-label','Caller and callee graph');
  const make = (tag, attrs, txt) => {
    const node = document.createElementNS(ns,tag);
    for (const [k,v] of Object.entries(attrs)) node.setAttribute(k,v);
    if (txt) node.textContent = txt;
    return node;
  };
  const rows = Math.max(1,Math.min(6, data.callers.length),Math.min(6,data.callees.length));
  const height = 80 + rows * 61, center = height / 2;
  svg.setAttribute('viewBox','0 0 900 ' + height); svg.classList.add('relation-graph');
  const defs = make('defs',{}), arrow = make('marker',{id:'arrow',markerWidth:8,markerHeight:8,refX:7,refY:4,orient:'auto'});
  arrow.append(make('path',{d:'M0 0 L8 4 L0 8 Z',class:'arrow'})); defs.append(arrow); svg.append(defs);
  const label = (x,name) => svg.append(make('text',{x,y:26,class:'graph-label'},name));
  label(24,'CALLERS'); label(346,'DEFINITION'); label(674,'CALLEES');
  const drawNode = (node,x,y,isCenter = false) => {
    const group = make('g',{class:isCenter ? 'graph-node is-center' : 'graph-node',role:'button',tabindex:0,
      'aria-label': (isCenter ? 'Open ' : 'Trace ') + (node.name || node.path)});
    group.append(make('title',{},(node.name || '') + ' · ' + node.path),
      make('rect',{x,y:y-22,width:202,height:46,rx:5}),
      make('text',{x:x+12,y:y-2,class:'graph-name'},(node.name || labelName(node.path)).slice(0,25)),
      make('text',{x:x+12,y:y+14,class:'graph-path'},labelName(node.path).slice(0,28)));
    const action = () => isCenter ? openFile(node.path,node.line) : openGraph(node.name,node.path);
    group.addEventListener('click',action); group.addEventListener('keydown',e => {
      if(e.key==='Enter'||e.key===' ') { e.preventDefault(); action(); }
    });
    svg.append(group);
  };
  const column = (items,left) => {
    if (!items.length) svg.append(make('text',{x:left?25:674,y:center,class:'graph-path'},left?'No callers reported':'No callees reported'));
    for (const [i,item] of items.slice(0,6).entries()) {
      const y = 63 + i * 61;
      const curve = left ? 'M226 '+y+' C280 '+y+' 274 '+center+' 343 '+center :
        'M548 '+center+' C612 '+center+' 610 '+y+' 671 '+y;
      svg.append(make('path',{d:curve,class:'edge','marker-end':'url(#arrow)'}));
      drawNode(item,left?24:674,y);
    }
  };
  column(data.callers,true); column(data.callees,false); drawNode(data.definition,346,center,true);
  return svg;
}
function relationGroup(title, group) {
  return card(title, ...group.slice(0,60).map(r => btn((r.name || labelName(r.path)) + '  ·  ' + r.path,
    () => openFile(r.path,r.line),'symbol-row')),
    !group.length && el('p','None reported by LeIndex.','muted'));
}
async function symbolDetail(expand) {
  const selected=s.graph?.definition;
  if(!selected) return;
  await run('symbolDetail',()=>request(expand?'nodeContext':'readSymbol',{path:selected.path,symbol:selected.name}),
    data=>{if(s.graph?.definition===selected)s.symbolDetail={...data,expanded:expand};});
}
function detailView(data) {
  const source=el('pre',data.code||'No declaration source returned.','config-code');
  const lists=(label,rows)=>rows?.length?append(el('section',null,'detail-links'),el('h3',label),
    ...rows.map(hit=>btn((hit.name||labelName(hit.path))+' · '+hit.path,()=>openFile(hit.path,hit.line),'symbol-row'))):null;
  return card(data.expanded?'Expanded symbol context':'Symbol declaration',
    el('p',data.path+':'+data.first+'–'+data.last+' · '+(data.language||data.type),'muted mono'),
    data.freshness&&el('p',data.freshness,'notice'),
    (data.sourceTruncated||data.partial)&&el('p','The engine returned bounded or partial evidence.','notice'),
    source,btn('Open full file',()=>openFile(data.path,data.first),'subtle'),
    lists('Callers',data.callers),lists('Callees',data.callees),lists('Data dependencies',data.dependencies),
    lists('Context-ranked locations',data.related));
}
async function renamePreview() {
  const selected=s.graph?.definition, name=s.renameName.trim(), version=s.renameChanges;
  if(!selected||!name) return message('Enter a new name for the selected symbol.',true);
  s.renameReview=null;
  await run('renamePreview',()=>request('renamePreview',{path:selected.path,symbol:selected.name,newName:name}),data=>{
    if(s.graph?.definition===selected&&s.renameChanges===version&&s.renameName.trim()===name)
      s.renameReview={...data,selected,version};
  });
}
async function applyRename(undo=false) {
  const review=s.renameReview;
  if(!undo&&(!review?.accepted||review.version!==s.renameChanges||review.selected!==s.graph?.definition))
    return message('Preview the current rename before applying it.',true);
  if(isSourceLocked(s)||!okToLeave()) return;
  const draftVersion=s.draftVersion;
  await run('renameApply',async()=>{
    try{return await request(undo?'renameUndo':'renameApply',undo?{}:{token:review.token});}
    catch(e){
      const current=await api.info().catch(()=>null);
      if(current?.project?.id===s.info?.project?.id) {
        s.info=current;s.renameReview=null;
        if(current.dirty){s.graph=null;s.impact=null;s.search=null;s.symbolDetail=null;}
      }
      throw e;
    }
  },out=>{
    if(out.canceled)return;
    s.info.dirty=true;s.info.renameReady=false;s.info.canUndoRename=out.canUndo;
    const clear=canClearBatchDraft(s,draftVersion);
    if(clear)Object.assign(s,{file:null,draft:null,review:null,summary:null});
    Object.assign(s,{graph:null,impact:null,search:null,
      symbolDetail:null,deepResult:null,phaseResult:null,renameReview:null,renameName:''});
    message((undo?'Restored ':'Saved the rename in ')+out.paths.length+' files. Refresh the index to see the result.'+
      (clear?'':' The newer editor draft was kept.'));
  });
}
function renameCard(definition) {
  const blocked=s.info.dirty||!s.info.renameReady||s.pending.has('renamePreview')||s.pending.has('renameApply')||s.pending.has('index');
  const controls=form([field('New identifier',input(s.renameName,'e.g. calculate_inventory',v=>{
    s.renameName=v; s.renameChanges++;
    if(s.renameReview){s.renameReview=null;$('rename-result')?.remove();}
  }))],renamePreview,s.pending.has('renamePreview')?'Validating…':'Preview rename',blocked);
  controls.querySelector('input').maxLength=80;
  controls.querySelector('input').readOnly=s.pending.has('renameApply');
  const review=s.renameReview;
  const panel=card('Rename references',el('p',
    'LeIndex proposes whole-word replacements in files selected by its dependency graph. Review all diffs; this is not an AST-aware rename.',
    'muted'),el('p','Selected: '+definition.name+' · '+definition.path,'muted mono'),
    s.info.dirty&&el('p','Refresh the index before proposing another rename.','notice'),
    !s.info.dirty&&!s.info.renameReady&&el('p','A checked Desktop index is required for rename. Use Force full reindex in Settings. Large or unsupported source trees may need the CLI.','notice'),controls);
  if(review){
    const results=append(el('div',null,'rename-result'),el('h3',review.oldName+' → '+review.newName),
      el('p',review.files.length+' files · reported risk: '+(review.risk||'not reported'),'muted'),
      !review.accepted&&el('p','LeIndex did not approve this rename. These diffs are preview only; no files can be changed.','notice'));
    results.id='rename-result';
    for(const note of review.diagnostics)results.append(el('p',
      note.kind+': '+note.message+(note.path?' · '+note.path+(note.location?':'+note.location:''):''),'muted'));
    for(const change of review.files) {
      const details=append(el('details'),el('summary',change.path),el('pre',change.diff,'diff'));
      details.open=true;results.append(details);
    }
    if(review.accepted)results.append(btn('Apply reviewed rename',()=>applyRename(),'primary',blocked));
    panel.append(results);
  }
  return panel;
}
function graphView() {
  const page = append(el('div',null,'content-stack'), heading('03  /  DEPENDENCIES','Trace a symbol',
    'Inspect callers and callees, open supporting source, and check the likely reach of a change.'), engineTip(),
    form([field('Symbol', input(s.symbol,'e.g. inventory_total',v => { s.symbol = v; })),
      field('Definition scope (optional)', input(s.symbolScope,'e.g. src/inventory.py',v => { s.symbolScope = v; }))],
      graph, s.pending.has('graph') ? 'Tracing…' : 'Trace', !s.info.engine || s.pending.has('graph') || s.pending.has('index')));
  if (s.graph) {
    const g = s.graph;
    page.append(card(g.definition.name, g.freshness && el('p',g.freshness,'notice'),
      renderGraph(g), (g.truncated || g.callers.length > 6 || g.callees.length > 6) &&
      el('p','The diagram is capped at six relationships per side. More verified rows are listed below.','muted')));
    page.append(append(el('div',null,'split'),relationGroup('Callers',g.callers),relationGroup('Callees',g.callees)));
    page.append(append(el('div',null,'button-row'),
      btn('Read declaration',()=>symbolDetail(false),'',s.pending.has('symbolDetail')),
      btn('Expand context',()=>symbolDetail(true),'primary',s.pending.has('symbolDetail'))));
    if(s.symbolDetail)page.append(detailView(s.symbolDetail));
    page.append(renameCard(g.definition));
    page.append(card('Change impact',
      form([field('Change', select([['modify','Modify'],['rename','Rename'],['delete','Delete']],s.impactChange,v => { s.impactChange = v; })),
        field('Traversal depth', select([1,2,3,4,5].map(v => [String(v),String(v)]),s.depth,v => { s.depth = v; }))],
        impact,s.pending.has('impact')?'Analyzing…':'Analyze impact',s.pending.has('impact')),
      s.impact && append(el('div'), s.impact.freshness && el('p',s.impact.freshness,'notice'),
        el('p',s.impact.summary), el('p',s.impact.files + ' affected files · ' + s.impact.risk + ' risk', 'muted'),
        el('ul',null,'impact-list')),
      ));
    const list = page.querySelector('.impact-list');
    if (list) for (const sym of s.impact.affected) list.append(append(el('li'),btn(sym,() => openGraph(sym),'subtle')));
  }
  if(s.info.canUndoRename)page.append(card('Last rename',
    el('p','Undo restores every affected file only if none changed after the rename.','muted'),
    btn('Undo last rename',()=>applyRename(true),'',s.pending.has('renameApply')||s.pending.has('index'))));
  const map = card('Indexed project map',
    el('p','Browse LeIndex’s file inventory and incoming/outgoing dependency counts.','muted'),
    btn(s.pending.has('map') ? 'Loading…' : 'Load project map',() => projectMap(),'',!s.info.engine || s.pending.has('map') || s.pending.has('index')));
  if (s.map) {
    map.append(el('p',(s.map.count ?? s.map.files.length) + ' indexed files in scope.','muted'));
    if (s.map.freshness) map.append(el('p',s.map.freshness,'notice'));
    for (const f of s.map.files) map.append(append(el('div',null,'result-row'),
      append(el('div'),btn(f.path,() => openFile(f.path),'hit-name'),
        el('p',f.symbols.join(' · '),'muted')),
      el('span',String(f.in ?? 0) + ' in / ' + String(f.out ?? 0) + ' out','badge')));
    map.append(append(el('div',null,'button-row'),s.map.offset > 0 && btn('First page',() => projectMap()),
      s.map.more && btn('Next page',() => projectMap(s.map.next))));
  }
  page.append(map); return page;
}
async function runDeep() {
  const question=s.question.trim();
  if(!question) return message('Enter a question about the codebase.',true);
  s.deepResult=null; message('');
  await run('deep',()=>request('deep',{query:question,context:s.taskContext.trim()}),data=>{s.deepResult=data;});
}
async function runPhase() {
  s.phaseResult=null;message('');
  await run('phase',()=>request('phase',{scope:s.phaseScope.trim(),phase:s.phaseSelection}),data=>{s.phaseResult=data;});
}
async function cancelAnalysis(key) {
  try {
    epoch[key]++;
    await request('cancelQuery');
    message('Analysis canceled.');
  }catch(e){message(e.message,true);}
  finally{s.pending.delete(key);draw();}
}
function analysisView() {
  const busy=s.pending.has('deep')||s.pending.has('phase')||s.pending.has('index');
  const disabled=busy||!s.info.engine;
  const deep=card('Deep analysis',
    el('p','LeIndex ranks matching code and walks its dependency graph. Results are code evidence, not a generated answer.','muted'),
    form([field('Question',input(s.question,'e.g. How is warehouse inventory computed?',v=>{s.question=v;})),
      field('Task background (optional)',input(s.taskContext,'Additional context for retrieval',v=>{s.taskContext=v;}))],
      runDeep,s.pending.has('deep')?'Retrieving…':'Find evidence',disabled),
    s.pending.has('deep')&&btn('Cancel deep analysis',()=>cancelAnalysis('deep'),'subtle'));
  for(const item of s.deepResult?.items||[]){
    deep.append(append(el('div',null,'evidence-row'),
      btn(item.name||labelName(item.path),()=>openFile(item.path,item.line),'hit-name'),
      el('p',item.path+':'+item.line,'muted mono'),item.code&&el('pre',item.code,'config-code'),
      item.name&&btn('Trace dependency graph',()=>openGraph(item.name,item.path),'subtle')));
  }
  if(s.deepResult){
    if(!s.deepResult.items.length)deep.append(el('p','The engine returned no browseable evidence.','muted'));
    if(s.deepResult.partial)deep.append(el('p','The engine returned partial context.','notice'));
    if(s.deepResult.freshness)deep.append(el('p',s.deepResult.freshness,'notice'));
  }
  const phases=card('Five-phase report',
    el('p','Analyze a bounded temporary snapshot of current source. The original checkout and index are not changed. Results can differ from a full CLI analysis.','muted'),
    form([field('Scope (optional)',input(s.phaseScope,'e.g. src or src/report.py',v=>{s.phaseScope=v;})),
      field('Phase',select([['all','All five phases'],['1','1 · Parsing'],['2','2 · Imports'],['3','3 · Impact'],
        ['4','4 · Hotspots'],['5','5 · Recommendations']],s.phaseSelection,v=>{s.phaseSelection=v;}))],
      runPhase,s.pending.has('phase')?'Analyzing snapshot…':'Analyze snapshot',disabled),
    s.pending.has('phase')&&btn('Cancel phase analysis',()=>cancelAnalysis('phase'),'subtle'));
  const report=s.phaseResult;
  if(report){
    phases.append(el('p','Snapshot: '+report.copied+' files copied · '+report.skipped+' skipped · phases '+report.steps.join(', '),'muted'));
    if(report.limited||!report.complete)phases.append(el('p','The snapshot or engine analysis reached a configured bound.','notice'));
    if(report.parse)phases.append(el('p','Parsed inventory: '+report.parse.files+' files · '+report.parse.signatures+' signatures · '+report.parse.failures+' failures'));
    if(report.imports)phases.append(el('p','Imports: '+report.imports.internal+' internal · '+report.imports.external+' external · '+report.imports.unresolved+' unresolved'));
    if(report.entries.length)phases.append(append(el('div',null,'detail-links'),el('h3','Entry points'),
      ...report.entries.map(item=>btn(item.name+' · '+item.path,()=>openFile(item.path),'symbol-row'))));
    if(report.hotspots.length)phases.append(append(el('div',null,'detail-links'),el('h3','Complexity hotspots'),
      ...report.hotspots.map(item=>btn(item.name+' · '+item.path+' · complexity '+item.complexity,()=>openFile(item.path),'symbol-row'))));
    if(report.recommendations.length)phases.append(append(el('div',null,'detail-links'),el('h3','Recommended checks'),
      ...report.recommendations.map(r=>append(el('div',null,'evidence-row'),el('p',r.message),el('p',r.rationale,'muted')))));
  }
  return append(el('div',null,'content-stack'),heading('04  /  ANALYSIS','Understand a codebase',
    'Follow source evidence for a question, or inspect how a snapshot is structured.'),engineTip(),deep,phases);
}
function agentView() {
  const enabled = Boolean(s.info.project && s.info.engine);
  const page = append(el('div',null,'content-stack'),heading('04  /  INTEGRATIONS','Connect a coding agent',
    'Use the same project index from an MCP client. The client starts its own LeIndex subprocess over stdio; Desktop does not host an agent or open a server port.'));
  page.append(card('Local MCP configuration',
    el('p',enabled ? 'Copy the JSON for a compatible MCP client. Keep the absolute executable and project paths, then restart that client.' :
      'Select a project and connect a LeIndex executable first.','muted'),
    btn('Show configuration',() => run('agent',() => request('agentConfig'), cfg => { s.agentConfig=cfg; }),'',!enabled || s.pending.has('agent')),
    enabled && s.agentConfig?.mcpServers.leindex.args[2] === s.info.project.root && el('pre',JSON.stringify(s.agentConfig,null,2),'config-code'),
    btn('Copy MCP configuration',() => run('copy',() => request('copyAgentConfig'),() => message('Copied MCP configuration.')), 'primary',!enabled),
    el('p','Desktop never updates agent configuration on disk. A separate client can call more tools than Desktop exposes, including edits and Git actions. Keep read-only tool permissions unless you explicitly need writes.','muted')));
  return page;
}
function settingsView() {
  const engine = s.info.engine;
  const page = append(el('div',null,'content-stack'),heading('05  /  SYSTEM','Settings and diagnostics',
    'Desktop uses an existing LeIndex installation. Your CLI and existing agent setup stay where they are.'));
  page.append(card('LeIndex engine', el('p',engine ? 'LeIndex ' + engine.version : s.info.engineError || 'No executable is configured.','muted'),
    engine && el('pre',engine.path,'config-code'),btn(engine?'Change executable':'Choose executable',chooseEngine,'primary',s.pending.has('engine') || s.pending.has('index')),
    el('p','Choose a trusted LeIndex 2.2+ executable you installed. Desktop sets a separate local profile; it does not use cloud credentials or download models.','muted')));
  const diag = s.diag;
  page.append(card('Project health',
    append(el('div',null,'button-row'),btn('Read diagnostics',diagnostics,'',!engine || !s.info.project || s.pending.has('diag') || s.pending.has('index')),
      btn('Force full reindex',() => index(true),'',!engine || !s.info.project || s.pending.has('index'))),
    diag && append(el('dl',null,'diagnostics'),
      ...[['Index health',diag.status],['Search backend',diag.backend],['Indexed files',diag.files],['PDG nodes',diag.nodes],['PDG edges',diag.edges],['Catalog bytes',diag.size]]
        .flatMap(([key,value]) => [el('dt',key),el('dd',value ?? 'Not reported')])),
    ...(diag?.issues || []).map(issue=>el('p',issue,'notice'))));
  return page;
}
function draw(options = {}) {
  if (!s.info) return;
  const active = document.activeElement, draftActive = active?.id === 'draft';
  const draftCaret = draftActive ? [active.selectionStart,active.selectionEnd,active.scrollTop] : null;
  drawBar();
  const next = s.view === 'settings' ? settingsView() : s.view === 'agent' ? agentView() :
    !s.info.project ? empty() : s.view === 'search' ? searchView() : s.view === 'graph' ? graphView() : s.view === 'analysis' ? analysisView() : sourceView();
  root.replaceChildren(next);
  if (draftCaret || options.draftFocus) {
    const draft = $('draft');
    if (draft) {
      draft.focus();
      if (draftCaret) { draft.setSelectionRange(draftCaret[0],draftCaret[1]); draft.scrollTop = draftCaret[2]; }
    }
  }
}
$('open').addEventListener('click',() => selectProject('chooseProject'));
$('start-index').addEventListener('click',() => index());
$('cancel-index').addEventListener('click',() => request('cancelIndex').catch(e => message(e.message,true)));
$('nav').addEventListener('click',e=>{
  const button = e.target.closest('button[data-view]');
  if (button) { message(''); s.view=button.dataset.view; draw(); }
});
document.addEventListener('keydown',e=>{
  if((e.ctrlKey || e.metaKey)&&e.key.toLowerCase()==='o') { e.preventDefault(); void selectProject('chooseProject'); }
  if((e.ctrlKey || e.metaKey)&&e.key.toLowerCase()==='k'&&s.info?.project) {
    e.preventDefault(); s.view='search'; draw(); root.querySelector('input')?.focus();
  }
  if((e.ctrlKey || e.metaKey)&&e.key.toLowerCase()==='s'&&s.draft!==null) {
    e.preventDefault(); if(isDirty()&&!isSourceLocked(s)&&!s.pending.has('preview')&&!s.pending.has('save')) void preview();
  }
});
window.addEventListener('beforeunload',e => { if (isDirty()) { e.returnValue=false; e.preventDefault(); } });
api.onProgress(progress => {
  if (s.info?.project?.id !== progress.id) return;
  s.progress = progress.message ? progress : null;
  // Update just the status bar during a running job, never reset a draft or query field.
  drawBar();
});
try { s.info = await api.info(); draw(); }
catch (error) { message(error.message,true); }
