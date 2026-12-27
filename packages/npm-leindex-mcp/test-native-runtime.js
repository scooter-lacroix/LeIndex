'use strict';

const assert = require('assert').strict;
const crypto = require('crypto');
const fs = require('fs');
const os = require('os');
const path = require('path');
const vm = require('vm');
const { spawnSync } = require('child_process');

const root = __dirname;
const sources = {
  resolver: fs.readFileSync(path.join(root, 'native-runtime.js'), 'utf8'),
  entrypoint: fs.readFileSync(path.join(root, 'bin/mcp-wrapper.js'), 'utf8'),
  setup: fs.readFileSync(path.join(root, 'bin/setup-wrapper.js'), 'utf8'),
  api: fs.readFileSync(path.join(root, 'index.js'), 'utf8'),
};
const wrapper = require('./package.json');
const ver = wrapper.version;
const nativeVer = '2.2.1';
const sha = (content) => crypto.createHash('sha256').update(content).digest('hex');
const plans = {
  'linux-x64': ['linux-x64-gnu', 'libonnxruntime.so', 'libonnxruntime_providers_shared.so', 'libonnxruntime_providers_migraphx.so'],
  'linux-arm64': ['linux-arm64-gnu', 'libonnxruntime.so', 'libonnxruntime_providers_shared.so'],
  'darwin-arm64': ['darwin-arm64', 'libonnxruntime.dylib'],
  'win32-x64': ['win32-x64', 'onnxruntime.dll', 'onnxruntime_providers_shared.dll'],
};
let count = 0;
function check(name, fn) {
  fn();
  count++;
  console.log('PASS ' + name);
}

function dataFor(target) {
  const [platform, arch] = target.split('-');
  const [slug, ort, ...helpers] = plans[target];
  const exec = 'bin/leindex' + (platform === 'win32' ? '.exe' : '');
  const name = '@leindex/mcp-' + slug;
  const files = [exec, 'lib/' + ort, ...helpers.map((file) => 'lib/' + file)];
  if (platform !== 'win32') files.push('bin/leindexd');
  const metadata = { name, version: ver, os: [platform], cpu: [arch] };
  if (platform === 'linux') metadata.libc = ['glibc'];
  return {
    exec, ort: 'lib/' + ort, name, files, platform, arch, metadata,
    manifest: {
      schema: 'leindex-native-npm/v2', package: name, version: ver, tag: 'v' + nativeVer, target,
      archiveSha256: '1'.repeat(64), payload: Object.fromEntries(files.map((file) => [
        file, { mode: file.startsWith('bin/') ? '0755' : '0644', size: 33, sha256: sha('r'.repeat(33)) },
      ])),
    },
  };
}

function fixtureLock() {
  return {
    schema: 'leindex-native-npm/v2', packageVersion: ver, nativeVersion: nativeVer,
    targets: Object.fromEntries(Object.keys(plans).map((target) => {
      const d = dataFor(target);
      return [target, {
        name: d.name, minimumGlibc: '2.39', archiveSha256: d.manifest.archiveSha256,
        payload: d.manifest.payload,
      }];
    })),
  };
}

