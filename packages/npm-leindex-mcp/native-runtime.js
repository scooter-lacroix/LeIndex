'use strict';

// Native packages are plain data. Resolving them never imports their code,
// downloads/extracts a bundle, or searches PATH for another LeIndex.
const crypto = require('crypto');
const fs = require('fs');
const path = require('path');
const pkg = require('./package.json');
const nativeLock = require('./native-lock.json');

const SCHEMA = 'leindex-native-npm/v2';
const TARGETS = Object.freeze({
  'linux-x64': ['linux-x64-gnu', 'libonnxruntime.so',
    'libonnxruntime_providers_shared.so', 'libonnxruntime_providers_migraphx.so'],
  'linux-arm64': ['linux-arm64-gnu', 'libonnxruntime.so', 'libonnxruntime_providers_shared.so'],
  'darwin-arm64': ['darwin-arm64', 'libonnxruntime.dylib'],
  'win32-x64': ['win32-x64', 'onnxruntime.dll', 'onnxruntime_providers_shared.dll'],
});

class NativeRuntimeError extends Error {
  constructor(code, message) {
    super(message);
    this.name = 'NativeRuntimeError';
    this.code = code;
  }
}

function fail(code, message) {
  throw new NativeRuntimeError(code, message);
}

function selectTarget(platform, arch, glibc) {
  const target = platform + '-' + arch;
  if (!Object.prototype.hasOwnProperty.call(TARGETS, target)) {
    fail('UNSUPPORTED_NATIVE_TARGET', 'No LeIndex npm native package is provided for ' + platform + '/' + arch + '.');
  }
  if (platform === 'linux' && !(typeof glibc === 'string' && /^\d+\.\d+(?:\.\d+)?$/.test(glibc))) {
    fail('UNSUPPORTED_NATIVE_ABI', 'The LeIndex npm Linux package needs a glibc Node environment.');
  }
  return target;
}

function checkSelector(env, version, nativeVersion) {
  const selector = env.LEINDEX_BINARY_VERSION || env.LEINDEX_BINARY_CHANNEL;
  if (selector && selector.trim().replace(/^v/, '') !== nativeVersion) {
    fail('NATIVE_VERSION_SELECTOR', '@leindex/mcp@' + version + ' pins native v' + nativeVersion +
      ' instead of downloading a release. Install the npm version you need.');
  }
}

function existsLocal(fileSystem, pathname) {
  try {
    return fileSystem.lstatSync(pathname);
  } catch (err) {
    if (err.code === 'ENOENT') return null;
    throw err;
  }
}

// Follow only Node's conventional local ancestor node_modules hierarchy, not
// PATH, NODE_PATH, package entrypoints or arbitrary global module directories.
// npm's global prefix works the same way: the wrapper itself lives inside its
// prefix's node_modules. Links made by a package manager at the package root
// are allowed; paths inside its data package still have to be regular entries.
function findPackage(fileSystem, pathApi, root, packageName) {
  for (let base = pathApi.resolve(root);;) {
    if (pathApi.basename(base) !== 'node_modules') {
      const candidate = pathApi.join(base, 'node_modules', packageName);
      if (existsLocal(fileSystem, candidate)) return fileSystem.realpathSync(candidate);
    }
    const parent = pathApi.dirname(base);
    if (parent === base) return null;
    base = parent;
  }
}

function exactKeys(object, values) {
  return object && typeof object === 'object' && !Array.isArray(object) &&
    Object.keys(object).length === values.length &&
    values.every((name) => Object.prototype.hasOwnProperty.call(object, name));
}

function exactList(value, item) {
  return Array.isArray(value) && value.length === 1 && value[0] === item;
}

function regularFile(fileSystem, pathname, access) {
  const stat = fileSystem.lstatSync(pathname);
  if (!stat.isFile() || stat.size === 0) throw new Error('not a nonempty regular file: ' + pathname);
  fileSystem.accessSync(pathname, access);
  return stat;
}

function readMetadata(fileSystem, pathname) {
  // This is a small package manifest, not a limit on models or binaries.
  const stat = regularFile(fileSystem, pathname, fileSystem.constants.R_OK);
  if (stat.size > 64 * 1024) throw new Error('native package metadata is unexpectedly large');
  return JSON.parse(fileSystem.readFileSync(pathname, 'utf8'));
}

