#!/usr/bin/env node

/**
 * Simple test suite for @leindex/mcp package
 */

const assert = require('assert');
const fs = require('fs');
const path = require('path');
const os = require('os');

const installer = require('./install.js');
const mcp = require('./index.js');

console.log('🧪 Testing @leindex/mcp package\n');

// Test 1: Package structure
console.log('Test 1: Package structure');
assert(fs.existsSync(path.join(__dirname, 'package.json')), 'package.json should exist');
assert(fs.existsSync(path.join(__dirname, 'index.js')), 'index.js should exist');
assert(fs.existsSync(path.join(__dirname, 'install.js')), 'install.js should exist');
assert(fs.existsSync(path.join(__dirname, 'bin', 'mcp-wrapper.js')), 'mcp-wrapper.js should exist');
console.log('  ✓ All required files present\n');

// Test 2: Package.json validity
console.log('Test 2: Package.json validity');
const pkg = JSON.parse(fs.readFileSync(path.join(__dirname, 'package.json'), 'utf8'));
assert(pkg.name === '@leindex/mcp', 'Package name should be @leindex/mcp');
assert.deepStrictEqual(pkg.bin, { 'leindex-mcp': 'bin/mcp-wrapper.js' }, 'Keep npx executable inference unambiguous');
assert(!['preinstall', 'install', 'postinstall', 'prepare'].some((hook) => pkg.scripts[hook]), 'No install hooks in the npm wrapper');
assert(pkg.files.includes('native-runtime.js') && !pkg.files.includes('install.js'), 'Publish the resolver, not the legacy installer');
assert.deepStrictEqual(pkg.optionalDependencies, Object.fromEntries(
  ['linux-x64-gnu', 'linux-arm64-gnu', 'darwin-arm64', 'win32-x64'].map((slug) => ['@leindex/mcp-' + slug, pkg.version])
), 'Pin all native runtime packages to the exact wrapper release');
assert(pkg.files && pkg.files.includes('bin/mcp-wrapper.js'), 'Published package should include only the MCP wrapper entrypoint');
assert(pkg.files && pkg.files.includes('bin/setup-wrapper.js'), 'Published package should include the setup wrapper entrypoint (VAL-NPM-005)');
const allowedBinEntries = new Set(['bin/mcp-wrapper.js', 'bin/setup-wrapper.js']);
const unexpectedBinEntries = (pkg.files || []).filter(
  (entry) => entry.startsWith('bin/') && !allowedBinEntries.has(entry)
);
assert.strictEqual(
  unexpectedBinEntries.length,
  0,
  `Published package should not ship downloaded runtime binaries: ${unexpectedBinEntries.join(', ')}`
);
assert(pkg.scripts.setup, 'VAL-NPM-005: package.json should expose a setup script');
assert(/leindex setup|setup-wrapper|bin\/setup/.test(pkg.scripts.setup), 'VAL-NPM-005: setup script should invoke the leindex setup flow');
console.log('  ✓ Package.json is valid\n');

// Test 3: Installer release selection defaults to latest
console.log('Test 3: Installer release selection');
delete process.env.LEINDEX_BINARY_CHANNEL;
delete process.env.LEINDEX_BINARY_VERSION;
assert.strictEqual(installer.getRequestedRelease(), 'latest', 'Default selector should be latest');
assert.strictEqual(installer.getAssetName('1.5.2', 'linux', 'x86_64'), 'leindex-1.5.2-linux-x86_64');
assert.strictEqual(installer.getBundleAssetName('1.6.6', 'linux', 'x86_64'), 'leindex-1.6.6-linux-x86_64.tar.gz');
assert.strictEqual(installer.getBundleAssetName('1.6.6', 'windows', 'x86_64'), 'leindex-1.6.6-windows-x86_64.zip');
assert.strictEqual(installer.getBundleAssetName('1.6.6', 'macos', 'aarch64'), 'leindex-1.6.6-macos-aarch64.tar.gz');
console.log('  ✓ Installer resolves latest by default and knows bundle asset names\n');

// Test 4: Checksum parsing and verification helpers
console.log('Test 4: Checksum verification helpers');
const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'leindex-mcp-test-'));
const tmpFile = path.join(tmpDir, 'leindex');
fs.writeFileSync(tmpFile, 'leindex-test-binary');
const hash = installer.computeFileSha256(tmpFile);
const checksumText = `${hash}  leindex\n`;
assert.strictEqual(installer.parseExpectedChecksum(checksumText, 'leindex'), hash);
installer.verifyChecksum(tmpFile, hash);
console.log('  ✓ Checksum helpers are valid\n');

// Test 5: JS wrapper uses direct argv execution rather than shell interpolation
console.log('Test 5: JS wrapper safety');
assert.strictEqual(typeof mcp.exec, 'function', 'Wrapper should export exec');
assert.strictEqual(typeof mcp.getWorkerBinaryPath, 'function', 'Wrapper should export getWorkerBinaryPath');
assert.strictEqual(typeof mcp.getLibPath, 'function', 'Wrapper should export getLibPath (VAL-NPM-002)');
assert(!fs.readFileSync(path.join(__dirname, 'index.js'), 'utf8').includes("args.join(' ')"), 'Wrapper should not shell-interpolate args');
console.log('  ✓ Wrapper executes with argv arrays and exposes worker/runtime paths\n');