function isolated() {
  const entries = new Map();
  const moduleLoads = [];
  const constant = { X_OK: 1, R_OK: 4 };
  const dirs = (loc) => entries.set(loc, { dir: true });
  const file = (loc, content, mode = 0o644) => entries.set(loc,
    { size: Buffer.byteLength(content), data: content, mode });
  const link = (loc, dest) => entries.set(loc, { link: dest });
  const stat = (loc) => {
    const val = entries.get(loc);
    if (!val) throw Object.assign(new Error('fixture path absent: ' + loc), { code: 'ENOENT' });
    return val;
  };
  function view(value) {
    return {
      isFile: () => !value.dir && !value.link,
      isDirectory: () => Boolean(value.dir),
      size: value.size,
    };
  }
  const io = {
    constants: constant,
    lstatSync: (loc) => view(stat(loc)),
    statSync(loc) { const item = stat(loc); return view(item.link ? stat(item.link) : item); },
    accessSync(loc, flags) {
      let entry = stat(loc);
      if (entry.link) entry = stat(entry.link);
      if ((flags & constant.X_OK) && !(entry.mode & 0o111)) throw new Error('execution permission denied');
    },
    readFileSync: (loc) => stat(loc).data,
    openSync: (loc) => ({ loc, position: 0 }),
    fstatSync: (fd) => view(stat(fd.loc)),
    readSync(fd, to, offset, length) {
      const bytes = Buffer.from(stat(fd.loc).data);
      const count = bytes.copy(to, offset, Math.min(bytes.length, fd.position), Math.min(bytes.length, fd.position + length));
      fd.position += count;
      return count;
    },
    closeSync() {},
    realpathSync(loc) { const item = stat(loc); return item.link || loc; },
  };
  const wrapperRoot = '/fixture/node_modules/@leindex/mcp';
  const lifetime = [];
  const proc = {
    platform: 'linux', arch: 'x64', env: {},
    report: { getReport() { lifetime.push('report'); return { header: { glibcVersionRuntime: '2.39' } }; } },
    on() {},
    stdin: { pipe() {} },
    stdout: {},
    stderr: { write(str) { lifetime.push(['stderr-write', str]); } },
    exit(n) { throw Object.assign(new Error('fixture exit ' + n), { status: n }); },
  };
  const child = {
    on() {}, stdout: { pipe() {} }, stderr: { on() {} },
  };
  const cps = {
    spawn(binary, args, options) { lifetime.push(['spawn', binary, args, options]); return child; },
    spawnSync(binary, args, options) {
      lifetime.push(['spawnSync', binary, args, options]); return { status: 0 };
    },
    execFileSync(binary, args, options) {
      lifetime.push(['execFileSync', binary, args, options]); return '  leindex ' + ver + '\n';
    },
  };
  const ctx = { process: proc, console: { error(str) { lifetime.push(['stderr', str]); } } };
  const resolve = (key, permitted) => {
    moduleLoads.push(key);
    assert(Object.prototype.hasOwnProperty.call(permitted, key), 'Unexpected module loaded: ' + key);
    return permitted[key];
  };
  function load(source, dirname, permitted) {
    const common = { exports: {} };
    const req = (key) => resolve(key, permitted);
    vm.runInNewContext(source, { ...ctx, Buffer, require: req, module: common, __dirname: dirname });
    return common.exports;
  }
  const lib = load(sources.resolver, wrapperRoot,
    { crypto, fs: io, path: path.posix, './package.json': wrapper, './native-lock.json': fixtureLock() });
  function runtime(target, where, mutate) {
    const data = dataFor(target);
    const installed = where || '/fixture/node_modules/' + data.name;
    if (mutate) mutate(data);
    dirs(installed);
    dirs(installed + '/bin');
    dirs(installed + '/lib');
    file(installed + '/package.json', JSON.stringify(data.metadata));
    file(installed + '/manifest.json', JSON.stringify(data.manifest));
    for (const rel of data.files) file(installed + '/' + rel, 'r'.repeat(33), rel.startsWith('bin/') ? 0o755 : 0o644);
    return { ...data, installed };
  }
  function get(runtimeTarget = 'linux-x64', overrides = {}) {
    const spec = dataFor(runtimeTarget);
    return lib.getNativeRuntime({ wrapperRoot, wrapper, platform: spec.platform, arch: spec.arch,
      glibc: '2.39', fileSystem: io, pathApi: path.posix, ...overrides });
  }
  function entry(kind) {
    const name = kind === 'api' ? './native-runtime.js' : '../native-runtime.js';
    return load(sources[kind], wrapperRoot, { [name]: lib, child_process: cps, path: path.posix });
  }
  return { lib, proc, runtime, get, entry, dirs, file, link, lifetime, moduleLoads };
}

