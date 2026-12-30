// SPDX-License-Identifier: LicenseRef-MITNC-1.0
const { spawn } = require('node:child_process');
const fs = require('node:fs/promises');
const path = require('node:path');
const os = require('node:os');

const MAX_REPLY = 16 * 1024 * 1024;
const ENGINE_CONFIG = '[neural]\nenabled = false\n[search]\nsearch_mode = "text"\nrerank_backend = "off"\n[indexing.embeddings]\nenable_hybrid = false\n[mcp]\nauto_index = false\nidle_timeout_secs = 600\n';

function engineEnv(home) {
  // Carry only platform/runtime essentials. Don't give the subprocess provider
  // tokens, a user's existing LeIndex settings, loaders, or git hook settings.
  const allowed = /^(path|pathext|home|userprofile|systemroot|windir|comspec|temp|tmp|tmpdir|lang|lc_.+)$/i;
  const base = Object.fromEntries(Object.entries(process.env).filter(([k]) => allowed.test(k)));
  return { ...base, LEINDEX_HOME: home, NO_COLOR: '1', RUST_LOG: 'warn',
    LEINDEX_AUTO_INDEX: '0', LEINDEX_FEATURE_NEURAL_SEARCH: '0',
    LEINDEX_FEATURE_REMOTE_EMBEDDINGS: '0', LEINDEX_FEATURE_SYSTEM_ONE: '0',
    LEINDEX_FEATURE_PRECISION_INGEST: '0', LEINDEX_FEATURE_GLOBAL_AUTO_SYNC: '0',
    LEINDEX_FEATURE_DAEMON_CLIENT: '0', LEINDEX_FEATURE_STRUCTURAL_SEARCH: '1',
    LEINDEX_WATCHER: '0', OTEL_SDK_DISABLED: 'true', GIT_TERMINAL_PROMPT: '0',
    GIT_CONFIG_NOSYSTEM: '1', GIT_CONFIG_GLOBAL: os.devNull,
    GIT_CONFIG_COUNT: '3', GIT_CONFIG_KEY_0: 'core.fsmonitor', GIT_CONFIG_VALUE_0: 'false',
    GIT_CONFIG_KEY_1: 'core.hooksPath', GIT_CONFIG_VALUE_1: os.devNull,
    GIT_CONFIG_KEY_2: 'core.sshCommand', GIT_CONFIG_VALUE_2: 'false' };
}

async function prepareProfile(home) {
  const dir = path.join(home, 'config');
  await fs.mkdir(dir, { recursive: true, mode: 0o700 });
  const file = path.join(dir, 'leindex.toml');
  const temp = file + '.tmp-' + require('node:crypto').randomUUID();
  await fs.writeFile(temp, ENGINE_CONFIG, { mode: 0o600, flag: 'wx' });
  try { await fs.rename(temp, file); }
  finally { await fs.rm(temp, { force: true }); }
}

function processCall(binary, args, { cwd, home, timeout = 10000, signal, onProgress } = {}) {
  return new Promise((resolve, reject) => {
    if (signal?.aborted) return reject(Error('Operation canceled.'));
    const child = spawn(binary, args, { cwd, env: engineEnv(home), shell: false,
      windowsHide: true, stdio: ['ignore', 'pipe', 'pipe'] });
    let stdout = '', stderr = '', reason = '', force;
    const stop = cause => {
      if (reason) return;
      reason = cause;
      child.kill();
      force = setTimeout(() => child.kill('SIGKILL'), 2000).unref();
    };
    const timer = setTimeout(() => stop('LeIndex operation timed out.'), timeout).unref();
    const abort = () => stop('Operation canceled.');
    signal?.addEventListener('abort', abort, { once: true });
    const read = (chunk, out) => {
      if (stdout.length + stderr.length + chunk.length > MAX_REPLY)
        return stop('LeIndex output exceeded the safety limit.');
      if (out) stdout += chunk; else stderr += chunk;
      if (onProgress) onProgress(chunk);
    };
    child.stdout.setEncoding('utf8').on('data', s => read(s, true));
    child.stderr.setEncoding('utf8').on('data', s => read(s, false));
    child.once('error', reject);
    child.once('close', code => {
      clearTimeout(timer); clearTimeout(force);
      signal?.removeEventListener('abort', abort);
      if (reason) reject(Error(reason));
      else if (code !== 0) reject(Error((stderr.trim() || stdout.trim()).slice(-2000) ||
        'LeIndex exited early (' + code + ').'));
      else resolve({ stdout, stderr });
    });
  });
}

async function verifyBinary(candidate, home) {
  const name = process.platform === 'win32' ? 'leindex.exe' : 'leindex';
  if (typeof candidate !== 'string' || !path.isAbsolute(candidate) ||
      path.basename(candidate).toLowerCase() !== name) throw Error('Select the installed ' + name + ' executable.');
  const binary = await fs.realpath(candidate);
  const stat = await fs.stat(binary);
  if (!stat.isFile()) throw Error('The selected engine is not a file.');
  if (process.platform !== 'win32') await fs.access(binary, require('node:fs').constants.X_OK);
  const { stdout } = await processCall(binary, ['--version'], { cwd: home, home });
  const version = stdout.trim().match(/^leindex (2\.(?:2|[3-9]|\d{2,})\.\d+(?:[-+][\w.-]+)?)$/)?.[1];
  if (!version) throw Error('Expected LeIndex 2.2 or newer in the 2.x series; received ' + (stdout.trim().slice(0, 80) || 'no version') + '.');
  return { binary, version, dev: stat.dev, ino: stat.ino, size: stat.size, mtime: stat.mtimeMs };
}