// Test 5b: Bundled ORT discovery wiring (VAL-NPM-003)
console.log('Test 5b: ORT_DYLIB_PATH detection helpers');
assert.strictEqual(typeof installer.getOrtLibNames, 'function', 'install.js should expose getOrtLibNames');
assert.strictEqual(typeof installer.copyBundledEntry, 'function', 'install.js should expose copyBundledEntry');
assert.strictEqual(typeof installer.copyRegularBundledFile, 'function', 'install.js should expose copyRegularBundledFile');
assert.strictEqual(typeof installer.copyRegularFileNoFollow, 'function', 'install.js should expose copyRegularFileNoFollow');
assert.strictEqual(typeof installer.assertSafeArchiveFileName, 'function', 'install.js should expose assertSafeArchiveFileName');
assert.strictEqual(typeof installer.assertNoUnsafeExtractedSymlinks, 'function', 'install.js should expose assertNoUnsafeExtractedSymlinks');
assert.strictEqual(typeof installer.assertSafeSymlinkTarget, 'function', 'install.js should expose assertSafeSymlinkTarget');
assert.strictEqual(typeof installer.isSafeArchiveMemberName, 'function', 'install.js should expose isSafeArchiveMemberName');
assert.strictEqual(typeof installer.isOrtBundleLibraryName, 'function', 'install.js should expose isOrtBundleLibraryName');
assert.strictEqual(typeof installer.isOrtRuntimeLibraryName, 'function', 'install.js should expose isOrtRuntimeLibraryName');
assert.strictEqual(typeof installer.hasBundledOrtRuntime, 'function', 'install.js should expose hasBundledOrtRuntime');
assert.strictEqual(typeof installer.bundledAssetsComplete, 'function', 'install.js should expose bundledAssetsComplete');
assert.strictEqual(installer.LIB_DIR, path.join(__dirname, 'lib'), 'install.js LIB_DIR should point at <pkg>/lib');
{
  const names = installer.getOrtLibNames();
  const expected = process.platform === 'win32' ? 'onnxruntime.dll'
    : process.platform === 'darwin' ? 'libonnxruntime.dylib'
    : 'libonnxruntime.so';
  assert(Array.isArray(names) && names.includes(expected), `getOrtLibNames() should include ${expected} on ${process.platform}`);
  assert(installer.isOrtRuntimeLibraryName(expected), `${expected} should be accepted as the ORT runtime`);
  const providerHelper = process.platform === 'win32' ? 'onnxruntime_providers_shared.dll'
    : process.platform === 'darwin' ? 'libonnxruntime_providers_shared.dylib'
    : 'libonnxruntime_providers_shared.so';
  assert(!installer.isOrtRuntimeLibraryName(providerHelper), 'provider helper libraries are not the ORT runtime');
  assert(installer.isOrtBundleLibraryName(expected), `${expected} should be accepted as a bundle library`);
  assert(installer.isOrtBundleLibraryName(providerHelper), 'provider helper libraries should be accepted as bundle libraries');
  assert(!installer.isOrtBundleLibraryName('README.txt'), 'non-library files should not be accepted as bundle libraries');
  assert.strictEqual(installer.assertSafeArchiveFileName('leindex-2.0.0-linux-x86_64.tar.gz'), 'leindex-2.0.0-linux-x86_64.tar.gz');
  assert.throws(() => installer.assertSafeArchiveFileName('../leindex.tar.gz'), /Unsafe release asset name/);
  assert.throws(() => installer.assertSafeArchiveFileName('..\\leindex.zip'), /Unsafe release asset name/);
  assert(installer.isSafeArchiveMemberName('leindex-2.0.0-linux-x86_64/bin/leindex'));
  assert(!installer.isSafeArchiveMemberName('../../etc/passwd'));
  assert(!installer.isSafeArchiveMemberName('/tmp/pwned'));
  assert(!installer.isSafeArchiveMemberName('C:\\temp\\pwned'));
}
{
  const tmpRoot = fs.mkdtempSync(path.join(os.tmpdir(), 'leindex-mcp-assets-'));
  const libDir = path.join(tmpRoot, 'lib');
  try {
    fs.mkdirSync(libDir, { recursive: true });
    assert.strictEqual(installer.bundledAssetsComplete(libDir), false, 'empty runtime assets should not satisfy installer fast path');

    const runtimeName = process.platform === 'win32' ? 'onnxruntime.dll'
      : process.platform === 'darwin' ? 'libonnxruntime.dylib'
      : 'libonnxruntime.so';
    fs.writeFileSync(path.join(libDir, runtimeName), '');
    assert.strictEqual(installer.hasBundledOrtRuntime(libDir), false, 'zero-byte canonical runtime must not admit reuse');
    fs.writeFileSync(path.join(libDir, runtimeName), 'fake-ort-runtime');
    assert.strictEqual(installer.hasBundledOrtRuntime(libDir), true, 'ORT runtime library should be detected');
    assert.strictEqual(installer.bundledAssetsComplete(libDir), true, 'ORT runtime assets should satisfy installer fast path');
  } finally {
    fs.rmSync(tmpRoot, { recursive: true, force: true });
  }
}
{
  // copyBundledEntry should preserve a regular file when copying.
  const tmpA = fs.mkdtempSync(path.join(os.tmpdir(), 'leindex-mcp-lib-'));
  const tmpB = fs.mkdtempSync(path.join(os.tmpdir(), 'leindex-mcp-lib-'));
  const srcFile = path.join(tmpA, 'libonnxruntime.so');
  const dstFile = path.join(tmpB, 'libonnxruntime.so');
  fs.writeFileSync(srcFile, 'fake-ort-so');
  const kind = installer.copyBundledEntry(srcFile, dstFile);
  assert.strictEqual(kind, 'file', 'copyBundledEntry should report "file" for a regular file');
  assert.strictEqual(fs.readFileSync(dstFile, 'utf8'), 'fake-ort-so', 'copyBundledEntry should copy content for regular files');
  fs.rmSync(tmpA, { recursive: true, force: true });
  fs.rmSync(tmpB, { recursive: true, force: true });
}
{
  // copyBundledEntry should preserve a symlink rather than deref it.
  const tmpA = fs.mkdtempSync(path.join(os.tmpdir(), 'leindex-mcp-lib-'));
  const tmpB = fs.mkdtempSync(path.join(os.tmpdir(), 'leindex-mcp-lib-'));
  const target = path.join(tmpA, 'libonnxruntime.so.1.25.0');
  fs.writeFileSync(target, 'fake-ort-versioned');
  const link = path.join(tmpA, 'libonnxruntime.so');
  try {
    let symlinkCreated = false;
    try {
      fs.symlinkSync('libonnxruntime.so.1.25.0', link);
      symlinkCreated = true;
    } catch (err) {
      const unsupported = ['EPERM', 'EACCES', 'ENOTSUP', 'EINVAL'].includes(err && err.code);
      if (!unsupported) throw err;
    }
    if (!symlinkCreated) {
      console.log('  ⚠ Symlink creation unsupported; skipped symlink preservation assertion');
    } else {
    const dstLink = path.join(tmpB, 'libonnxruntime.so');
    const kind = installer.copyBundledEntry(link, dstLink);
    if (kind === 'symlink') {
      // On platforms that support preserving the symlink, ensure it points where we expect.
      assert.strictEqual(fs.readlinkSync(dstLink), 'libonnxruntime.so.1.25.0', 'copyBundledEntry should preserve the symlink target');
    } else {
      // Some CI filesystems (e.g. Docker root without CAP_DAC_OVERRIDE) reject
      // symlinks, in which case copyBundledEntry falls back to a regular file.
      assert.strictEqual(kind, 'file', 'copyBundledEntry fallback should report "file"');
      assert.strictEqual(fs.readFileSync(dstLink, 'utf8'), 'fake-ort-versioned', 'fallback should copy the link target content');
    }
    }
  } finally {
    fs.rmSync(tmpA, { recursive: true, force: true });
    fs.rmSync(tmpB, { recursive: true, force: true });
  }
}
{
  // Extraction boundary audit should reject symlinks that escape the extracted
  // bundle, before any later copy step can dereference them.
  const tmpA = fs.mkdtempSync(path.join(os.tmpdir(), 'leindex-mcp-extract-'));
  const safeTarget = path.join(tmpA, 'inside-target');
  const safeLink = path.join(tmpA, 'inside-link');
  const unsafeLink = path.join(tmpA, 'outside-link');
  try {
    fs.writeFileSync(safeTarget, 'inside bundle');
    let safeSymlinkCreated = false;
    let unsafeSymlinkCreated = false;
    try {
      fs.symlinkSync('inside-target', safeLink);
      safeSymlinkCreated = true;
    } catch (err) {
      const unsupported = ['EPERM', 'EACCES', 'ENOTSUP', 'EINVAL'].includes(err && err.code);
      if (!unsupported) throw err;
    }
    if (safeSymlinkCreated) {
      installer.assertNoUnsafeExtractedSymlinks(tmpA);
      const rootLink = `${tmpA}-link`;
      try {
        fs.symlinkSync(tmpA, rootLink, 'dir');
        installer.assertNoUnsafeExtractedSymlinks(rootLink);
      } catch (err) {
        const unsupported = ['EPERM', 'EACCES', 'ENOTSUP', 'EINVAL'].includes(err && err.code);
        if (!unsupported) throw err;
      } finally {
        try {
          fs.unlinkSync(rootLink);
        } catch (error) {
          if (error.code !== 'ENOENT') throw error;
        }
      }
    }
    try {
      fs.symlinkSync('../outside-target', unsafeLink);
      unsafeSymlinkCreated = true;
    } catch (err) {
      const unsupported = ['EPERM', 'EACCES', 'ENOTSUP', 'EINVAL'].includes(err && err.code);
      if (!unsupported) throw err;
    }
    if (unsafeSymlinkCreated) {
      assert.throws(
        () => installer.assertNoUnsafeExtractedSymlinks(tmpA),
        /Unsafe extracted symlink escapes bundle/,
        'post-extract audit should reject symlinks that escape the extraction root'
      );
    }
  } finally {
    fs.rmSync(tmpA, { recursive: true, force: true });
  }
}
{
  // copyRegularBundledFile should not follow a symlink swapped into the source
  // path; on platforms with O_NOFOLLOW this rejects at open time.
  const tmpA = fs.mkdtempSync(path.join(os.tmpdir(), 'leindex-mcp-nofollow-'));
  const tmpB = fs.mkdtempSync(path.join(os.tmpdir(), 'leindex-mcp-nofollow-'));
  const target = path.join(tmpA, 'target');
  const link = path.join(tmpA, 'payload');
  try {
    fs.writeFileSync(target, 'target data');
    let symlinkCreated = false;
    try {
      fs.symlinkSync('target', link);
      symlinkCreated = true;
    } catch (err) {
      const unsupported = ['EPERM', 'EACCES', 'ENOTSUP', 'EINVAL'].includes(err && err.code);
      if (!unsupported) throw err;
    }
    if (symlinkCreated && fs.constants.O_NOFOLLOW) {
      assert.throws(
        () => installer.copyRegularFileNoFollow(link, path.join(tmpB, 'payload'), 0o644),
        /ELOOP|too many symbolic links|Source is not a regular file/i,
        'copyRegularFileNoFollow should reject symlink sources'
      );
    }
  } finally {
    fs.rmSync(tmpA, { recursive: true, force: true });
    fs.rmSync(tmpB, { recursive: true, force: true });
  }
}
{
  // Binary/model payloads must be regular files. Unlike ORT lib entries, they
  // never need symlink preservation, and dereferencing bundle symlinks can read
  // outside the extracted archive.
  const tmpA = fs.mkdtempSync(path.join(os.tmpdir(), 'leindex-mcp-payload-'));
  const tmpB = fs.mkdtempSync(path.join(os.tmpdir(), 'leindex-mcp-payload-'));
  const outside = path.join(tmpA, '..', `leindex-outside-${process.pid}`);
  const link = path.join(tmpA, 'unsafe-entry.onnx');
  try {
    fs.writeFileSync(outside, 'outside bundle');
    let symlinkCreated = false;
    try {
      fs.symlinkSync(outside, link);
      symlinkCreated = true;
    } catch (err) {
      const unsupported = ['EPERM', 'EACCES', 'ENOTSUP', 'EINVAL'].includes(err && err.code);
      if (!unsupported) throw err;
    }
    if (symlinkCreated) {
      assert.throws(
        () => installer.copyRegularBundledFile(link, path.join(tmpB, 'unsafe-entry.onnx'), 'archive'),
        /Unsafe archive entry is a symlink/,
        'copyRegularBundledFile should reject model symlinks instead of dereferencing them'
      );
    }
  } finally {
    fs.rmSync(tmpA, { recursive: true, force: true });
    fs.rmSync(tmpB, { recursive: true, force: true });
    fs.rmSync(outside, { force: true });
  }
}
{
  // copyBundledEntry must reject symlinks that escape the bundle lib directory.
  const tmpA = fs.mkdtempSync(path.join(os.tmpdir(), 'leindex-mcp-lib-'));
  const tmpB = fs.mkdtempSync(path.join(os.tmpdir(), 'leindex-mcp-lib-'));
  const link = path.join(tmpA, 'libonnxruntime.so');
  try {
    let symlinkCreated = false;
    try {
      fs.symlinkSync('../../etc/passwd', link);
      symlinkCreated = true;
    } catch (err) {
      const unsupported = ['EPERM', 'EACCES', 'ENOTSUP', 'EINVAL'].includes(err && err.code);
      if (!unsupported) throw err;
    }
    if (symlinkCreated) {
      assert.throws(
        () => installer.copyBundledEntry(link, path.join(tmpB, 'libonnxruntime.so')),
        /Unsafe symlink target/,
        'copyBundledEntry should reject symlinks that traverse outside the source directory'
      );
    }
  } finally {
    fs.rmSync(tmpA, { recursive: true, force: true });
    fs.rmSync(tmpB, { recursive: true, force: true });
  }
}
console.log('  ✓ ORT discovery helpers wired up correctly\n');