function hasCode(code) {
  return (err) => err.code === code;
}
for (const target of Object.keys(plans)) {
  check('exact package identity, paths, canonical ORT and file inventory: ' + target, () => {
    const f = isolated(), d = f.runtime(target);
    const result = f.get(target);
    assert.equal(result.binary, d.installed + '/' + d.exec);
    assert.equal(result.ort, d.installed + '/' + d.ort);
  });
}
check('nested exact takes precedence over hoisted, including package-manager directory link', () => {
  const f = isolated(), d = f.runtime('linux-x64', '/store/exact-runtime');
  f.runtime('linux-x64', undefined, (item) => { item.metadata.version = '1.9.5'; });
  f.link('/fixture/node_modules/@leindex/mcp/node_modules/' + d.name, d.installed);
  assert.equal(f.get().binary, d.installed + '/bin/leindex');
});
check('global npm prefix has a local ancestor package tree, no global fallback search', () => {
  const f = isolated(), base = '/isolated-prefix/lib/node_modules';
  const d = f.runtime('linux-x64', base + '/@leindex/mcp-linux-x64-gnu');
  assert.equal(f.get('linux-x64', { wrapperRoot: base + '/@leindex/mcp' }).binary, d.installed + '/bin/leindex');
});
check('npx cache prefix uses its installed dependency, not an unrelated normal project', () => {
  const f = isolated(), base = '/cache/_npx/hash/node_modules';
  const d = f.runtime('linux-x64', base + '/@leindex/mcp-linux-x64-gnu');
  f.runtime('linux-x64', undefined, (item) => { item.metadata.version = '1.9.5'; });
  assert.equal(f.get('linux-x64', { wrapperRoot: base + '/@leindex/mcp' }).binary, d.installed + '/bin/leindex');
});
check('wrong architectures, unknown libc and musl do not select any binary', () => {
  const f = isolated();
  assert.throws(() => f.lib.selectTarget('win32', 'arm64', undefined), hasCode('UNSUPPORTED_NATIVE_TARGET'));
  assert.throws(() => f.lib.selectTarget('darwin', 'x64', undefined), hasCode('UNSUPPORTED_NATIVE_TARGET'));
  for (const libc of [undefined, 'musl', 'musl 1.2.5', 'unknown']) {
    assert.throws(() => f.get('linux-x64', { glibc: libc }), hasCode('UNSUPPORTED_NATIVE_ABI'));
  }
});
check('GNU targets require the archive-derived minimum glibc 2.39', () => {
  const f = isolated();
  const d = f.runtime('linux-x64');
  for (const have of ['2.17', '2.38.99']) {
    assert.throws(() => f.get('linux-x64', { glibc: have }), hasCode('UNSUPPORTED_NATIVE_ABI'));
  }
  for (const have of ['2.39', '2.41', '3.0']) {
    assert.equal(f.get('linux-x64', { glibc: have }).binary, d.installed + '/bin/leindex');
  }
});
check('matching package in NODE_PATH or put directly under wrapper bin is not found', () => {
  const f = isolated(), name = '@leindex/mcp-linux-x64-gnu';
  f.runtime('linux-x64', '/elsewhere/node_modules/' + name);
  f.proc.env.NODE_PATH = '/elsewhere/node_modules';
  f.file('/fixture/node_modules/@leindex/mcp/bin/leindex', 'old previously unpacked binary', 0o755);
  assert.throws(() => f.lib.resolveRuntime(), (e) =>
    e.code === 'MISSING_NATIVE_PACKAGE' && e.message.includes(name + '@' + ver) && e.message.includes('optional'));
});
check('no global or alternate-version fallback when nearest package is wrong', () => {
  const f = isolated();
  f.runtime('linux-x64');
  const nearest = '/fixture/node_modules/@leindex/mcp/node_modules/@leindex/mcp-linux-x64-gnu';
  f.runtime('linux-x64', nearest, (d) => { d.metadata.version = '1.9.5'; });
  assert.throws(() => f.get(), hasCode('INVALID_NATIVE_PACKAGE'));
});
for (const [label, mutate] of [
  ['wrong package name', (d) => { d.metadata.name = '@leindex/historical-x64'; }],
  ['wrong package version', (d) => { d.metadata.version = '1.9.5'; }],
  ['wrong ABI', (d) => { d.metadata.libc = ['musl']; }],
  ['wrong archive manifest target', (d) => { d.manifest.target = 'linux-arm64'; }],
  ['wrong source archive fingerprint', (d) => { d.manifest.archiveSha256 = '2'.repeat(64); }],
  ['missing daemon', (d) => { d.files = d.files.filter((p) => p !== 'bin/leindexd'); }],
  ['mismatched manifest payload size', (d) => { d.manifest.payload['bin/leindex'].size = 31; }],
  ['arbitrary manifest path', (d) => { d.manifest.payload['bin/unrelated'] = d.manifest.payload['bin/leindex']; }],
]) {
  check('invalid native package: ' + label, () => {
    const f = isolated();
    f.runtime('linux-x64', undefined, mutate);
    assert.throws(() => f.get(), hasCode('INVALID_NATIVE_PACKAGE'));
  });
}
check('directory/alias/no-execute files cannot count as an installed physical payload', () => {
  for (const change of [
    (f, p) => f.file(p + '/bin/leindexd', 's'.repeat(33), 0o755),
    (f, p) => f.dirs(p + '/bin/leindexd'),
    (f, p) => f.file(p + '/bin/leindexd', 'r'.repeat(33), 0o644),
    (f, p) => f.link(p + '/lib/libonnxruntime.so', '/elsewhere/foreign.so'),
    (f, p) => f.link(p + '/lib', '/elsewhere/foreign-dir'),
  ]) {
    const f = isolated(), d = f.runtime('linux-x64');
    change(f, d.installed);
    assert.throws(() => f.get(), hasCode('INVALID_NATIVE_PACKAGE'));
  }
});
check('legacy explicit exact pin can match, latest/mismatched selectors never pretend to be resolved', () => {
  const f = isolated();
  assert.doesNotThrow(() => f.lib.checkSelector({ LEINDEX_BINARY_VERSION: 'v' + nativeVer }, ver, nativeVer));
  for (const env of [{ LEINDEX_BINARY_VERSION: '1.9.5' }, { LEINDEX_BINARY_CHANNEL: 'latest' }]) {
    assert.throws(() => f.lib.checkSelector(env, ver, nativeVer), hasCode('NATIVE_VERSION_SELECTOR'));
  }
  assert.throws(() => f.get('linux-x64', { wrapper: { ...wrapper, optionalDependencies: {
    ...wrapper.optionalDependencies, '@leindex/mcp-linux-x64-gnu': '^' + ver,
  } } }), hasCode('INVALID_NATIVE_PIN'));
});
check('explicit override wins without consulting packages or attaching an unrelated ORT', () => {
  const f = isolated(), d = f.runtime('linux-x64');
  f.file('/owner/intended/leindex', 'owner binary', 0o755);
  f.link('/owner/link', '/owner/intended/leindex');
  f.proc.env.LEINDEX_BINARY_PATH = '/owner/link';
  const result = f.lib.resolveRuntime();
  assert.equal(result.binary, '/owner/link');
  assert.equal(result.ort, null);
  assert(!f.lifetime.includes('report'));
  assert.equal(f.lib.runtimeEnvironment(result).ORT_DYLIB_PATH, undefined);
  assert.equal(f.lib.runtimeEnvironment({ ort: d.installed + '/' + d.ort },
    { ORT_DYLIB_PATH: '/owner/libort.so' }).ORT_DYLIB_PATH, '/owner/libort.so');
  f.proc.env.LEINDEX_BINARY_PATH = '/owner/absent';
  assert.throws(() => f.lib.resolveRuntime(), hasCode('INVALID_NATIVE_OVERRIDE'));
});
check('MCP, setup, exec and getters resolve the same exact binary and canonical ORT', () => {
  const f = isolated(), d = f.runtime('linux-x64');
  f.proc.argv = ['node', 'bin/setup-wrapper.js', '--check', 'a space'];
  f.entry('entrypoint');
  assert.throws(() => f.entry('setup'), (e) => e.status === 0);
  const api = f.entry('api');
  assert.equal(api.getVersion(), 'leindex ' + ver);
  assert.equal(api.getBinaryPath(), d.installed + '/' + d.exec);
  assert.equal(api.getWorkerBinaryPath(), d.installed + '/' + d.exec);
  assert.equal(api.getLibPath(), d.installed + '/lib');
  api.startMcpServer();
  const calls = f.lifetime.filter(Array.isArray);
  assert.equal(calls.length, 4);
  assert.deepEqual(Array.from(calls[0][2]), ['mcp', '--stdio']);
  assert.deepEqual(Array.from(calls[1][2]), ['setup', '--check', 'a space']);
  assert.deepEqual(Array.from(calls[2][2]), ['--version']);
  assert.deepEqual(Array.from(calls[3][2]), ['mcp', '--stdio']);
  for (const [, bin, , opts] of calls) {
    assert.equal(bin, d.installed + '/' + d.exec);
    assert.equal(opts.env.ORT_DYLIB_PATH, d.installed + '/' + d.ort);
  }
  assert.equal(f.lifetime.filter((i) => i === 'report').length, 1);
});
check('MCP child inherits explicit ORT; unset or empty selects the verified bundled path', () => {
  for (const override of [undefined, '', '/owner/custom ORT.so']) {
    const f = isolated(), d = f.runtime('linux-x64');
    if (override !== undefined) f.proc.env.ORT_DYLIB_PATH = override;
    f.proc.env.FIXTURE_VALUE = 'preserved';
    const original = { ...f.proc.env };
    f.entry('entrypoint');
    const calls = f.lifetime.filter((i) => Array.isArray(i) && i[0] === 'spawn');
    assert.equal(calls.length, 1);
    assert.equal(calls[0][1], d.installed + '/' + d.exec);
    assert.deepEqual(Array.from(calls[0][2]), ['mcp', '--stdio']);
    assert.equal(calls[0][3].env.ORT_DYLIB_PATH, override || d.installed + '/' + d.ort);
    assert.equal(calls[0][3].env.FIXTURE_VALUE, 'preserved');
    assert.deepEqual(f.proc.env, original, 'resolved environment must not mutate the caller');
  }
});