// Hash bounded chunks, not a second in-memory copy of the native bundle.
function fingerprint(fileSystem, pathname, stat) {
  const fd = fileSystem.openSync(pathname, 'r');
  try {
    const opened = fileSystem.fstatSync(fd);
    if (!opened.isFile() || opened.ino !== stat.ino || opened.dev !== stat.dev ||
        opened.size !== stat.size) throw new Error('native payload changed while opening: ' + pathname);
    const hash = crypto.createHash('sha256');
    const buffer = Buffer.alloc(256 * 1024);
    let remaining = stat.size;
    while (remaining > 0) {
      const count = fileSystem.readSync(fd, buffer, 0, Math.min(buffer.length, remaining), null);
      if (count === 0) throw new Error('native payload was truncated: ' + pathname);
      hash.update(buffer.subarray(0, count));
      remaining -= count;
    }
    if (fileSystem.readSync(fd, buffer, 0, 1, null) !== 0) {
      throw new Error('native payload grew while verifying: ' + pathname);
    }
    return hash.digest('hex');
  } finally {
    fileSystem.closeSync(fd);
  }
}

function supportsGlibc(actual, minimum) {
  const have = actual.split('.').map(Number);
  const need = minimum.split('.').map(Number);
  for (let i = 0; i < 3; i++) {
    const comparison = (have[i] || 0) - (need[i] || 0);
    if (comparison) return comparison > 0;
  }
  return true;
}

function getNativeRuntime({ wrapperRoot, wrapper, platform, arch, glibc, fileSystem = fs,
  pathApi = path, lock = nativeLock }) {
  const target = selectTarget(platform, arch, glibc);
  const [slug, ortName, ...providers] = TARGETS[target];
  const packageName = '@leindex/mcp-' + slug;
  const version = wrapper.version;
  if (wrapper.name !== '@leindex/mcp' || !wrapper.optionalDependencies ||
      wrapper.optionalDependencies[packageName] !== version) {
    fail('INVALID_NATIVE_PIN', 'LeIndex npm wrapper does not pin its declared ' + target + ' package to ' + version + '.');
  }
  const pinned = lock.targets[target];
  if (lock.schema !== SCHEMA || lock.packageVersion !== version || !pinned ||
      pinned.name !== packageName || typeof lock.nativeVersion !== 'string') {
    fail('INVALID_NATIVE_PIN', 'LeIndex npm wrapper is missing its reviewed native pin for ' + target + '.');
  }
  if (platform === 'linux' && !supportsGlibc(glibc, pinned.minimumGlibc)) {
    fail('UNSUPPORTED_NATIVE_ABI', 'LeIndex npm ' + target + ' requires glibc ' + pinned.minimumGlibc +
      ' or later (found ' + glibc + ').');
  }
  try {
    const root = findPackage(fileSystem, pathApi, wrapperRoot, packageName);
    if (!root) {
      fail('MISSING_NATIVE_PACKAGE', 'LeIndex native runtime ' + packageName + '@' + version +
        ' is not installed. Check whether optional dependencies were omitted, then reinstall ' +
        '@leindex/mcp@' + version + ' with optional dependencies enabled.');
    }
    const meta = readMetadata(fileSystem, pathApi.join(root, 'package.json'));
    const manifest = readMetadata(fileSystem, pathApi.join(root, 'manifest.json'));
    if (meta.name !== packageName || meta.version !== version || !exactList(meta.os, platform) ||
        !exactList(meta.cpu, arch) || (platform === 'linux' ? !exactList(meta.libc, 'glibc') : meta.libc !== undefined) ||
        manifest.schema !== SCHEMA || manifest.package !== packageName || manifest.version !== version ||
        manifest.tag !== 'v' + lock.nativeVersion || manifest.target !== target ||
        manifest.archiveSha256 !== pinned.archiveSha256) {
      throw new Error('package identity, version, OS, architecture, ABI, or manifest does not match');
    }
    const binName = platform === 'win32' ? 'leindex.exe' : 'leindex';
    const names = ['bin/' + binName, 'lib/' + ortName, ...providers.map((file) => 'lib/' + file)];
    if (platform !== 'win32') names.push('bin/leindexd');
    if (!exactKeys(pinned.payload, names) || !exactKeys(manifest.payload, names)) throw new Error('native payload list does not match its target');
    for (const dir of ['bin', 'lib']) {
      if (!fileSystem.lstatSync(pathApi.join(root, dir)).isDirectory()) {
        throw new Error('native data directory is not an ordinary directory: ' + dir);
      }
    }
    for (const name of names) {
      const executable = name.startsWith('bin/');
      const flags = fileSystem.constants.R_OK |
        (executable && platform !== 'win32' ? fileSystem.constants.X_OK : 0);
      const pathname = pathApi.join(root, name);
      const stat = regularFile(fileSystem, pathname, flags);
      const entry = manifest.payload[name];
      const expected = pinned.payload[name];
      if (!entry || stat.size !== expected.size || entry.size !== expected.size ||
          entry.sha256 !== expected.sha256 || entry.mode !== (executable ? '0755' : '0644') ||
          fingerprint(fileSystem, pathname, stat) !== expected.sha256) {
        throw new Error('native payload does not match the wrapper pin: ' + name);
      }
    }
    return {
      binary: pathApi.join(root, 'bin', binName),
      daemon: platform === 'win32' ? null : pathApi.join(root, 'bin', 'leindexd'),
      lib: pathApi.join(root, 'lib'),
      ort: pathApi.join(root, 'lib', ortName),
    };
  } catch (err) {
    if (err instanceof NativeRuntimeError) throw err;
    fail('INVALID_NATIVE_PACKAGE', 'Cannot use LeIndex native runtime ' + packageName + '@' + version +
      ': ' + err.message + '. Reinstall that exact runtime via @leindex/mcp; no alternative was started.');
  }
}