// Test 6: Binary version parity
console.log('Test 6: Binary version parity');
const binaryName = process.platform === 'win32' ? 'leindex.exe' : 'leindex';
const binaryPath = path.join(__dirname, 'bin', binaryName);

if (fs.existsSync(binaryPath)) {
  const binaryStats = fs.statSync(binaryPath);

  if (binaryStats.size === 0) {
    console.log('  ⚠ Binary path exists but the file is empty; reinstall to fetch the real binary');
  } else {
    console.log('  ✓ Binary is installed');

    try {
      const { execFileSync } = require('child_process');
      if (process.platform !== 'win32') {
        fs.chmodSync(binaryPath, 0o755);
      }
      const version = execFileSync(binaryPath, ['--version'], { encoding: 'utf8' }).trim();
      const expectedVersion = pkg.version;
      const prefix = 'leindex ';
      if (!version.startsWith(prefix)) {
        console.error(`  ❌ Binary version output is not parseable: ${version}`);
        process.exit(1);
      }
      const actualVersion = version.slice(prefix.length).trim();
      if (actualVersion !== expectedVersion) {
        console.error(`  ❌ Binary version ${actualVersion} does not match package version ${expectedVersion}`);
        process.exit(1);
      }
      console.log(`  ✓ Binary version matches package: ${version}`);
    } catch (e) {
      console.error(`  ❌ Binary exists but version check failed: ${e.message}`);
      process.exit(1);
    }
  }
} else {
  console.log('  ⚠ Binary not installed (run: npm install)');
}

// Test 7: One-crate install-layout guard
// Statically rejects resurrected active forms of the retired leindex-embed
// subcrate (cargo install leindex-embed, -p leindex-embed, leindex-embed/onnx)
// while ALLOWING executable-name references (--bin leindex-embed, prose).
console.log('Test 7: Retired-subcrate install guard');
const installJsPath = path.join(__dirname, 'install.js');
const installJsSource = fs.readFileSync(installJsPath, 'utf8');

// (a) The installer itself must be clean.
assert.strictEqual(
  installer.findRetiredSubcrateInstallCommands(installJsSource).length,
  0,
  'install.js must not contain active retired leindex-embed install/publish forms'
);

// (b) The guard detects each forbidden active form ...
assert.strictEqual(
  installer.findRetiredSubcrateInstallCommands('cargo install leindex-embed --features onnx').length,
  1,
  'guard must flag `cargo install leindex-embed`'
);
assert.strictEqual(
  installer.findRetiredSubcrateInstallCommands('cargo build -p leindex-embed --features onnx').length,
  1,
  'guard must flag `-p leindex-embed`'
);
assert.strictEqual(
  installer.findRetiredSubcrateInstallCommands('cargo build --features leindex-embed/onnx').length,
  1,
  'guard must flag `leindex-embed/onnx`'
);

// (c) ... while ALLOWING executable-name references and prose.
assert.strictEqual(
  installer.findRetiredSubcrateInstallCommands('cargo install --bin leindex-embed leindex').length,
  0,
  'guard must allow `--bin leindex-embed` (executable name)'
);
assert.strictEqual(
  installer.findRetiredSubcrateInstallCommands('   ✓ Installed leindex-embed worker via cargo').length,
  0,
  'guard must allow prose mentioning the leindex-embed binary/worker'
);
assert.strictEqual(
  installer.findRetiredSubcrateInstallCommands('const workerName = "leindex-embed";').length,
  0,
  'guard must allow the executable name as a string literal'
);

// (d) The --self-check CLI mode exits 0 against the current file.
const { spawnSync } = require('child_process');
const selfCheck = spawnSync(process.execPath, [installJsPath, '--self-check'], { encoding: 'utf8' });
assert.strictEqual(
  selfCheck.status,
  0,
  `install.js --self-check must exit 0 on a clean installer (got ${selfCheck.status}): ${selfCheck.stderr}`
);
console.log('  ✓ No retired leindex-embed install/publish forms; executable-name refs allowed\n');