check('corrupt managed ORT refuses actual MCP spawn; explicit external binary keeps ORT discovery', () => {
  const damaged = isolated(), d = damaged.runtime('linux-x64');
  damaged.file(d.installed + '/' + d.ort, 's'.repeat(33), 0o644);
  assert.throws(() => damaged.entry('entrypoint'), (e) => e.status === 1);
  assert(damaged.lifetime.some((i) => Array.isArray(i) && i[0] === 'stderr' && i[1].includes('wrapper pin: lib/')));
  assert(!damaged.lifetime.some((i) => Array.isArray(i) && i[0] === 'spawn'));
  const external = isolated();
  external.file('/owner/intended/leindex', 'owned fixture binary', 0o755);
  external.proc.env.LEINDEX_BINARY_PATH = '/owner/intended/leindex';
  external.entry('entrypoint');
  const calls = external.lifetime.filter((i) => Array.isArray(i) && i[0] === 'spawn');
  assert.equal(calls.length, 1);
  assert.equal(calls[0][1], '/owner/intended/leindex');
  assert.equal(calls[0][3].env.ORT_DYLIB_PATH, undefined);
});

check('missing optional exits MCP/setup on stderr only without spawning any process', () => {
  const f = isolated();
  assert.throws(() => f.entry('entrypoint'), (e) => e.status === 1);
  assert.throws(() => f.entry('setup'), (e) => e.status === 1);
  const api = f.entry('api');
  assert.equal(api.getLibPath(), null);
  assert.equal(api.getWorkerBinaryPath(), null);
  assert.throws(() => api.startMcpServer(), hasCode('MISSING_NATIVE_PACKAGE'));
  assert.deepEqual(f.lifetime.filter(Array.isArray).map((i) => i[0]), ['stderr', 'stderr']);
  assert(f.moduleLoads.every((n) => ['fs', 'path', 'crypto', './package.json', './native-lock.json', 'child_process',
    '../native-runtime.js', './native-runtime.js'].includes(n)));
});

