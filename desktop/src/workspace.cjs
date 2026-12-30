// SPDX-License-Identifier: LicenseRef-MITNC-1.0
const fs = require('node:fs/promises');
const { constants } = require('node:fs');
const path = require('node:path');
const os = require('node:os');
const { randomUUID, createHash } = require('node:crypto');
const { createTwoFilesPatch } = require('diff');

const MAX_FILE = 512 * 1024;
const LIST_LIMIT = 1500;
const HIDDEN = new Set(['node_modules', 'target', '__pycache__', 'vendor', 'dist', 'coverage']);
const RESERVED = /^(con|prn|aux|nul|com[0-9¹²³]|lpt[0-9¹²³])(?:\.|$)/i;
const SECRETS = /(^|[-_.])(secrets?|credentials?|private[-_]?key|id_rsa|id_ed25519)([-_.]|$)|\.(pem|pfx|p12|key|keystore|jks|kdbx)$/i;
const BASE_OPEN = constants.O_RDONLY | (constants.O_NOFOLLOW || 0) | (constants.O_NONBLOCK || 0);
const decoder = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true });
const identity = (a, b) => a.dev === b.dev && a.ino === b.ino;
const digest = data => createHash('sha256').update(data).digest('hex');

function relative(value, { rootAllowed = false } = {}) {
  if (value === '' && rootAllowed) return [];
  if (typeof value !== 'string' || !value || value.length > 4096 ||
      /[\\:\u0000-\u001f\u007f]/.test(value) || value.startsWith('/'))
    throw Error('Use a path inside this project.');
  const parts = value.split('/');
  if (parts.some(p => !p || p.startsWith('.') || HIDDEN.has(p.toLowerCase()) ||
      /[ .]$/.test(p) || RESERVED.test(p) || SECRETS.test(p)))
    throw Error('This path is excluded from desktop browsing and editing.');
  return parts;
}

function enginePath(workspace, value) {
  if (typeof value !== 'string') return null;
  let rel = path.isAbsolute(value) ? path.relative(workspace.root, value) : value;
  if (path.sep !== '/') rel = rel.replaceAll(path.sep, '/');
  try { relative(rel); return rel; } catch { return null; }
}

async function selectWorkspace(candidate) {
  const root = await fs.realpath(candidate);
  if (root === path.dirname(root) || root === os.homedir()) throw Error('Choose a project folder, not a drive or home folder.');
  const stat = await fs.lstat(root);
  if (!stat.isDirectory()) throw Error('Choose an existing project directory.');
  return { root, name: path.basename(root), id: randomUUID(), stat };
}

async function assertWorkspace(workspace) {
  if (!workspace) throw Error('Open a project folder first.');
  const current = await fs.lstat(workspace.root);
  if (!current.isDirectory() || !identity(current, workspace.stat) ||
      await fs.realpath(workspace.root) !== workspace.root)
    throw Error('The project directory changed. Reopen it before continuing.');
}

async function verifyDirectory(workspace, parts) {
  await assertWorkspace(workspace);
  let full = workspace.root, info = workspace.stat;
  for (const part of parts) {
    full = path.join(full, part);
    info = await fs.lstat(full);
    if (!info.isDirectory() || info.isSymbolicLink())
      throw Error('Directory symlinks and non-directory entries are not opened.');
  }
  if (await fs.realpath(full) !== full) throw Error('The directory resolved outside its selected location.');
  return { full, info };
}

// Linux operations are anchored to an open parent descriptor and don't follow
// the last component; other platforms revalidate their directory and file identity
// before use. Short writes are atomically staged beside the original.
async function useDirectory(workspace, parts, action) {
  const { full, info } = await verifyDirectory(workspace, parts);
  let handle;
  try {
    if (process.platform === 'linux') {
      handle = await fs.open(full, BASE_OPEN | constants.O_DIRECTORY);
      if (!identity(info, await handle.stat())) throw Error('Directory moved while opening it.');
    }
    const anchored = handle ? '/proc/self/fd/' + handle.fd : full;
    const recheck = async () => {
      if (!identity(info, (await verifyDirectory(workspace, parts)).info))
        throw Error('The directory changed during the operation.');
    };
    await recheck();
    return await action(anchored, recheck);
  } finally { await handle?.close(); }
}

async function scanDirectory(workspace, value = '', {inventory = false} = {}) {
  const parts = relative(value, { rootAllowed: true });
  return useDirectory(workspace, parts, async (dir, recheck) => {
    const files = [], excluded = [];
    let scanned = 0, blocked = 0;
    const iter = await fs.opendir(dir);
    for await (const entry of iter) {
      if (++scanned > LIST_LIMIT) break;
      const rel = [...parts, entry.name].join('/');
      try { relative(rel); } catch {
        // Dot names and the browser's generated-directory set are also pruned
        // by the pinned engine scanner. Other ineligible names may contain
        // real indexed code; rename cannot inspect them, so fail closed.
        if(inventory && !entry.name.startsWith('.') && !HIDDEN.has(entry.name.toLowerCase()))
          excluded.push({path:rel,directory:entry.isDirectory()});
        continue;
      }
      if (!entry.isDirectory() && !entry.isFile()) { blocked++; continue; }
      files.push({ path: rel, name: entry.name, type: entry.isDirectory() ? 'directory' : 'file' });
    }
    await recheck();
    files.sort((a,b) => (a.type === b.type ? a.name.localeCompare(b.name) : a.type === 'directory' ? -1 : 1));
    return { files, truncated: scanned > LIST_LIMIT, limit: LIST_LIMIT, ...(inventory?{scanned,blocked,excluded}:{}) };
  });
}