// Run the ordinary package child process. Only network, archive extraction
// and executable invocations are stubbed; publication uses real files.
function fixturePostinstallIo() {
  const assert = require('assert');
  const fs = require('fs');
  const path = require('path');
  const cp = require('child_process');
  const https = require('https');
  const crypto = require('crypto');
  const { EventEmitter } = require('events');
  const { Readable } = require('stream');
  const { root: fixturePath, options, version, packageVersion } = JSON.parse(process.env.LEINDEX_INSTALLER_FIXTURE);
  // Node resolves the entry script's real path (/private/var on macOS).
  const root = fs.realpathSync(fixturePath);
  Object.defineProperty(process, 'platform', { value: options.platform || 'linux' });
  Object.defineProperty(process, 'arch', { value: options.arch || 'x64' });
  const windows = process.platform === 'win32';
  const platform = windows ? 'windows' : process.platform === 'darwin' ? 'macos' : 'linux';
  const bundleArch = process.arch === 'x64' ? 'x86_64' : 'aarch64';
  const binary = windows ? 'leindex.exe' : 'leindex';
  const runtime = windows ? 'onnxruntime.dll'
    : platform === 'macos' ? 'libonnxruntime.dylib' : 'libonnxruntime.so';
  const asset = `leindex-${version}-${platform}-${bundleArch}${options.legacy ? (windows ? '.exe' : '') : windows ? '.zip' : '.tar.gz'}`;
  const tag = options.rawTag || `v${version}`;
  const releasePath = `/scooter-lacroix/LeIndex/releases/download/${tag}/`;
  const assetPath = releasePath + asset;
  const checksumsPath = releasePath + 'SHA256SUMS';
  const runtimeMember = options.incomingVersionedOnly ? 'libonnxruntime.so.1.25.0' : runtime;
  const payload = Buffer.from(options.legacy ? `leindex ${version}\n` : 'archive payload');
  const requestLog = path.join(root, 'requests');
  const trace = (event) => fs.appendFileSync(requestLog, event + '\n');
  const utf8Probe = 'café 霧 🚀';
  const maxMetadataBytes = 8 * 1024 * 1024;
  if (options.splitMetadataUtf8) {
    const parse = JSON.parse;
    JSON.parse = (...args) => {
      const result = parse(...args);
      if (typeof result?.metadataUtf8Probe === 'string') {
        assert.strictEqual(result.metadataUtf8Probe, utf8Probe);
        trace('metadata:verified-utf8');
      }
      return result;
    };
  }

  function* metadataChunks(body) {
    if (options.splitMetadataUtf8) {
      const value = Buffer.from(JSON.stringify({ ...JSON.parse(body), metadataUtf8Probe: utf8Probe }));
      // Separate all bytes of the four-byte character by response chunk.
      const index = value.indexOf(Buffer.from('🚀'));
      assert(index >= 0);
      yield value.subarray(0, index + 1);
      yield value.subarray(index + 1, index + 2);
      yield value.subarray(index + 2, index + 3);
      yield value.subarray(index + 3);
    } else if (options.metadataBodySize) {
      const prefix = Buffer.from(body.slice(0, -1) + ',"padding":"');
      const suffix = Buffer.from('"}');
      let left = maxMetadataBytes + (options.metadataBodySize === 'over' ? 1 : 0) - prefix.length - suffix.length;
      const block = Buffer.from('é'.repeat(16 * 1024));
      yield prefix;
      while (left >= block.length) {
        yield block;
        left -= block.length;
      }
      yield block.subarray(0, left - left % 2);
      if (left % 2) yield Buffer.from(' ');
      yield suffix;
    } else {
      yield body;
    }
  }

  let deadline;
  const deadlineMode = options.metadataDeadline;
  if (deadlineMode) {
    const realSetTimeout = global.setTimeout;
    const realClearTimeout = global.clearTimeout;
    global.setTimeout = (callback, delay, ...args) => {
      if (delay !== 30_000) return realSetTimeout(callback, delay, ...args);
      assert(!deadline, 'metadata must use one deadline, not one per redirect');
      deadline = { callback };
      trace('deadline:armed');
      return deadline;
    };
    global.clearTimeout = (timer) => {
      if (!deadline || timer !== deadline) return realClearTimeout(timer);
      delete deadline.callback;
      trace('deadline:cleared');
    };
  }

  function controlledMetadata(request, route, requestOptions, receive, body) {
    // No native abort listener: simulate a request whose outgoing stream
    // finished, which on Node 16.0.0 can detach native cancellation early.
    assert.strictEqual(requestOptions.signal, undefined);
    request.destroy = (error) => {
      assert(!request.destroyed, 'metadata must cancel an owned request only once');
      assert.strictEqual(error.code, 'ABORT_ERR');
      request.destroyed = true;
      trace('deadline:request-aborted');
      request.emit('error', error);
      request.emit('close');
    };
    request.once('close', () => {
      request.destroyed = true;
      setImmediate(() => assert.strictEqual(request.listenerCount('error'), 0));
    });

    const expire = () => {
      assert(deadline?.callback, 'controlled lookup must still own its original deadline');
      assert(fs.existsSync(path.join(root, '.leindex-postinstall.lock')));
      deadline.callback();
    };
    if (deadlineMode === 'request-error') {
      request.emit('error', Object.assign(new Error('fixture connection unavailable'), { code: 'ENETUNREACH' }));
      request.emit('close');
      return;
    }
    const redirects = { redirect: 1, 'redirect-success': 2, 'redirect-unauthorized': 2, 'redirect-limit': 6 };
    const hop = Number(route.searchParams.get('hop') || 0);
    if (hop < (redirects[deadlineMode] || 0)) {
      const response = new Readable({ read() {} });
      const next = new URL(route);
      next.searchParams.set('hop', String(hop + 1));
      response.statusCode = 302;
      response.headers = { location: next.href };
      response.push('incomplete redirect body');
      response.once('close', () => {
        trace('deadline:redirect-closed');
        request.emit('close');
      });
      receive(response);
      assert(response.destroyed, 'metadata must dispose of each redirect, even if its body never ends');
      return;
    }

    const unauthorized = ['unauthorized', 'redirect-unauthorized'].includes(deadlineMode);
    const finished = ['completes', 'redirect-success', 'redirect-unauthorized'].includes(deadlineMode);
    const response = finished ? Readable.from([unauthorized ? '{"message":"Resource not accessible"}' : body])
      : new Readable({ read() {} });
    response.statusCode = options.lookupStatus || (unauthorized ? 403 : 200);
    response.headers = options.declaredMetadataSize === 'over'
      ? { 'content-length': String(maxMetadataBytes + 1) } : {};
    const noHeaders = deadlineMode === 'headers' || deadlineMode === 'redirect';
    response.once('close', () => setImmediate(() => {
      for (const name of ['data', 'end', 'close', 'error']) {
        assert.strictEqual(response.listenerCount(name), 0, `metadata retained a ${name} listener`);
      }
      if (!finished) assert(response.destroyed, 'timed out response must actually be destroyed');
      trace('deadline:response-closed');
    }));
    const truncated = ['truncated-error', 'declared-over-eof'].includes(deadlineMode);
    if (finished) response.once('end', () => request.emit('close'));
    if (truncated || options.declaredMetadataSize === 'over') response.once('close', () => request.emit('close'));
    if (noHeaders) {
      expire();
      // Even a response handed to an expired callback must be disposed, not parsed.
      setImmediate(() => receive(response));
    } else {
      receive(response);
      if (!finished) {
        response.push(Buffer.from(options.lookupBody || '{"tag_name":'));
        setImmediate(truncated ? () => response.destroy() : () => {
          if (!response.destroyed) expire();
        });
      }
    }
  }

  function assertConcurrentRejected() {
    const lock = path.join(root, '.leindex-postinstall.lock');
    const snapshot = () => ({
      lock: fs.lstatSync(lock).ino,
      root: fs.readdirSync(root).sort(),
      bin: fs.readdirSync(path.join(root, 'bin')).sort().map((name) =>
        [name, fs.readFileSync(path.join(root, 'bin', name), 'utf8')]),
      lib: fs.readdirSync(path.join(root, 'lib')).sort().map((name) =>
        [name, fs.readFileSync(path.join(root, 'lib', name), 'utf8')]),
      requests: fs.readFileSync(requestLog, 'utf8'),
    });
    const before = snapshot();
    const child = cp.spawnSync(process.execPath, [...process.execArgv, process.argv[1]], {
      env: {
        ...process.env,
        LEINDEX_INSTALLER_FIXTURE: JSON.stringify({ root, options: { contender: true }, version }),
      },
      encoding: 'utf8', timeout: 4000,
    });
    assert.ifError(child.error);
    assert.strictEqual(child.status, 1, child.stdout + child.stderr);
    assert.match(child.stderr, /LeIndex install lock exists/);
    assert.deepStrictEqual(snapshot(), before);
    trace('/concurrent-rejected');
  }

  https.get = (url, argument, receive) => {
    assert(!options.contender, 'blocked contender must not make requests');
    const request = new EventEmitter();
    const route = new URL(url);
    trace(route.hostname === 'github.com' && route.pathname === assetPath ? '/asset'
      : route.hostname === 'github.com' && route.pathname === checksumsPath ? '/checksums' : route.pathname);
    setImmediate(() => {
      let body;
      let statusCode = 200;
      const selector = options.pin ? `tags/v${options.otherPin || version}` : 'latest';
      if (route.hostname === 'api.github.com' && route.pathname.endsWith(`/releases/${selector}`)) {
        if (options.concurrent) assertConcurrentRejected();
        if (options.offline || options.lookupErrorCode) {
          const error = new Error('fixture lookup failure');
          if (options.lookupErrorCode) error.code = options.lookupErrorCode;
          request.emit('error', error);
          return;
        }
        statusCode = options.lookupStatus || 200;
        body = options.lookupBody ?? (options.invalidMetadata ? '{' : JSON.stringify({
          tag_name: tag,
          assets: [
            ...(!options.missingAsset ? [{
              name: asset,
              browser_download_url: options.badAssetUrl ? 'https://fixture.invalid/asset' : 'https://github.com'
                + (options.unprefixedAssetTag ? assetPath.replace(`/${tag}/`, `/${version}/`) : assetPath),
            }] : []),
            ...(!options.missingChecksums ? [{
              name: 'SHA256SUMS',
              browser_download_url: 'https://github.com'
                + (options.unprefixedChecksumTag ? checksumsPath.replace(`/${tag}/`, `/${version}/`) : checksumsPath),
            }] : []),
          ],
        }));
        if (deadlineMode) {
          controlledMetadata(request, route, argument, receive, body);
          return;
        }
      } else if (route.hostname === 'github.com' && route.pathname === assetPath) {
        statusCode = options.transportFailure ? 503 : 200;
        body = payload;
      } else if (route.hostname === 'github.com' && route.pathname === checksumsPath) {
        const digest = options.badChecksum ? '0'.repeat(64)
          : crypto.createHash('sha256').update(payload).digest('hex');
        body = `${digest}  ${asset}\n`;
      } else {
        request.emit('error', new Error('unexpected fixture URL: ' + url));
        return;
      }
      const response = options.interrupted && route.pathname === assetPath
        ? Readable.from((async function* () {
          yield payload.subarray(0, 4);
          throw new Error('fixture interrupted download');
        })())
        : Readable.from(route.hostname === 'api.github.com' ? metadataChunks(body) : [body]);
      response.statusCode = statusCode;
      response.headers = {
        ...(route.hostname === 'api.github.com' && (options.metadataBodySize || options.splitMetadataUtf8)
          ? {} : { 'content-length': Buffer.byteLength(body) }),
        ...(options.declaredMetadataSize === 'at' && route.hostname === 'api.github.com'
          ? { 'content-length': String(maxMetadataBytes) } : {}),
        ...(route.hostname === 'api.github.com' ? options.lookupHeaders : undefined),
      };
      receive(response);
    });
    return request;
  };

  cp.execFileSync = (command, args, config) => {
    assert(!options.contender, 'blocked contender must not execute commands');
    const members = [`fixture/bin/${binary}`];
    if (!options.missingRuntime) members.push(`fixture/lib/${runtimeMember}`);
    if (!windows && !options.missingDaemon) members.push('fixture/bin/leindexd');
    if ((command === 'tar' && args[0] === 'tzf')
        || (command === 'powershell' && args[2].includes('OpenRead'))) {
      return members.map((entry) => `leindex-${entry}\n`).join('');
    }
    if ((command === 'tar' && args[0] === 'xzf')
        || (command === 'powershell' && args[2].startsWith('Expand-Archive'))) {
      const bundle = path.join(windows ? args[4] : args[3], 'leindex-fixture');
      fs.mkdirSync(path.join(bundle, 'bin'), { recursive: true });
      fs.mkdirSync(path.join(bundle, 'lib'));
      fs.writeFileSync(path.join(bundle, 'bin', binary), `leindex ${options.wrongVersion ? '0.0.1' : version}\n`);
      if (!windows && !options.missingDaemon) fs.writeFileSync(path.join(bundle, 'bin', 'leindexd'), options.emptyBundleDaemon ? '' : 'new daemon');
      const runtimePath = path.join(bundle, 'lib', runtimeMember);
      if (options.danglingRuntime) fs.symlinkSync(runtime + '.99', runtimePath);
      else if (!options.missingRuntime) fs.writeFileSync(runtimePath, options.incomingEmptyRuntime ? '' : 'new runtime');
      return Buffer.alloc(0);
    }
    if (command === 'cargo') {
      // Log before the fixture authorization assertion to detect unexpected attempts.
      trace('/cargo');
      const cargoRoot = args[5];
      assert.deepStrictEqual(args, ['install', 'leindex', '--version', `=${packageVersion}`, '--root', cargoRoot, '--features', 'onnx']);
      assert(options.freshCargo, 'unexpected Cargo fallback');
      assert.strictEqual(path.basename(cargoRoot), 'cargo-root');
      assert.strictEqual(path.dirname(path.dirname(cargoRoot)), root);
      assert.notStrictEqual(cargoRoot, process.env.CARGO_HOME);
      const cargoBin = path.join(cargoRoot, 'bin');
      fs.mkdirSync(cargoBin, { recursive: true });
      fs.writeFileSync(path.join(cargoBin, binary), `leindex ${options.wrongCargoVersion ? '0.0.1' : version}\n`);
      if (!windows && !options.noCargoDaemon) fs.writeFileSync(path.join(cargoBin, 'leindexd'), options.emptyCargoDaemon ? '' : 'cargo daemon');
      return Buffer.alloc(0);
    }
    if (args.length === 1 && args[0] === '--version' && command.startsWith(root + path.sep)) {
      assert.strictEqual(config.env.LEINDEX_SKIP_POST_INSTALL_HOOK, '1');
      const live = command === path.join(root, 'bin', binary);
      trace(live ? '/version:live' : '/version:staged');
      if (!live && !options.legacy && !options.freshCargo) {
        assert(fs.statSync(path.join(path.dirname(command), '..', 'lib', runtime)).isFile());
      }
      return fs.readFileSync(command, 'utf8');
    }
    throw new Error('unexpected fixture subprocess: ' + command);
  };

  cp.execSync = () => { throw new Error('unexpected shell invocation'); };

  if (options.publishFailure) {
    const rename = fs.renameSync;
    fs.renameSync = (source, destination) => {
      if (destination === path.join(root, 'bin', binary)) {
        if (path.basename(source) === binary) throw new Error('fixture failed final publish');
        if (options.rollbackFailure && path.basename(source).startsWith('backup-')) {
          throw new Error('fixture failed binary restore');
        }
      }
      if (options.rollbackLib && destination === path.join(root, 'lib') && path.basename(source).startsWith('backup-')) {
        throw new Error('fixture failed library restore');
      }
      return rename(source, destination);
    };
  }
  if (options.rollbackWithoutBackup) {
    const remove = fs.rmSync;
    fs.rmSync = (target, ...args) => {
      if (target === path.join(root, 'lib')) throw new Error('fixture failed to remove newly published library');
      return remove(target, ...args);
    };
  }
}