if (process.env.LEINDEX_HOOKLESS_TEST_SCRATCH && process.platform === 'linux' && process.arch === 'x64') {
  check('physical MCP JSON line, setup argv, and missing optional through staged package entrypoints', () => {
    const work = fs.mkdtempSync(path.join(process.env.LEINDEX_HOOKLESS_TEST_SCRATCH, 'hookless-entry-'));
    try {
      const services = path.join(work, 'node_modules');
      const installed = path.join(services, '@leindex', 'mcp');
      fs.mkdirSync(path.join(installed, 'bin'), { recursive: true });
      for (const name of ['package.json', 'native-runtime.js', 'index.js', 'bin/mcp-wrapper.js', 'bin/setup-wrapper.js']) {
        fs.copyFileSync(path.join(root, name), path.join(installed, name));
      }
      const d = dataFor('linux-x64'), native = path.join(services, d.name);
      const script = '#!/usr/bin/env node\n' +
        "let req=''; const args=process.argv.slice(2); " +
        "if (args[0]==='mcp'){process.stdin.on('data',x=>req+=x);process.stdin.on('end',()=>{" +
        "let x=JSON.parse(req);process.stdout.write(JSON.stringify({jsonrpc:'2.0',id:x.id,result:{args,binary:process.argv[1],ort:process.env.ORT_DYLIB_PATH}})+'\\n')})} " +
        "else {process.stdout.write(JSON.stringify({args,binary:process.argv[1],ort:process.env.ORT_DYLIB_PATH}))}\n";
      for (const rel of d.files) {
        const payload = rel === d.exec ? script : 'r'.repeat(33);
        const location = path.join(native, rel);
        fs.mkdirSync(path.dirname(location), { recursive: true });
        fs.writeFileSync(location, payload, { mode: rel.startsWith('bin/') ? 0o755 : 0o644 });
        d.manifest.payload[rel].size = Buffer.byteLength(payload);
        d.manifest.payload[rel].sha256 = sha(payload);
      }
      fs.writeFileSync(path.join(native, 'package.json'), JSON.stringify(d.metadata));
      fs.writeFileSync(path.join(native, 'manifest.json'), JSON.stringify(d.manifest));
      const lock = fixtureLock();
      lock.targets['linux-x64'].payload = d.manifest.payload;
      fs.writeFileSync(path.join(installed, 'native-lock.json'), JSON.stringify(lock));
      const env = { ...process.env, HOME: work };
      for (const name of ['LEINDEX_BINARY_PATH', 'ORT_DYLIB_PATH', 'LEINDEX_BINARY_VERSION', 'LEINDEX_BINARY_CHANNEL', 'NODE_OPTIONS', 'NODE_PATH']) delete env[name];
      const run = (name, input, args = [], overrides = {}) => spawnSync(process.execPath,
        [path.join(installed, 'bin', name), ...args],
        { input, encoding: 'utf8', env: { ...env, ...overrides }, cwd: work, timeout: 10000 });
      const request = '{"jsonrpc":"2.0","method":"initialize","id":12}\n';
      const bundledOrt = path.join(native, d.ort);
      const bundledBinary = path.join(native, d.exec);
      const explicitOrt = path.join(work, 'user ORT path not opened by this inert fixture.so');
      const assertMcp = (overrides, ort, binary = bundledBinary) => {
        const mcp = run('mcp-wrapper.js', request, [], overrides);
        assert.equal(mcp.status, 0, mcp.stderr);
        assert.equal(mcp.stderr, '');
        const args = ['mcp', '--stdio'];
        const result = ort === undefined ? { args, binary } : { args, binary, ort };
        assert.deepEqual(JSON.parse(mcp.stdout), { jsonrpc: '2.0', id: 12, result });
      };
      assertMcp({}, bundledOrt);
      assertMcp({ ORT_DYLIB_PATH: '' }, bundledOrt);
      assertMcp({ ORT_DYLIB_PATH: explicitOrt }, explicitOrt);
      for (const [overrides, ort] of [[{}, bundledOrt], [{ ORT_DYLIB_PATH: '' }, bundledOrt], [{ ORT_DYLIB_PATH: explicitOrt }, explicitOrt]]) {
        const setup = run('setup-wrapper.js', '', ['--check', 'space value'], overrides);
        assert.equal(setup.status, 0, setup.stderr);
        assert.deepEqual(JSON.parse(setup.stdout), { args: ['setup', '--check', 'space value'], binary: bundledBinary, ort });
      }
      // A managed companion whose pinned ORT is missing or altered must fail
      // *before* launching the child, even if an explicit ORT path was set.
      const originalOrt = fs.readFileSync(bundledOrt);
      fs.writeFileSync(bundledOrt, Buffer.alloc(originalOrt.length, 's'));
      const corrupt = run('mcp-wrapper.js', request, [], { ORT_DYLIB_PATH: explicitOrt });
      assert.equal(corrupt.status, 1);
      assert.equal(corrupt.stdout, '');
      assert.match(corrupt.stderr, /wrapper pin: lib\//);
      fs.writeFileSync(bundledOrt, originalOrt);
      const heldOrt = path.join(work, 'held-ort-fixture-only');
      fs.renameSync(bundledOrt, heldOrt);
      for (const overrides of [{}, { ORT_DYLIB_PATH: explicitOrt }]) {
        const missingOrt = run('mcp-wrapper.js', request, [], overrides);
        assert.equal(missingOrt.status, 1);
        assert.equal(missingOrt.stdout, '');
        assert.match(missingOrt.stderr, /Cannot use LeIndex native runtime/);
      }
      // An explicit developer binary is a separate runtime, not a corrupt
      // managed fallback. No unrelated bundled ORT is supplied; only the
      // caller's nonempty override is passed through, if any.
      const externalBinary = path.join(work, 'explicit external fixture');
      fs.writeFileSync(externalBinary, script, { mode: 0o755 });
      assertMcp({ LEINDEX_BINARY_PATH: externalBinary }, undefined, externalBinary);
      assertMcp({ LEINDEX_BINARY_PATH: externalBinary, ORT_DYLIB_PATH: explicitOrt }, explicitOrt, externalBinary);
      fs.renameSync(heldOrt, bundledOrt);
      fs.renameSync(native, path.join(work, 'held-fixture-only'));
      const missing = run('mcp-wrapper.js', '');
      assert.equal(missing.status, 1);
      assert.equal(missing.stdout, '');
      assert.match(missing.stderr, /not installed.*optional dependencies/);
    } finally {
      fs.rmSync(work, { recursive: true, force: true });
    }
  });
} else {
  console.log('SKIP physical staging test: needs approved LEINDEX_HOOKLESS_TEST_SCRATCH on Linux x64');
}
console.log(count + ' hookless npm resolver and entrypoint cases passed');