async function openedFile(directory, file, recheck) {
  const filePath = path.join(directory, file);
  const before = await fs.lstat(filePath);
  if (!before.isFile() || before.nlink !== 1)
    throw Error('Linked files and special devices are not opened.');
  if (before.size > MAX_FILE) throw Error('Desktop source is limited to 512 KiB per file.');
  const handle = await fs.open(filePath, BASE_OPEN);
  try {
    const now = await handle.stat();
    if (!identity(before, now) || now.nlink !== 1 || !now.isFile()) throw Error('The file changed while opening it.');
    const buffer = Buffer.alloc(Math.min(now.size + 1, MAX_FILE + 1));
    const { bytesRead } = await handle.read(buffer, 0, buffer.length, 0);
    const after = await handle.stat();
    if (after.size !== bytesRead || before.mtimeMs !== after.mtimeMs ||
        after.size > MAX_FILE) throw Error('The file changed while reading it. Reopen it.');
    await recheck();
    let content;
    try { content = decoder.decode(buffer.subarray(0, bytesRead)); }
    catch { throw Error('This file is not valid UTF-8 text.'); }
    if (content.includes('\0')) throw Error('Binary files cannot be opened in the source editor.');
    return { filePath, info: after, content, revision: digest(buffer.subarray(0, bytesRead)) };
  } finally { await handle.close(); }
}

async function readFile(workspace, value) {
  const parts = relative(value);
  const file = parts.pop();
  return useDirectory(workspace, parts, async (dir, recheck) => {
    const { content, revision } = await openedFile(dir, file, recheck);
    const crlf = content.includes('\r\n');
    const mixed = content.includes('\r') && (!crlf || /(^|[^\r])\n|\r(?!\n)/.test(content));
    return { path: value, content, revision, lineEnding: mixed ? 'mixed' : crlf ? 'crlf' : 'lf' };
  });
}

function editContent(current, draft) {
  if (typeof draft !== 'string' || draft.includes('\0') || Buffer.byteLength(draft) > MAX_FILE)
    throw Error('Edits must be plain UTF-8 text no larger than 512 KiB.');
  if (typeof draft.isWellFormed === 'function' && !draft.isWellFormed()) throw Error('The draft contains invalid UTF-16.');
  if (current.lineEnding === 'mixed') throw Error('Files with mixed or legacy line endings are read-only here.');
  const normalized = draft.replace(/\r\n|\r/g, '\n');
  const content = current.lineEnding === 'crlf' ? normalized.replace(/\n/g, '\r\n') : normalized;
  if (Buffer.byteLength(content) > MAX_FILE) throw Error('The draft is larger than 512 KiB after preserving line endings.');
  return content;
}

function validateRevision(current, expected) {
  if (typeof expected !== 'string' || current.revision !== expected)
    throw Error('The file changed outside this editor. Reopen it before saving to avoid overwriting changes.');
}

async function replaceFile(workspace, value, expected, content) {
  const parts = relative(value);
  const file = parts.pop();
  return useDirectory(workspace, parts, async (dir, recheck) => {
    const current = await openedFile(dir, file, recheck);
    validateRevision(current, expected);
    const temporary = path.join(dir, '.leindex-desktop-' + randomUUID() + '.tmp');
    const handle = await fs.open(temporary, 'wx', current.info.mode & 0o777);
    try {
      try {
        await handle.writeFile(content, 'utf8');
        await handle.chmod(current.info.mode & 0o777);
        await handle.sync();
      } finally { await handle.close(); }
      const now = await openedFile(dir, file, recheck);
      validateRevision(now, expected);
      if (!identity(current.info, now.info)) throw Error('The file was replaced since review. Reopen it.');
      await recheck();
      await fs.rename(temporary, current.filePath);
    } finally { await fs.rm(temporary, { force: true }).catch(() => {}); }
    return { path: value, content, revision: digest(content), before: current.content };
  });
}

class Edits {
  previews = new Map();
  undo = null;
  lock = false;

  async preview(workspace, value, revision, draft) {
    const current = await readFile(workspace, value);
    validateRevision(current, revision);
    const content = editContent(current, draft);
    if (content === current.content) throw Error('There are no changes to review.');
    const diff = createTwoFilesPatch(value, value, current.content, content, 'on disk', 'proposed', { context: 3, timeout: 850 });
    if (!diff || diff.length > MAX_FILE * 3) throw Error('The full diff could not be generated safely. Review a smaller edit.');
    const token = randomUUID();
    this.previews.clear();
    this.previews.set(token, { project: workspace.id, value, revision, content, until: Date.now() + 5 * 60 * 1000 });
    return { token, diff };
  }

  async save(workspace, token) {
    if (this.lock) throw Error('An edit is in progress.');
    const record = this.previews.get(token);
    this.previews.delete(token);
    if (!record || record.project !== workspace.id || record.until < Date.now())
      throw Error('Review the current edit again before saving.');
    this.lock = true;
    try {
      const { before, ...out } = await replaceFile(workspace, record.value, record.revision, record.content);
      this.undo = { project: workspace.id, path: record.value, revision: out.revision, before };
      return out;
    } finally { this.lock = false; }
  }

  async undoLast(workspace, value) {
    if (this.lock) throw Error('An edit is in progress.');
    const record = this.undo;
    if (!record || record.project !== workspace.id || record.path !== value)
      throw Error('No desktop save is available to undo for this file.');
    this.lock = true;
    try {
      const { before: unused, ...out } = await replaceFile(workspace, record.path, record.revision, record.before);
      this.undo = null;
      return out;
    } finally { this.lock = false; }
  }

  clear() { this.previews.clear(); this.undo = null; }
}
module.exports = { selectWorkspace, assertWorkspace, scanDirectory, readFile, replaceFile, relative, enginePath, Edits };