function runPostinstallFixture(options) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'leindex-postinstall-'));
  try {
    const version = options.releaseVersion || pkg.version;
    const windows = options.platform === 'win32';
    const binary = windows ? 'bin/leindex.exe' : 'bin/leindex';
    const daemon = 'bin/leindexd';
    const runtime = windows ? 'lib/onnxruntime.dll'
      : options.platform === 'darwin' ? 'lib/libonnxruntime.dylib' : 'lib/libonnxruntime.so';
    const wrappers = {
      'bin/mcp-wrapper.js': 'preserve MCP wrapper',
      'bin/setup-wrapper.js': 'preserve setup wrapper',
    };
    const before = {
      ...wrappers,
      ...(!options.fresh ? { [binary]: options.existingVersion ? `leindex ${options.existingVersion}\n` : options.current ? `leindex ${pkg.version}\n` : 'leindex 1.0.0\n' } : {}),
      ...(!windows && (!options.fresh || options.orphanedAssets) && !options.noDaemon ? { [daemon]: 'old daemon' } : {}),
      ...((!options.fresh || options.orphanedAssets) && !options.noAssets ? { [runtime]: 'old runtime' } : {}),
    };
    const fixturePath = options.aliasPath ? path.join(root, 'fixture-alias') : root;
    if (options.aliasPath) fs.symlinkSync(root, fixturePath, 'dir');
    const entry = path.join(fixturePath, 'install.js');
    const preload = path.join(fixturePath, 'preload.js');
    fs.copyFileSync(installJsPath, entry);
    fs.copyFileSync(path.join(__dirname, 'package.json'), path.join(root, 'package.json'));
    fs.writeFileSync(preload, `(${fixturePostinstallIo.toString()})();`);
    const daemonTarget = path.join(root, 'fixture-daemon-target');
    for (const [file, contents] of Object.entries(before)) {
      const dst = path.join(root, file);
      fs.mkdirSync(path.dirname(dst), { recursive: true });
      if (file === daemon && options.daemonDirectory) {
        fs.mkdirSync(dst);
      } else if (file === daemon && options.daemonSymlink) {
        fs.writeFileSync(daemonTarget, contents);
        fs.chmodSync(daemonTarget, 0o755);
        fs.symlinkSync(daemonTarget, dst);
      } else if (file === runtime && (options.ortVersionedOnly || options.ortDanglingAlias || options.ortAliasChain)) {
        const versioned = options.platform === 'darwin' ? 'libonnxruntime.1.25.0.dylib' : 'libonnxruntime.so.1.25.0';
        fs.writeFileSync(path.join(path.dirname(dst), versioned), contents);
        if (options.ortDanglingAlias) fs.symlinkSync('missing-runtime', dst);
        if (options.ortAliasChain) {
          const alias = 'libonnxruntime.so.1';
          fs.symlinkSync(versioned, path.join(path.dirname(dst), alias));
          fs.symlinkSync(alias, dst);
        }
      } else {
        const empty = (file === runtime && options.ortEmpty) || (file === daemon && options.daemonEmpty);
        fs.writeFileSync(dst, empty ? '' : contents);
        if (file === daemon) fs.chmodSync(dst, options.daemonNotExecutable ? 0o644 : 0o755);
      }
    }

    const cargoHome = path.join(root, 'fixture-cargo');
    const existingCargoBinary = path.join(cargoHome, binary);
    fs.mkdirSync(path.dirname(existingCargoBinary), { recursive: true });
    fs.writeFileSync(existingCargoBinary, 'user-owned Cargo install');
    const env = {
      ...process.env,
      CARGO_HOME: cargoHome,
      LEINDEX_INSTALLER_FIXTURE: JSON.stringify({ root: fixturePath, options, version, packageVersion: pkg.version }),
    };
    delete env.NODE_OPTIONS;
    delete env.LEINDEX_BINARY_CHANNEL;
    delete env.LEINDEX_BINARY_VERSION;
    if (options.pin) env.LEINDEX_BINARY_VERSION = (options.prefixedPin ? 'v' : '') + (options.otherPin || version);
    if (options.explicitLatest) env.LEINDEX_BINARY_CHANNEL = 'latest';
    const liveIdentity = () => [binary, daemon, runtime].filter((file) => fs.existsSync(path.join(root, file)))
      .map((file) => {
        const stat = fs.lstatSync(path.join(root, file), { bigint: true });
        return [file, stat.ino, stat.mode, stat.mtimeNs, stat.ctimeNs];
      });
    const retainedIdentity = options.reuseLatestBundle || options.retainUnavailableLatest || options.metadataDeadline || options.metadataBodySize
      ? liveIdentity() : null;
    const child = spawnSync(process.execPath, ['-r', preload, entry], {
      env, encoding: 'utf8', timeout: 8000,
    });
    assert.ifError(child.error);
    assert.strictEqual(child.status, options.fail ? 1 : 0, child.stdout + child.stderr);
    const logPath = path.join(root, 'requests');
    const trace = fs.existsSync(logPath) ? fs.readFileSync(logPath, 'utf8').trim().split('\n') : [];
    const events = trace.filter((event) => !event.startsWith('deadline:') && !event.startsWith('metadata:'));
    if (options.splitMetadataUtf8) {
      assert.strictEqual(trace.filter((event) => event === 'metadata:verified-utf8').length, 1);
    }
    if (options.metadataBodySize === 'over' || options.declaredMetadataSize === 'over') {
      assert.match(child.stderr, /GitHub release metadata .* exceeds the 8 MiB response limit/);
      assert.doesNotMatch(child.stdout, /no update applied/);
      assert(!events.includes('/asset') && !events.includes('/checksums') && !events.includes('/cargo'));
    }
    const releaseRequests = events.filter((event) => event.includes('/releases/'));
    const lookupCount = { redirect: 2, 'redirect-success': 3, 'redirect-unauthorized': 3, 'redirect-limit': 6 };
    const lookups = lookupCount[options.metadataDeadline] || 1;
    assert.strictEqual(releaseRequests.length, options.fast || options.unsupported ? 0 : lookups, child.stdout + child.stderr);
    if (retainedIdentity) assert.deepStrictEqual(liveIdentity(), retainedIdentity);
    if (options.metadataDeadline) {
      const deadlineEvents = trace.filter((event) => event.startsWith('deadline:'));
      assert.strictEqual(deadlineEvents.filter((event) => event === 'deadline:armed').length, 1);
      assert.strictEqual(deadlineEvents.filter((event) => event === 'deadline:cleared').length, 1);
      const expired = ['headers', 'body', 'redirect', 'unauthorized'].includes(options.metadataDeadline);
      assert.strictEqual(deadlineEvents.filter((event) => event === 'deadline:request-aborted').length, expired ? 1 : 0);
      const noFinalResponse = ['request-error', 'redirect-limit'].includes(options.metadataDeadline);
      assert.strictEqual(deadlineEvents.filter((event) => event === 'deadline:response-closed').length,
        noFinalResponse ? 0 : 1);
      assert.strictEqual(deadlineEvents.filter((event) => event === 'deadline:redirect-closed').length,
        options.metadataDeadline === 'redirect-limit' ? lookups : lookups - 1);
      if (expired && options.metadataDeadline !== 'unauthorized') assert.match(child.stderr, /metadata lookup timed out/);
      if (['unauthorized', 'redirect-unauthorized'].includes(options.metadataDeadline)) assert.match(child.stderr, /HTTP 403/);
      if (options.metadataDeadline === 'redirect-limit') assert.match(child.stderr, /Too many redirects/);
      if (options.metadataDeadline === 'truncated-error') {
        const expected = options.lookupStatus === 404 ? /No GitHub release is published yet/ : new RegExp(`HTTP ${options.lookupStatus}`);
        assert.match(child.stderr, expected);
      }
      if (options.fail) assert.doesNotMatch(child.stdout, /no update applied/);
      assert(events.every((event) => event === '/version:live' || event.includes('/releases/latest')));
    }
    if (options.reuseLatestBundle || options.retainUnavailableLatest) {
      assert.deepStrictEqual(events, ['/version:live', ...Array(lookups).fill('/repos/scooter-lacroix/LeIndex/releases/latest')]);
      if (options.retainUnavailableLatest) {
        assert.match(child.stderr, /Could not verify the latest GitHub release/);
        assert(child.stdout.includes(`Keeping complete LeIndex ${options.existingVersion}; no update applied.`));
      } else {
        assert.match(child.stdout, /LeIndex already installed/);
      }
    }
    assert.strictEqual(events.includes('/cargo'), Boolean(options.freshCargo));
    assert.strictEqual(fs.readFileSync(existingCargoBinary, 'utf8'), 'user-owned Cargo install');
    if (options.replaced) assert(events.includes('/version:staged'));
    const installedDaemon = path.join(root, daemon);
    if (options.replaced && (options.daemonDirectory || options.daemonSymlink || options.daemonNotExecutable || options.daemonEmpty)) {
      assert(fs.lstatSync(installedDaemon).isFile());
      fs.accessSync(installedDaemon, fs.constants.X_OK);
    }
    if (options.daemonSymlink) {
      assert.strictEqual(fs.readFileSync(daemonTarget, 'utf8'), before[daemon]);
      if (options.publishFailure) {
        assert(fs.lstatSync(installedDaemon).isSymbolicLink());
        assert.strictEqual(fs.realpathSync(installedDaemon), fs.realpathSync(daemonTarget));
      }
    }
    if (options.ortAliasChain) assert.strictEqual(fs.readlinkSync(path.join(root, runtime)), 'libonnxruntime.so.1');
    if (options.incomingVersionedOnly || options.incomingEmptyRuntime) {
      assert.match(child.stderr, /Bundle lib\/ did not contain a usable ORT runtime library/);
    }
    if (options.badChecksum || options.missingDaemon || options.incomingVersionedOnly || options.incomingEmptyRuntime) {
      assert(!events.includes('/version:staged'));
    }
    if (options.emptyBundleDaemon) {
      assert.match(child.stderr, /Unix release bundle did not provide a usable bin\/leindexd/);
      assert(!events.includes('/version:staged'));
    }
    if (options.emptyCargoDaemon) {
      assert.match(child.stderr, /Exact Cargo install provided an unusable leindexd/);
      assert(!events.includes('/version:staged'));
    }
    if (options.wrongCargoVersion) assert.match(child.stderr, /Executable version mismatch/);
    if (options.noCargoDaemon) assert.match(child.stderr, /Exact Cargo install did not provide leindexd/);
    if (options.otherPin && options.offline) assert.match(child.stderr, /Cargo fallback would install package version/);
    if (options.mismatchedTag) {
      assert.match(child.stderr, /GitHub returned release .* expected/);
      assert(!events.includes('/asset'));
    }
    if (options.concurrent) assert(events.includes('/concurrent-rejected'));
    if (options.publishFailure) assert.match(child.stderr, /fixture failed final publish/);

    const expected = { ...before };
    if (options.replaced) {
      expected[binary] = `leindex ${version}\n`;
      if (!windows && !options.legacy) expected[daemon] = options.freshCargo ? 'cargo daemon' : 'new daemon';
      if (!options.legacy && !options.freshCargo) expected[runtime] = 'new runtime';
      if (options.legacy) {
        delete expected[daemon];
        delete expected[runtime];
      }
    }
    if (options.rollbackFailure) delete expected[binary];
    if (options.rollbackLib) delete expected[runtime];
    if (options.rollbackWithoutBackup) expected[runtime] = 'new runtime';
    for (const file of [binary, daemon, runtime, ...Object.keys(wrappers)]) {
      const dst = path.join(root, file);
      const bytes = fs.existsSync(dst) ? fs.readFileSync(dst, 'utf8') : undefined;
      assert.strictEqual(bytes, expected[file], file + ': ' + JSON.stringify(options));
    }

    const entries = fs.readdirSync(root);
    const leftovers = entries.filter((name) => name.startsWith('.leindex-install-'));
    const retained = Boolean(options.rollbackFailure || options.rollbackLib || options.rollbackWithoutBackup);
    assert.strictEqual(entries.includes('.leindex-postinstall.lock'), retained);
    assert.strictEqual(leftovers.length, retained ? 1 : 0);
    if (options.metadataDeadline === 'body') {
      // A new process must be able to take that exact lock and verify the retained bundle.
      const next = spawnSync(process.execPath, ['-r', preload, entry], {
        env: { ...env, LEINDEX_INSTALLER_FIXTURE: JSON.stringify({
          root: fixturePath, options: {}, version, packageVersion: pkg.version,
        }) },
        encoding: 'utf8', timeout: 8000,
      });
      assert.ifError(next.error);
      assert.strictEqual(next.status, 0, next.stdout + next.stderr);
      assert.match(next.stdout, /LeIndex already installed/);
      assert.deepStrictEqual(liveIdentity(), retainedIdentity);
      assert(!fs.existsSync(path.join(root, '.leindex-postinstall.lock')));
    }
    if (retained) {
      const realRoot = fs.realpathSync(root);
      const staging = path.join(realRoot, leftovers[0]);
      const backups = fs.readdirSync(staging).filter((name) => name.startsWith('backup-'));
      const expectedBackups = new Set([
        ...(options.rollbackFailure ? [path.join('bin', path.basename(binary))] : []),
        ...(options.rollbackLib ? [path.join('lib', path.basename(runtime))] : []),
      ]);
      assert.match(child.stderr, /Install lock retained/);
      assert.match(child.stderr, /recover any retained staging backups before removing the empty lock directory/);
      assert(child.stderr.includes(`Staging retained at ${JSON.stringify(staging)}`), child.stderr);
      if (options.rollbackFailure) assert.match(child.stderr, /fixture failed binary restore/);
      if (options.rollbackLib) assert.match(child.stderr, /fixture failed library restore/);
      if (options.rollbackWithoutBackup) {
        assert.match(child.stderr, /fixture failed to remove newly published library/);
        assert.doesNotMatch(child.stderr, /previous installation backups|backups retained/i);
      }
      assert.strictEqual(backups.length, expectedBackups.size);
      assert.strictEqual(child.stderr.split('\n').filter((line) => line.startsWith('   "') && line.includes(' -> "')).length,
        expectedBackups.size);
      for (const name of backups) {
        const backup = path.join(staging, name);
        const directory = fs.statSync(backup).isDirectory();
        const key = directory ? path.join('lib', path.basename(runtime)) : path.join('bin', path.basename(binary));
        const original = directory ? path.join(realRoot, 'lib') : path.join(realRoot, key);
        assert(expectedBackups.delete(key), `Unexpected backup ${backup}`);
        assert.strictEqual(fs.readFileSync(directory ? path.join(backup, path.basename(runtime)) : backup, 'utf8'),
          directory ? before[runtime] : before[binary]);
        assert(child.stderr.includes(`${JSON.stringify(backup)} -> ${JSON.stringify(original)}`), child.stderr);
      }
      assert.strictEqual(expectedBackups.size, 0);
    }
  } finally {
    fs.rmSync(root, { recursive: true, force: true });
  }
}