async function assertEngine(engine) {
  if (!engine) throw Error('Choose your installed LeIndex executable under Settings first.');
  const stat = await fs.lstat(engine.binary);
  if (!stat.isFile() || stat.dev !== engine.dev || stat.ino !== engine.ino ||
      stat.size !== engine.size || stat.mtimeMs !== engine.mtime)
    throw Error('The LeIndex executable changed. Re-select it in Settings before using it.');
}

class Mcp {
  constructor(engine, project, home) {
    this.pending = new Map();
    this.counter = 0;
    this.status = 'starting';
    this.buffer = '';
    this.child = spawn(engine.binary, ['mcp', '--project', project], {
      cwd: project, env: engineEnv(home), shell: false, windowsHide: true,
      stdio: ['pipe','pipe','pipe'],
    });
    this.child.stdin.on('error', e => this.fail(e));
    this.child.stderr.resume(); // no source or environment data enters the UI/log from stderr
    this.child.stdout.setEncoding('utf8').on('data', data => this.receive(data));
    this.child.once('error', e => this.fail(e));
    this.child.once('close', code => this.fail(Error('LeIndex MCP disconnected (exit ' + code + '). Please retry.')));
    this.ready = this.call('initialize', {
      protocolVersion: '2024-11-05', capabilities: {},
      clientInfo: { name: 'leindex-desktop', version: '0.1.0' }
    }, 12000).then(result => {
      if (result?.serverInfo?.name !== 'leindex' || result.protocolVersion !== '2024-11-05')
        throw Error('The configured program did not identify as a compatible LeIndex MCP server.');
      this.send({ method: 'notifications/initialized' });
      this.status = 'ready';
      return result;
    });
    this.ready.catch(e => this.fail(e));
  }
  send(message) {
    this.child.stdin.write(JSON.stringify({ jsonrpc: '2.0', ...message }) + '\n');
  }
  call(method, params, timeout = 40000) {
    if (this.status === 'closed') return Promise.reject(Error('LeIndex MCP is not connected. Please retry.'));
    if (this.pending.size >= 4) return Promise.reject(Error('LeIndex is busy. Try again after the current request.'));
    return new Promise((resolve, reject) => {
      const id = ++this.counter;
      const timer = setTimeout(() => this.fail(Error('LeIndex did not respond before the operation timed out. Please retry.')), timeout);
      this.pending.set(id, { resolve, reject, timer });
      try { this.send({ id, method, params }); }
      catch (e) { this.fail(e); }
    });
  }
  receive(data) {
    this.buffer += data;
    if (this.buffer.length > MAX_REPLY) return this.fail(Error('LeIndex MCP response exceeded the safety limit.'));
    for (let idx; (idx = this.buffer.indexOf('\n')) >= 0;) {
      let reply;
      const line = this.buffer.slice(0, idx);
      this.buffer = this.buffer.slice(idx + 1);
      try { reply = JSON.parse(line); }
      catch { return this.fail(Error('LeIndex produced an invalid MCP response.')); }
      if (reply?.jsonrpc !== '2.0') return this.fail(Error('LeIndex produced an invalid MCP envelope.'));
      const pending = this.pending.get(reply.id);
      if (!pending) continue;
      this.pending.delete(reply.id); clearTimeout(pending.timer);
      if (reply.error) pending.reject(Error(String(reply.error.message || 'LeIndex tool failed.').slice(0, 1300)));
      else pending.resolve(reply.result);
    }
  }
  async tool(name, arguments_) {
    await this.ready;
    const result = await this.call('tools/call', { name, arguments: arguments_ });
    const value = result?.content?.find(part => part.type === 'text')?.text;
    if (result?.isError) throw Error(String(value || 'LeIndex tool failed.').slice(0, 1300));
    try {
      const data = result?.structuredContent ?? JSON.parse(value);
      if (!data || typeof data !== 'object')
        throw Error('Invalid LeIndex result shape.');
      return data;
    } catch { throw Error('LeIndex did not return the expected full-detail tool data. Check engine compatibility.'); }
  }
  fail(error) {
    if (this.status === 'closed') return;
    this.status = 'closed';
    for (const { reject, timer } of this.pending.values()) {
      clearTimeout(timer); reject(error);
    }
    this.pending.clear();
    if (this.child.exitCode === null && this.child.signalCode === null) {
      this.child.stdin.destroy();
      this.child.kill();
      const force = setTimeout(() => {
        if (this.child.exitCode === null && this.child.signalCode === null) this.child.kill('SIGKILL');
      }, 1500);
      force.unref();
      this.child.once('close', () => clearTimeout(force));
    }
  }
  close() { this.fail(Error('LeIndex session closed.')); }
}

module.exports = { engineEnv, prepareProfile, processCall, verifyBinary, assertEngine, Mcp };