function externalRuntime(env, platform) {
  if (!env.LEINDEX_BINARY_PATH) return null;
  const binary = path.resolve(env.LEINDEX_BINARY_PATH);
  try {
    const stat = fs.statSync(binary); // Explicitly supplied symlinks may be intentional.
    if (!stat.isFile() || stat.size === 0) throw new Error('not a nonempty regular file');
    fs.accessSync(binary, fs.constants.R_OK | (platform === 'win32' ? 0 : fs.constants.X_OK));
  } catch (err) {
    fail('INVALID_NATIVE_OVERRIDE', 'LEINDEX_BINARY_PATH does not select a readable executable: ' +
      binary + ' (' + err.message + '). No package fallback was attempted.');
  }
  // Never combine an external binary with an unrelated bundled ORT.
  return { binary, lib: null, ort: null };
}

let glibcChecked = false;
let detectedGlibc;
function glibcVersion() {
  if (!glibcChecked) {
    glibcChecked = true;
    if (process.report && typeof process.report.getReport === 'function') {
      try {
        detectedGlibc = process.report.getReport().header.glibcVersionRuntime;
      } catch (_) {
        // Unknown is not positive evidence that a GNU package can run.
      }
    }
  }
  return detectedGlibc;
}

function resolveRuntime(env = process.env) {
  const external = externalRuntime(env, process.platform);
  if (external) return external;
  checkSelector(env, pkg.version, nativeLock.nativeVersion);
  return getNativeRuntime({
    wrapperRoot: __dirname, wrapper: pkg, platform: process.platform, arch: process.arch,
    glibc: process.platform === 'linux' ? glibcVersion() : undefined,
  });
}

function runtimeEnvironment(runtime, source = process.env) {
  const env = Object.assign({}, source);
  if (runtime.ort && !env.ORT_DYLIB_PATH) env.ORT_DYLIB_PATH = runtime.ort;
  return env;
}

function optionalPath(key) {
  try {
    return resolveRuntime()[key];
  } catch (err) {
    if (err.code === 'MISSING_NATIVE_PACKAGE' || err.code === 'UNSUPPORTED_NATIVE_TARGET' ||
        err.code === 'UNSUPPORTED_NATIVE_ABI') return null;
    throw err;
  }
}

module.exports = { resolveRuntime, runtimeEnvironment, optionalPath, getNativeRuntime, selectTarget, checkSelector };