console.log('Test 8: Offline ordinary postinstall and rollback');
const secondaryLimitDiagnostic = 'You have exceeded a secondary rate limit. Please wait a few minutes before you try again.';
const secondaryLimitBody = JSON.stringify({
  message: secondaryLimitDiagnostic,
  documentation_url: 'https://docs.github.com/en/rest/using-the-rest-api/rate-limits-for-the-rest-api#exceeding-the-rate-limit',
});
const supportRequestId = 'A0B1:1234:DEADBEEF:01234567:89ABCDEF';
const supportNotice = `${secondaryLimitDiagnostic} If you reach out to GitHub Support for help, please include the request ID`;
const postinstallFixtures = [
  { fresh: true, replaced: true },
  { replaced: true },
  { concurrent: true, replaced: true },
  { current: true, noDaemon: true, replaced: true },
  { current: true, noAssets: true, pin: true, replaced: true },
  { current: true, fast: true },
  { existingVersion: '2.2.0', releaseVersion: '2.2.0', reuseLatestBundle: true },
  { existingVersion: '2.3.0', releaseVersion: '2.3.0', reuseLatestBundle: true },
  { existingVersion: '2.2.0', releaseVersion: '2.2.0', noAssets: true, replaced: true },
  { existingVersion: '2.2.0', releaseVersion: '2.2.0', ortVersionedOnly: true, replaced: true },
  { platform: 'darwin', arch: 'arm64', existingVersion: '2.2.0', releaseVersion: '2.2.0', ortVersionedOnly: true, replaced: true },
  { platform: 'win32', existingVersion: '2.2.0', releaseVersion: '2.2.0', ortEmpty: true, replaced: true },
  { releaseVersion: '2.2.0', incomingVersionedOnly: true, fail: true },
  { platform: 'win32', releaseVersion: '2.2.0', incomingEmptyRuntime: true, fail: true },
  { existingVersion: '2.2.0', releaseVersion: '2.2.0', noDaemon: true, replaced: true },
  { current: true, daemonDirectory: true, replaced: true },
  { current: true, daemonEmpty: true, replaced: true },
  { existingVersion: '2.2.0', releaseVersion: '2.2.0', daemonDirectory: true, replaced: true },
  { existingVersion: '2.2.0', releaseVersion: '2.2.0', explicitLatest: true, daemonDirectory: true, replaced: true },
  { existingVersion: '2.2.0', releaseVersion: '2.2.0', legacy: true, reuseLatestBundle: true },
  { existingVersion: '2.2.0', releaseVersion: '2.2.0', lookupErrorCode: 'ENETUNREACH', retainUnavailableLatest: true },
  { existingVersion: '2.2.0', lookupStatus: 429, retainUnavailableLatest: true },
  { existingVersion: '2.2.0', lookupStatus: 403, lookupHeaders: { 'x-ratelimit-remaining': '0' }, retainUnavailableLatest: true },
  { existingVersion: '2.2.0', lookupStatus: 403, lookupHeaders: { 'retry-after': '10' }, retainUnavailableLatest: true },
  { existingVersion: '2.2.0', lookupStatus: 403, lookupHeaders: { 'x-ratelimit-remaining': '47' },
    lookupBody: secondaryLimitBody, retainUnavailableLatest: true },
  { existingVersion: '2.2.0', lookupStatus: 403, lookupHeaders: { 'x-ratelimit-remaining': '47' },
    lookupBody: JSON.stringify({ message: `${supportNotice} ${supportRequestId}.` }), retainUnavailableLatest: true },
  { existingVersion: '2.2.0', lookupStatus: 403,
    lookupBody: JSON.stringify({ message: `${supportNotice} contact-admin-now.` }), fail: true },
  { existingVersion: '2.2.0', lookupStatus: 403,
    lookupBody: JSON.stringify({ message: `${secondaryLimitDiagnostic} Ask your administrator for access.` }), fail: true },
  { existingVersion: '2.2.0', lookupStatus: 403, lookupBody: secondaryLimitBody, explicitLatest: true, fail: true },
  { existingVersion: '2.2.0', lookupStatus: 403, lookupBody: secondaryLimitDiagnostic, fail: true },
  { existingVersion: '2.2.0', lookupStatus: 403, lookupBody: secondaryLimitBody.slice(0, -1), fail: true },
  { existingVersion: '2.2.0', lookupStatus: 403,
    lookupBody: JSON.stringify({ message: 'Resource not accessible. Contact support if you suspect a secondary rate limit.' }), fail: true },
  { existingVersion: '2.2.0', releaseVersion: '2.2.0', metadataDeadline: 'headers', retainUnavailableLatest: true },
  { existingVersion: '2.2.0', releaseVersion: '2.2.0', metadataDeadline: 'body', retainUnavailableLatest: true },
  { existingVersion: '2.2.0', releaseVersion: '2.2.0', metadataDeadline: 'redirect', retainUnavailableLatest: true },
  { existingVersion: '2.2.0', releaseVersion: '2.2.0', metadataDeadline: 'request-error', retainUnavailableLatest: true },
  { existingVersion: '2.2.0', releaseVersion: '2.2.0', metadataDeadline: 'completes', reuseLatestBundle: true },
  { existingVersion: '2.2.0', releaseVersion: '2.2.0', metadataDeadline: 'redirect-success', reuseLatestBundle: true },
  { existingVersion: '2.2.0', metadataDeadline: 'redirect-unauthorized', fail: true },
  { existingVersion: '2.2.0', metadataDeadline: 'redirect-limit', fail: true },
  { existingVersion: '2.2.0', metadataDeadline: 'truncated-error', lookupStatus: 429, retainUnavailableLatest: true },
  { existingVersion: '2.2.0', metadataDeadline: 'truncated-error', lookupStatus: 503, retainUnavailableLatest: true },
  { existingVersion: '2.2.0', metadataDeadline: 'truncated-error', lookupStatus: 403, lookupBody: secondaryLimitBody, fail: true },
  { existingVersion: '2.2.0', metadataDeadline: 'truncated-error', lookupStatus: 404, fail: true },
  { existingVersion: '2.2.0', releaseVersion: '2.2.0', metadataDeadline: 'body', explicitLatest: true, fail: true },
  { existingVersion: '2.2.0', metadataDeadline: 'unauthorized', fail: true },
  { existingVersion: '2.2.0', releaseVersion: '2.2.0', splitMetadataUtf8: true, reuseLatestBundle: true },
  { existingVersion: '2.2.0', releaseVersion: '2.2.0', metadataBodySize: 'at', reuseLatestBundle: true },
  { existingVersion: '2.2.0', releaseVersion: '2.2.0', metadataBodySize: 'at', declaredMetadataSize: 'at', reuseLatestBundle: true },
  { existingVersion: '2.2.0', metadataDeadline: 'declared-over-stall', declaredMetadataSize: 'over', fail: true },
  { existingVersion: '2.2.0', metadataDeadline: 'declared-over-eof', declaredMetadataSize: 'over', lookupStatus: 429, fail: true },
  { existingVersion: '2.2.0', releaseVersion: '2.2.0', metadataBodySize: 'over', fail: true },
  { existingVersion: '2.2.0', metadataBodySize: 'over', lookupStatus: 429, fail: true },
  { current: true, noDaemon: true, metadataBodySize: 'over', fail: true },
  { fresh: true, metadataBodySize: 'over', fail: true },
  { existingVersion: '2.2.0', lookupStatus: 503, retainUnavailableLatest: true },
  { existingVersion: '2.2.0', lookupStatus: 403, fail: true },
  { existingVersion: '2.2.0', lookupStatus: 404, fail: true },
  { existingVersion: '2.2.0', lookupErrorCode: 'UNABLE_TO_VERIFY_LEAF_SIGNATURE', fail: true },
  { existingVersion: '2.2.0', invalidMetadata: true, fail: true },
  { existingVersion: '2.2.0', releaseVersion: '2.2.0', legacy: true, missingChecksums: true, fail: true },
  { existingVersion: '2.2.0', releaseVersion: '2.2.0', legacy: true, badAssetUrl: true, fail: true },
  { existingVersion: '2.2.0', releaseVersion: '2.2.0', legacy: true, unprefixedAssetTag: true, fail: true },
  { existingVersion: '2.2.0', releaseVersion: '2.2.0', unprefixedChecksumTag: true, fail: true },
  { existingVersion: '2.2.0', releaseVersion: '2.2.0', rawTag: '2.2.0', reuseLatestBundle: true },
  { existingVersion: '2.2.0', releaseVersion: '2.2.0', missingAsset: true, fail: true },
  { existingVersion: '2.2.0', lookupErrorCode: 'ENETUNREACH', noDaemon: true, fail: true },
  { existingVersion: '2.2.0', lookupStatus: 429, explicitLatest: true, fail: true },
  { existingVersion: '2.2.0', releaseVersion: '2.3.0', lookupStatus: 503, pin: true, fail: true },
  { existingVersion: '2.2.0', releaseVersion: '2.3.0', legacy: true, replaced: true },
  { existingVersion: '2.2.0', releaseVersion: '2.3.0', transportFailure: true, fail: true },
  { existingVersion: '2.1.0', releaseVersion: '2.1.0', pin: true, prefixedPin: true, fast: true },
  { current: true, releaseVersion: '2.1.0', pin: true, replaced: true },
  { current: true, releaseVersion: '2.3.0', explicitLatest: true, replaced: true },
  { current: true, explicitLatest: true },
  { current: true, explicitLatest: true, offline: true, fail: true },
  // Explicit latest must not substitute the wrapper version on fresh installs.
  { fresh: true, explicitLatest: true, offline: true, fail: true },
  { fresh: true, explicitLatest: true, releaseVersion: '2.3.0', transportFailure: true, fail: true },
  { fresh: true, explicitLatest: true, releaseVersion: '2.3.0', missingAsset: true, fail: true },
  // An exact match is the only latest case where staged Cargo fallback is safe.
  { fresh: true, explicitLatest: true, transportFailure: true, freshCargo: true, replaced: true },
  { fresh: true, explicitLatest: true, missingAsset: true, freshCargo: true, replaced: true },
  { current: true, pin: true, otherPin: '2.1.0', mismatchedTag: true, fail: true },
  { current: true, noAssets: true, legacy: true },
  { current: true, noDaemon: true, offline: true },
  { transportFailure: true, fail: true },
  { interrupted: true, fail: true },
  { badChecksum: true, fail: true },
  { missingRuntime: true, fail: true },
  { missingDaemon: true, fail: true },
  { emptyBundleDaemon: true, fail: true },
  { wrongVersion: true, fail: true },
  { publishFailure: true, fail: true },
  { publishFailure: true, rollbackFailure: true, fail: true },
  { publishFailure: true, rollbackFailure: true, rollbackLib: true, fail: true },
  { publishFailure: true, rollbackLib: true, fail: true },
  { fresh: true, publishFailure: true, rollbackWithoutBackup: true, fail: true },
  { legacy: true, replaced: true },
  { legacy: true, publishFailure: true, fail: true },
  { fresh: true, offline: true, freshCargo: true, replaced: true },
  { fresh: true, offline: true, freshCargo: true, wrongCargoVersion: true, fail: true },
  { fresh: true, offline: true, freshCargo: true, noCargoDaemon: true, fail: true },
  { fresh: true, orphanedAssets: true, offline: true, freshCargo: true, emptyCargoDaemon: true, fail: true },
  { fresh: true, pin: true, otherPin: '1.9.0', offline: true, fail: true },
  ...(process.platform !== 'win32' ? [
    { danglingRuntime: true, fail: true },
    { aliasPath: true, replaced: true },
    { existingVersion: '2.2.0', releaseVersion: '2.2.0', ortDanglingAlias: true, replaced: true },
    { existingVersion: '2.2.0', releaseVersion: '2.2.0', ortAliasChain: true, reuseLatestBundle: true },
    { existingVersion: '2.2.0', releaseVersion: '2.2.0', daemonNotExecutable: true, pin: true, replaced: true },
    { existingVersion: '2.2.0', releaseVersion: '2.2.0', daemonSymlink: true, replaced: true },
    { existingVersion: '2.2.0', releaseVersion: '2.2.0', daemonSymlink: true, publishFailure: true, fail: true },
  ] : []),
  { fresh: true, platform: 'win32', pin: true, replaced: true },
  { platform: 'win32', publishFailure: true, fail: true },
  { platform: 'darwin', arch: 'arm64', replaced: true },
  { arch: 'unsupported', unsupported: true, fail: true },
];
for (const fixture of postinstallFixtures) runPostinstallFixture(fixture);
console.log(`  ✓ ${postinstallFixtures.length} offline fixture scenarios passed\n`);
console.log('✅ All tests passed!');
