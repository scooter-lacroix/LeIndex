#!/usr/bin/env node

/**
 * LeIndex MCP - Post-install script
 * 
 * Automatically downloads the appropriate LeIndex bundle for the current platform.
 * The bundle includes the single main binary (worker mode built in),
 * and ONNX Runtime libraries. `leindex setup` downloads model assets.
 */

const fs = require('fs');
const path = require('path');
const https = require('https');
const crypto = require('crypto');
const { execFileSync } = require('child_process');
const { pipeline } = require('stream/promises');
const { StringDecoder } = require('string_decoder');
const pkg = require('./package.json');

const BIN_DIR = path.join(__dirname, 'bin');
const LOCK_DIR = path.join(__dirname, '.leindex-postinstall.lock');
// VAL-NPM-002: bundled ORT shared libraries are extracted here so the
// worker discovers ORT via its bundled/sibling-library path without
// requiring the user to run `leindex setup`.
const LIB_DIR = path.join(__dirname, 'lib');
const GITHUB_API_BASE = 'https://api.github.com/repos/scooter-lacroix/LeIndex';
const DEFAULT_RELEASE_SELECTOR = 'latest';
const MAX_REDIRECTS = 5;
const RELEASE_LOOKUP_TIMEOUT_MS = 30_000;
// Only release API JSON, not downloads. This leaves room for GitHub's
// 1,000 release assets and is far above this repository's release metadata.
const MAX_RELEASE_METADATA_BYTES = 8 * 1024 * 1024;

/**
 * The unversioned ONNX Runtime shared library name on the current platform.
 * The discovery chain in `src/embed/ort_discovery.rs` looks for exactly these
 * filenames at each candidate directory. (The worker source was merged into
 * the root crate from the retired crates/leindex-embed subcrate.)
 */
function getOrtLibNames() {
  if (process.platform === 'win32') {
    return ['onnxruntime.dll'];
  }
  if (process.platform === 'darwin') {
    return ['libonnxruntime.dylib'];
  }
  return ['libonnxruntime.so'];
}

function isOrtRuntimeLibraryName(name) {
  const lower = name.toLowerCase();
  if (process.platform === 'win32') {
    return lower === 'onnxruntime.dll';
  }
  if (process.platform === 'darwin') {
    return lower === 'libonnxruntime.dylib'
      || (lower.startsWith('libonnxruntime.') && lower.endsWith('.dylib'));
  }
  return lower === 'libonnxruntime.so' || lower.startsWith('libonnxruntime.so.');
}

function isOrtBundleLibraryName(name) {
  const lower = name.toLowerCase();
  if (isOrtRuntimeLibraryName(lower)) {
    return true;
  }
  if (process.platform === 'win32') {
    return lower.startsWith('onnxruntime_providers_') && lower.endsWith('.dll');
  }
  if (process.platform === 'darwin') {
    return lower.startsWith('libonnxruntime_providers_') && lower.endsWith('.dylib');
  }
  return lower.startsWith('libonnxruntime_providers_') && (lower.endsWith('.so') || /\.so\.\d/.test(lower));
}

function hasBundledOrtRuntime(libDir = LIB_DIR) {
  // The launchers look up the canonical name, not a versioned sibling.
  // stat follows the symlink chain shipped in official Unix bundles.
  return getOrtLibNames().some((name) => {
    const candidate = path.join(libDir, name);
    try {
      const stat = fs.statSync(candidate);
      if (!stat.isFile() || stat.size === 0) return false;
      fs.accessSync(candidate, fs.constants.R_OK);
      return true;
    } catch (_) {
      return false;
    }
  });
}

function bundledAssetsComplete(libDir = LIB_DIR) {
  return hasBundledOrtRuntime(libDir);
}

function isPathInside(parent, child) {
  const relative = path.relative(parent, child);
  return relative === '' || (!!relative && !relative.startsWith('..') && !path.isAbsolute(relative));
}

function assertSafeArchiveFileName(name) {
  if (!name || name !== path.basename(name) || name !== path.win32.basename(name) || name.includes('..')) {
    throw new Error(`Unsafe release asset name: ${name}`);
  }
  return name;
}

function isSafeArchiveMemberName(name) {
  if (!name || name.includes('\0') || path.isAbsolute(name) || path.win32.isAbsolute(name)) {
    return false;
  }
  const normalized = path.posix.normalize(name.replace(/\\/g, '/'));
  return normalized !== '..' && !normalized.startsWith('../') && !normalized.includes('/../');
}

function validateArchiveMemberNames(names) {
  for (const name of names) {
    if (!isSafeArchiveMemberName(name)) {
      throw new Error(`Unsafe archive member path: ${name}`);
    }
  }
}

function assertNoUnsafeExtractedSymlinks(rootDir) {
  const root = fs.realpathSync(rootDir);
  const stack = [root];

  while (stack.length > 0) {
    const current = stack.pop();
    const entries = fs.readdirSync(current);
    for (const entry of entries) {
      const fullPath = path.join(current, entry);
      const stat = fs.lstatSync(fullPath);
      if (stat.isSymbolicLink()) {
        const target = fs.readlinkSync(fullPath);
        if (!target || target.includes('\0')) {
          throw new Error(`Unsafe extracted symlink target: ${fullPath}`);
        }
        const resolvedTarget = path.resolve(path.dirname(fullPath), target);
        if (!isPathInside(root, resolvedTarget)) {
          throw new Error(`Unsafe extracted symlink escapes bundle: ${fullPath} -> ${target}`);
        }
        continue;
      }
      if (stat.isDirectory()) {
        stack.push(fullPath);
      }
    }
  }
}

function copyRegularFileNoFollow(src, dst, mode) {
  const noFollow = fs.constants.O_NOFOLLOW || 0;
  const srcFd = fs.openSync(src, fs.constants.O_RDONLY | noFollow);
  let dstFd = null;
  try {
    const opened = fs.fstatSync(srcFd);
    if (!opened.isFile()) {
      throw new Error(`Source is not a regular file: ${path.basename(src)}`);
    }
    dstFd = fs.openSync(dst, fs.constants.O_WRONLY | fs.constants.O_CREAT | fs.constants.O_TRUNC, mode & 0o777);
    const buffer = Buffer.allocUnsafe(1024 * 1024);
    let bytesRead;
    while ((bytesRead = fs.readSync(srcFd, buffer, 0, buffer.length, null)) > 0) {
      fs.writeSync(dstFd, buffer, 0, bytesRead);
    }
  } finally {
    if (dstFd !== null) {
      fs.closeSync(dstFd);
    }
    fs.closeSync(srcFd);
  }
}

function assertSafeSymlinkTarget(src, target) {
  if (!target || target.includes('\0') || path.isAbsolute(target) || path.win32.isAbsolute(target)) {
    throw new Error(`Unsafe symlink target for ${path.basename(src)}: ${target}`);
  }
  const srcDir = path.dirname(src);
  const resolvedTarget = path.resolve(srcDir, target);
  if (!isPathInside(srcDir, resolvedTarget)) {
    throw new Error(`Unsafe symlink target for ${path.basename(src)}: ${target}`);
  }
  return resolvedTarget;
}

/**
 * Copy a single file from `src` to `dst`, preserving symlinks and the
 * executable bit. Linux/macOS ORT bundles ship versioned symlinks like
 * `libonnxruntime.so.1 -> libonnxruntime.so.1.25.0` and the worker's
 * sibling-library discovery expects the unversioned `libonnxruntime.so`
 * entry to remain a symlink (or a real file) at the same path, so we
 * faithfully reproduce the source's file type instead of dereferencing.
 *
 * Returns a short label describing what was copied, for logging.
 */
function copyBundledEntry(src, dst) {
  const stat = fs.lstatSync(src);

  if (stat.isSymbolicLink()) {
    const target = fs.readlinkSync(src);
    const resolvedTarget = assertSafeSymlinkTarget(src, target);
    try {
      fs.symlinkSync(target, dst);
      return 'symlink';
    } catch (err) {
      // Some filesystems / Windows without dev mode reject symlinks;
      // fall back to copying the link target so the file still exists.
      fs.copyFileSync(resolvedTarget, dst);
    }
    return 'file';
  }

  fs.copyFileSync(src, dst);
  if (process.platform !== 'win32') {
    // Preserve executable bit for shared libraries on Unix.
    try {
      fs.chmodSync(dst, stat.mode);
    } catch (_) {
      // Permissions may fail on exotic filesystems; non-fatal.
    }
  }
  return 'file';
}

function copyRegularBundledFile(src, dst, label) {
  const stat = fs.lstatSync(src);
  if (stat.isSymbolicLink()) {
    throw new Error(`Unsafe ${label} entry is a symlink: ${path.basename(src)}`);
  }
  if (!stat.isFile()) {
    throw new Error(`Invalid ${label} entry is not a file: ${path.basename(src)}`);
  }

  copyRegularFileNoFollow(src, dst, stat.mode);
  if (process.platform !== 'win32') {
    try {
      fs.chmodSync(dst, stat.mode);
    } catch (_) {
      // Permissions may fail on exotic filesystems; non-fatal.
    }
  }
}

// Platform mapping
const platforms = {
  'darwin': 'macos',
  'linux': 'linux',
  'win32': 'windows'
};

// Architecture mapping
const architectures = {
  'x64': 'x86_64',
  'arm64': 'aarch64'
};

function getPlatform() {
  const platform = process.platform;
  const arch = process.arch;
  
  if (!platforms[platform]) {
    console.error(`❌ Unsupported platform: ${platform}`);
    console.error('   LeIndex supports: macOS, Linux, Windows');
    throw new Error('Unsupported platform or architecture');
  }
  
  if (!architectures[arch]) {
    console.error(`❌ Unsupported architecture: ${arch}`);
    console.error('   LeIndex supports: x64, arm64');
    throw new Error('Unsupported platform or architecture');
  }
  
  return {
    platform: platforms[platform],
    arch: architectures[arch]
  };
}

function getBinaryName() {
  return process.platform === 'win32' ? 'leindex.exe' : 'leindex';
}

function releaseLookupAbortError() {
  const error = new Error('GitHub release metadata request was aborted');
  error.name = 'AbortError';
  error.code = 'ABORT_ERR';
  return error;
}

function requestResponse(url, options = {}, signal, redirectCount = 0) {
  return new Promise((resolve, reject) => {
    if (signal?.aborted) {
      reject(releaseLookupAbortError());
      return;
    }

    const stopWatching = () => signal?.removeEventListener('abort', abort);
    const abort = () => {
      const error = releaseLookupAbortError();
      reject(error);
      if (!request.destroyed) request.destroy(error);
    };

    const request = https.get(url, options, (response) => {
      if (signal?.aborted) {
        reject(releaseLookupAbortError());
        response.destroy();
        return;
      }
      const statusCode = response.statusCode || 0;
      const isRedirect = [301, 302, 303, 307, 308].includes(statusCode);

      if (isRedirect && response.headers.location) {
        // Metadata does not need the redirect body. Closing it also disposes
        // an unfinished previous hop even if the next request finishes first.
        if (signal) {
          stopWatching();
          response.destroy();
        } else response.resume();

        if (redirectCount >= MAX_REDIRECTS) {
          const error = new Error(`Too many redirects while fetching ${url}`);
          error.code = 'DOWNLOAD';
          reject(error);
          return;
        }

        resolve(requestResponse(response.headers.location, options, signal, redirectCount + 1));
        return;
      }

      resolve(response);
    });
    request.on('error', reject);
    if (signal) {
      // On the earliest supported Node 16, native AbortSignal support stops
      // observing after the request is sent, before a server replies.
      request.once('close', () => {
        stopWatching();
        request.off('error', reject);
      });
      if (signal.aborted) abort();
      else signal.addEventListener('abort', abort, { once: true });
    }
  });
}

async function downloadFile(url, dest) {
  const response = await requestResponse(url);
  if (response.statusCode !== 200) {
    response.resume();
    throw new Error(`Download failed: HTTP ${response.statusCode}`);
  }
  const totalSize = Number.parseInt(response.headers['content-length'], 10);
  let downloadedSize = 0;
  response.on('data', (chunk) => {
    if (totalSize) {
      downloadedSize += chunk.length;
      process.stdout.write(`\r   Downloading... ${Math.round(downloadedSize / totalSize * 100)}%`);
    }
  });
  await pipeline(response, fs.createWriteStream(dest, { flags: 'wx' }));
  process.stdout.write('\n');
}

function isReleaseTransportUnavailable(code) {
  switch (code) {
    case 'EAI_AGAIN':
    case 'ENOTFOUND':
    case 'ECONNABORTED':
    case 'ECONNREFUSED':
    case 'ECONNRESET':
    case 'EHOSTUNREACH':
    case 'ENETDOWN':
    case 'ENETUNREACH':
    case 'ETIMEDOUT':
    case 'ERR_STREAM_PREMATURE_CLOSE':
      return true;
    default:
      return false;
  }
}

function isGitHubSecondaryRateLimit(body) {
  try {
    const message = JSON.parse(body)?.message;
    const notice = 'You have exceeded a secondary rate limit.';
    const retryNotice = `${notice} Please wait a few minutes before you try again.`;
    if (message === notice || message === retryNotice) return true;
    // GitHub REST may append a support request ID. Do not match arbitrary suffixes.
    return typeof message === 'string' && message.startsWith(`${retryNotice} `)
      && /^If you reach out to GitHub Support for help, please include the request ID (?:[0-9A-F]+:){3,4}[0-9A-F]+\.$/
        .test(message.slice(retryNotice.length + 1));
  } catch (_) {
    return false;
  }
}

function githubApiFailure(response, body = '') {
  const status = response.statusCode;
  const error = new Error(`GitHub API request failed: HTTP ${status}`);
  error.code = 'GITHUB_API';
  error.statusCode = status;
  const exhausted = response.headers['x-ratelimit-remaining'] === '0';
  const retryAfter = /^\d+$/.test(response.headers['retry-after'] ?? '');
  error.releaseLookupUnavailable = status === 429 || (status >= 500 && status < 600)
    || (status === 403 && (exhausted || retryAfter || isGitHubSecondaryRateLimit(body)));
  return error;
}

function releaseMetadataSizeFailure(response) {
  const maxMiB = MAX_RELEASE_METADATA_BYTES / (1024 * 1024);
  const error = new Error(`GitHub release metadata (HTTP ${response.statusCode}) exceeds the ${maxMiB} MiB response limit`);
  error.code = 'GITHUB_METADATA_SIZE';
  return error;
}

function readReleaseResponse(response) {
  const declared = response.headers['content-length'];
  if (typeof declared === 'string' && /^\d+$/.test(declared) && Number(declared) > MAX_RELEASE_METADATA_BYTES) {
    response.destroy();
    throw releaseMetadataSizeFailure(response);
  }

  return new Promise((resolve, reject) => {
    const decoder = new StringDecoder('utf8');
    let body = '';
    let size = 0;
    const cleanup = () => {
      response.off('data', onData);
      response.off('end', onEnd);
      response.off('error', onError);
      response.off('close', onClose);
    };
    const onData = (chunk) => {
      const bytes = Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk);
      size += bytes.length;
      if (size > MAX_RELEASE_METADATA_BYTES) {
        onError(releaseMetadataSizeFailure(response));
        response.destroy();
        return;
      }
      body += decoder.write(bytes);
    };
    const onEnd = () => { cleanup(); resolve(body + decoder.end()); };
    const onError = (error) => { cleanup(); reject(error); };
    const onClose = () => {
      const error = new Error('GitHub release metadata response closed before it finished');
      error.code = 'ERR_STREAM_PREMATURE_CLOSE';
      onError(error);
    };
    response.once('end', onEnd);
    response.once('error', onError);
    response.once('close', onClose);
    response.on('data', onData);
  });
}

async function fetchJson(url) {
  const controller = new AbortController();
  const options = {
    headers: {
      'User-Agent': '@leindex/mcp installer',
      'Accept': 'application/vnd.github+json'
    }
  };
  let response;
  let timer;
  const deadline = new Promise((_, reject) => {
    timer = setTimeout(() => {
      // A known non-OK status is still authoritative, even if its body stalled.
      const error = response?.statusCode && response.statusCode !== 200
        ? githubApiFailure(response)
        : Object.assign(new Error('GitHub release metadata lookup timed out'), {
          code: 'ETIMEDOUT',
          releaseLookupUnavailable: true,
        });
      reject(error);
      controller.abort();
      response?.destroy();
    }, RELEASE_LOOKUP_TIMEOUT_MS);
  });

  async function lookup() {
    try {
      response = await requestResponse(url, options, controller.signal);
    } catch (error) {
      if (isReleaseTransportUnavailable(error.code)) error.releaseLookupUnavailable = true;
      throw error;
    }
    if (controller.signal.aborted) {
      response.destroy();
      return;
    }

    let body;
    try {
      body = await readReleaseResponse(response);
    } catch (error) {
      if (error.code === 'GITHUB_METADATA_SIZE') throw error;
      // Headers remain authoritative; an incomplete body cannot add a diagnostic.
      if (response.statusCode && response.statusCode !== 200) throw githubApiFailure(response);
      if (response.statusCode === 200 && isReleaseTransportUnavailable(error.code)) {
        error.releaseLookupUnavailable = true;
      }
      error.code = 'GITHUB_API';
      throw error;
    }
    if (controller.signal.aborted) return;
    if (response.statusCode !== 200) throw githubApiFailure(response, body);
    try {
      return JSON.parse(body);
    } catch (error) {
      error.code = 'GITHUB_API';
      throw error;
    }
  }

  try {
    return await Promise.race([lookup(), deadline]);
  } finally {
    clearTimeout(timer);
  }
}

async function downloadText(url) {
  const response = await requestResponse(url);
  return new Promise((resolve, reject) => {
      if (response.statusCode !== 200) {
        const error = new Error(`Download failed: HTTP ${response.statusCode}`);
        error.code = 'CHECKSUM_DOWNLOAD';
        reject(error);
        return;
      }

      let body = '';
      response.on('data', (chunk) => {
        body += chunk.toString();
      });
      response.on('end', () => resolve(body));
      response.on('error', (error) => {
      error.code = 'CHECKSUM_DOWNLOAD';
      reject(error);
      });
  });
}

function getRequestedRelease() {
  return parseReleaseVersion(process.env.LEINDEX_BINARY_VERSION || process.env.LEINDEX_BINARY_CHANNEL || DEFAULT_RELEASE_SELECTOR);
}

/**
 * Legacy asset name for backward compatibility with pre-bundle releases.
 * Returns the bare binary asset name (e.g. leindex-1.8.1-linux-x86_64).
 */
function getAssetName(version, platform, arch) {
  const ext = platform === 'windows' ? '.exe' : '';
  return `leindex-${version}-${platform}-${arch}${ext}`;
}

/**
 * Bundle archive asset name for the worker-bundle release format.
 * Returns the tar.gz or zip archive name (e.g. leindex-1.8.1-linux-x86_64.tar.gz).
 */
function getBundleAssetName(version, platform, arch) {
  if (platform === 'windows') {
    return `leindex-${version}-${platform}-${arch}.zip`;
  }
  return `leindex-${version}-${platform}-${arch}.tar.gz`;
}

function parseReleaseVersion(tagName) {
  return tagName.replace(/^v/, '');
}

async function resolveReleaseConfig(platform, arch, requestedRelease = getRequestedRelease()) {
  const endpoint = requestedRelease === 'latest'
    ? `${GITHUB_API_BASE}/releases/latest`
    : `${GITHUB_API_BASE}/releases/tags/${encodeURIComponent(`v${requestedRelease}`)}`;
  let release;

  try {
    release = await fetchJson(endpoint);
  } catch (error) {
    if (error.code === 'GITHUB_API' && error.statusCode === 404) {
      const notFoundError = new Error(
        requestedRelease === 'latest'
          ? 'No GitHub release is published yet for the latest channel'
          : `GitHub release v${requestedRelease} was not found`
      );
      notFoundError.code = 'GITHUB_RELEASE';
      throw notFoundError;
    }

    throw error;
  }

  const tag = release.tag_name;
  const version = parseReleaseVersion(tag);
  if (requestedRelease !== DEFAULT_RELEASE_SELECTOR && version !== requestedRelease) {
    throw new Error(`GitHub returned release ${version}, expected ${requestedRelease}`);
  }
  const checksumAsset = release.assets.find((asset) => asset.name === 'SHA256SUMS');

  if (!checksumAsset) {
    const error = new Error('Release checksum asset SHA256SUMS not found');
    error.code = 'INTEGRITY';
    throw error;
  }

  // Try the bundle archive first (worker-bundle format)
  const bundleAssetName = getBundleAssetName(version, platform, arch);
  const bundleAsset = release.assets.find((asset) => asset.name === bundleAssetName);

  if (bundleAsset) {
    return {
      selector: requestedRelease,
      source: requestedRelease === 'latest' ? 'github-latest' : 'github-versioned',
      version,
      tag,
      assetName: bundleAssetName,
      bundleUrl: bundleAsset.browser_download_url,
      checksumUrl: checksumAsset.browser_download_url,
      isBundle: true
    };
  }

  // Fall back to legacy bare binary format
  const legacyAssetName = getAssetName(version, platform, arch);
  const legacyAsset = release.assets.find((asset) => asset.name === legacyAssetName);

  if (!legacyAsset) {
    const error = new Error(`Release asset not found: ${bundleAssetName} (tried legacy ${legacyAssetName} too)`);
    error.code = 'RELEASE_ASSET';
    error.releaseVersion = version;
    throw error;
  }

  return {
    selector: requestedRelease,
    source: requestedRelease === 'latest' ? 'github-latest' : 'github-versioned',
    version,
    tag,
    assetName: legacyAssetName,
    binaryUrl: legacyAsset.browser_download_url,
    checksumUrl: checksumAsset.browser_download_url,
    isBundle: false
  };
}

function isExpectedReleaseAssetUrl(raw, tag, assetName) {
  try {
    const url = new URL(raw);
    const parts = url.pathname.split('/').map(decodeURIComponent);
    return url.origin === 'https://github.com' && !url.username && !url.password
      && parts.length === 7 && parts[1].toLowerCase() === 'scooter-lacroix'
      && parts[2].toLowerCase() === 'leindex' && parts[3] === 'releases' && parts[4] === 'download'
      && parts[5] === tag && parts[6] === assetName;
  } catch (_) {
    return false;
  }
}

function parseExpectedChecksum(checksumText, assetName) {
  const line = checksumText
    .split(/\r?\n/)
    .map((entry) => entry.trim())
    .find((entry) => entry.endsWith(` ${assetName}`) || entry.endsWith(` *${assetName}`));

  if (!line) {
    const error = new Error(`Checksum entry not found for ${assetName}`);
    error.code = 'INTEGRITY';
    throw error;
  }

  const checksum = line.split(/\s+/)[0];
  if (!/^[a-f0-9]{64}$/i.test(checksum)) {
    const error = new Error(`Invalid checksum format for ${assetName}`);
    error.code = 'INTEGRITY';
    throw error;
  }

  return checksum.toLowerCase();
}

function computeFileSha256(filePath) {
  const hash = crypto.createHash('sha256');
  hash.update(fs.readFileSync(filePath));
  return hash.digest('hex');
}

function verifyChecksum(filePath, expectedChecksum) {
  const actualChecksum = computeFileSha256(filePath);
  if (actualChecksum !== expectedChecksum) {
    const error = new Error(`Checksum mismatch for ${path.basename(filePath)}`);
    error.code = 'INTEGRITY';
    throw error;
  }
}

/**
 * List and check the members before extracting with system tar.
 * Places bundle contents in a temporary extraction directory for validation.
 */
function extractTarGz(archivePath, destDir) {
  const members = execFileSync('tar', ['tzf', archivePath], { encoding: 'utf8' })
    .split(/\r?\n/)
    .filter(Boolean);
  validateArchiveMemberNames(members);
  execFileSync('tar', ['xzf', archivePath, '-C', destDir], { stdio: 'pipe' });
  assertNoUnsafeExtractedSymlinks(destDir);
}

/**
 * Extract a zip bundle using PowerShell (Windows) or unzip.
 */
function extractZip(archivePath, destDir) {
  if (process.platform === 'win32') {
    const members = execFileSync('powershell', [
      '-NoProfile',
      '-Command',
      'Add-Type -AssemblyName System.IO.Compression.FileSystem; [System.IO.Compression.ZipFile]::OpenRead($args[0]).Entries | ForEach-Object { $_.FullName }',
      archivePath
    ], { encoding: 'utf8' })
      .split(/\r?\n/)
      .filter(Boolean);
    validateArchiveMemberNames(members);
    execFileSync('powershell', [
      '-NoProfile',
      '-Command',
      'Expand-Archive -LiteralPath $args[0] -DestinationPath $args[1] -Force',
      archivePath,
      destDir
    ], { stdio: 'pipe' });
    assertNoUnsafeExtractedSymlinks(destDir);
  } else {
    const members = execFileSync('unzip', ['-Z', '-1', archivePath], { encoding: 'utf8' })
      .split(/\r?\n/)
      .filter(Boolean);
    validateArchiveMemberNames(members);
    execFileSync('unzip', ['-o', archivePath, '-d', destDir], { stdio: 'pipe' });
    assertNoUnsafeExtractedSymlinks(destDir);
  }
}

// Use the package filesystem so commits and restorations are renames.
async function withInstallStaging(action) {
  const staging = fs.mkdtempSync(path.join(__dirname, '.leindex-install-'));
  let retain = false;
  try {
    return await action(staging);
  } catch (error) {
    retain = error.code === 'INSTALL_ROLLBACK';
    throw error;
  } finally {
    if (!retain) {
      try {
        fs.rmSync(staging, { recursive: true, force: true });
      } catch (error) {
        console.error(`   ⚠ Could not clean installer staging: ${error.message}`);
      }
    }
  }
}

function destinationExists(destination) {
  try {
    fs.lstatSync(destination); // Include dangling links.
    return true;
  } catch (error) {
    if (error.code === 'ENOENT') return false;
    throw error;
  }
}

// Called with the postinstall lock held. This restores an interrupted series
// of synchronous renames on a caught failure, not after a process/power loss.
function publishInstall(staging, updates) {
  const changes = [];
  try {
    for (const [source, destination] of updates) {
      const entry = {
        destination,
        backup: path.join(staging, `backup-${changes.length}`),
        saved: false,
        published: false,
      };
      changes.push(entry);
      if (destinationExists(destination)) {
        fs.renameSync(destination, entry.backup);
        entry.saved = true;
      }
      if (source !== null) {
        fs.renameSync(source, destination);
        entry.published = true;
      }
    }
  } catch (error) {
    const failures = [];
    const retainedBackups = [];
    for (const entry of changes.reverse()) {
      try {
        if (entry.published) fs.rmSync(entry.destination, { recursive: true, force: true });
        if (entry.saved) fs.renameSync(entry.backup, entry.destination);
      } catch (restoreError) {
        failures.push(`${entry.destination}: ${restoreError.message}`);
        if (entry.saved) {
          retainedBackups.push(`${JSON.stringify(entry.backup)} -> ${JSON.stringify(entry.destination)}`);
        }
      }
    }
    if (failures.length) {
      const backups = retainedBackups.length
        ? `\n   Previous installation backups (retained copy -> original path):\n   ${retainedBackups.join('\n   ')}`
        : '';
      const rollbackError = new Error(
        `Publish failed: ${error.message}; rollback could not finish: ${failures.join('; ')}. `
        + `Staging retained at ${JSON.stringify(staging)}. Keep this directory until installation recovery is complete.${backups}`
      );
      rollbackError.code = 'INSTALL_ROLLBACK';
      throw rollbackError;
    }
    throw error;
  }
}

function readBinaryVersion(binary) {
  // The CLI normally runs its onboarding hook even on --version.
  return execFileSync(binary, ['--version'], {
    encoding: 'utf8',
    env: { ...process.env, LEINDEX_SKIP_POST_INSTALL_HOOK: '1' },
  }).trim();
}

function verifyBinaryVersion(binary, expectedVersion) {
  const output = readBinaryVersion(binary);
  if (output !== `leindex ${expectedVersion}`) {
    throw new Error(`Executable version mismatch: expected ${expectedVersion}, got ${output}`);
  }
  return output;
}

async function prepareReleaseAsset(url, release, destination) {
  await downloadFile(url, destination);
  const checksumText = await downloadText(release.checksumUrl);
  verifyChecksum(destination, parseExpectedChecksum(checksumText, release.assetName));
}

function stageExecutable(source, destination, label) {
  copyRegularBundledFile(source, destination, label);
  if (process.platform !== 'win32') fs.chmodSync(destination, 0o755);
}

/**
 * Prepare and verify package-shaped bin/ and lib/ under staging before
 * touching the live installation. Keep wrapper scripts out of the updates.
 */
async function installFromBundle(release) {
  await withInstallStaging(async (staging) => {
    const asset = assertSafeArchiveFileName(release.assetName);
    const archive = path.join(staging, asset);
    const extracted = path.join(staging, 'extracted');
    fs.mkdirSync(extracted);
    console.log(`   Downloading bundle from: ${release.bundleUrl}\n`);
    await prepareReleaseAsset(release.bundleUrl, release, archive);
    console.log('   ✓ Bundle checksum verified');

    if (asset.endsWith('.zip')) extractZip(archive, extracted);
    else extractTarGz(archive, extracted);

    const name = fs.readdirSync(extracted).find((entry) =>
      entry.startsWith('leindex-') && fs.lstatSync(path.join(extracted, entry)).isDirectory()
    );
    if (!name) throw new Error('Bundle archive did not contain expected directory');
    const bundle = path.join(extracted, name);
    const stageBin = path.join(staging, 'bin');
    const stageLib = path.join(staging, 'lib');
    fs.mkdirSync(stageBin);
    fs.mkdirSync(stageLib);
    const binaryName = getBinaryName();
    const binary = path.join(stageBin, binaryName);
    stageExecutable(path.join(bundle, 'bin', binaryName), binary, 'binary');

    const updates = [[stageLib, LIB_DIR]];
    const srcDaemon = path.join(bundle, 'bin', 'leindexd');
    if (process.platform !== 'win32') {
      if (!destinationExists(srcDaemon)) throw new Error('Unix release bundle is missing bin/leindexd');
      const daemon = path.join(stageBin, 'leindexd');
      stageExecutable(srcDaemon, daemon, 'daemon binary');
      if (!hasUsableDaemon(daemon)) throw new Error('Unix release bundle did not provide a usable bin/leindexd');
      updates.push([daemon, path.join(BIN_DIR, 'leindexd')]);
    }

    const srcLib = path.join(bundle, 'lib');
    for (const file of fs.readdirSync(srcLib).filter(isOrtBundleLibraryName)) {
      copyBundledEntry(path.join(srcLib, file), path.join(stageLib, file));
    }
    // Check final targets, not only file names: versioned library symlinks
    // can be present even if the archive omitted their target.
    if (!hasBundledOrtRuntime(stageLib)) throw new Error('Bundle lib/ did not contain a usable ORT runtime library');

    const version = verifyBinaryVersion(binary, release.version);
    updates.push([binary, path.join(BIN_DIR, binaryName)]);
    publishInstall(staging, updates);
    console.log(`   ✓ LeIndex installed from ${release.source}: ${version}`);
    console.log('\n📦 Installation complete!');
    console.log('   Bundle includes: main binary, ONNX worker, and ONNX Runtime libraries.');
    console.log('   Run npm run setup to provision the Qwen3 model and select a provider.');
    console.log('   Add this package to your MCP configuration to use LeIndex.');
  });
}

/** Legacy install from bare binary (pre-bundle releases). */
async function installFromBinary(release) {
  await withInstallStaging(async (staging) => {
    const binaryName = getBinaryName();
    const binary = path.join(staging, binaryName);
    console.log(`   Downloading from: ${release.binaryUrl}\n`);
    await prepareReleaseAsset(release.binaryUrl, release, binary);
    if (process.platform !== 'win32') fs.chmodSync(binary, 0o755);
    const version = verifyBinaryVersion(binary, release.version);
    // A bare release did not ship either asset. Quarantine any previously
    // bundled runtime and daemon rather than running them with another
    // version of the main binary. A caught failure restores both.
    const updates = [[null, LIB_DIR]];
    if (process.platform !== 'win32') updates.push([null, path.join(BIN_DIR, 'leindexd')]);
    updates.push([binary, path.join(BIN_DIR, binaryName)]);
    publishInstall(staging, updates);
    console.log(`   ✓ LeIndex installed from ${release.source}: ${version}`);
    console.log('\n📦 Installation complete (legacy format; no bundled daemon or ORT).');
    console.log('   Add this package to your MCP configuration to use LeIndex.');
  });
}

function parseLeindexVersion(output) {
  const match = String(output).match(/^leindex ([0-9]+\.[0-9]+\.[0-9]+(?:[-+][0-9A-Za-z.+-]+)?)$/);
  return match ? match[1] : null;
}

function existingBinaryMatchesVersion(binaryPath, expectedVersion) {
  try {
    const output = readBinaryVersion(binaryPath);
    const version = parseLeindexVersion(output);
    return {
      ok: version === expectedVersion,
      version,
      output,
    };
  } catch (error) {
    return {
      ok: false,
      version: null,
      output: error.message,
    };
  }
}

async function install() {
  // Non-recursive mkdir is atomic between cooperating postinstalls. Do not
  // infer stale ownership from a PID or age, or remove an unknown lock.
  const recovery = 'Confirm no installer is running and recover any retained staging backups before removing the empty lock directory and retrying.';
  try {
    fs.mkdirSync(LOCK_DIR);
  } catch (error) {
    if (error.code !== 'EEXIST') throw error;
    throw new Error(`LeIndex install lock exists at ${LOCK_DIR}. ${recovery}`);
  }

  let retain = false;
  try {
    await installLocked();
  } catch (error) {
    retain = error.code === 'INSTALL_ROLLBACK';
    if (retain) console.error(`Install lock retained at ${LOCK_DIR}. ${recovery}`);
    throw error;
  } finally {
    if (!retain) {
      try {
        fs.rmdirSync(LOCK_DIR);
      } catch (error) {
        console.error(`Failed to release install lock at ${LOCK_DIR}: ${error.message}. ${recovery}`);
        process.exitCode = 1;
      }
    }
  }
}

function hasUsableDaemon(daemonPath) {
  try {
    const stat = fs.lstatSync(daemonPath);
    if (!stat.isFile() || stat.size === 0) return false;
    fs.accessSync(daemonPath, fs.constants.X_OK);
    return true;
  } catch (_) {
    return false;
  }
}

function logExistingInstallation(existing, needsDaemon) {
  console.log(`   ✓ LeIndex already installed: ${existing.output}`);
  console.log('   ✓ Bundled ORT runtime assets present');
  if (needsDaemon) console.log('   ✓ Daemon binary present');
  console.log('\n📦 Installation complete!');
  console.log('   Add this package to your MCP configuration to use LeIndex.');
}

async function installLocked() {
  console.log('🔧 LeIndex MCP Installer');
  console.log(`   Wrapper version: ${pkg.version}`);
  const { platform, arch } = getPlatform();
  console.log(`   Platform: ${platform} (${arch})`);
  const selector = getRequestedRelease();
  const explicitlySelected = Boolean(process.env.LEINDEX_BINARY_VERSION || process.env.LEINDEX_BINARY_CHANNEL);
  console.log(`   Binary selector: ${selector}\n`);
  
  // Ensure bin directory exists
  if (!fs.existsSync(BIN_DIR)) {
    fs.mkdirSync(BIN_DIR, { recursive: true });
  }
  
  const binaryName = getBinaryName();
  const binaryPath = path.join(BIN_DIR, binaryName);

  // Check if already installed. The worker is not a separate file anymore
  // (single binary since 2026-08-20): `binaryPath` IS the worker, so the
  // reinstall triggers are a stale/unreadable binary, missing assets, or —
  // on Unix — a missing daemon sibling (an install that predates the daemon
  // otherwise reports "complete" while every `leindex mcp` session runs its
  // own inline server with no diagnostic anywhere).
  const daemonPath = path.join(BIN_DIR, 'leindexd');
  const needsDaemon = process.platform !== 'win32';
  const hadBinary = destinationExists(binaryPath);
  let resolved = null;
  let completeAlternate = null;
  if (hadBinary) {
    // Leave the ordinary complete postinstall offline. An explicit latest
    // request, unlike the default fallback, asks to resolve the current tag.
    if (explicitlySelected && selector === DEFAULT_RELEASE_SELECTOR) {
      resolved = await resolveReleaseConfig(platform, arch, selector);
    }
    const expectedVersion = resolved?.version ?? (selector === DEFAULT_RELEASE_SELECTOR ? pkg.version : selector);
    const existing = existingBinaryMatchesVersion(binaryPath, expectedVersion);

    const hasAssets = bundledAssetsComplete();
    const hasDaemon = !needsDaemon || hasUsableDaemon(daemonPath);

    // Resolution shared between the repair guard below and the install at
    // the bottom: one GitHub round-trip for the repair path, and one
    // authoritative answer for both decisions. Null when the guard never
    // ran (fresh install, or the binary needed replacing outright) — the
    // install then resolves for itself, and the fast path pays no resolve.
    let resolveFailed = false;

    const complete = hasAssets && hasDaemon;
    if (existing.ok && complete) {
      logExistingInstallation(existing, needsDaemon);
      return;
    }

    if (!existing.ok) {
      // A prior default install may have selected GitHub's latest bundle
      // rather than the wrapper version. Compare with the resolved release
      // below before replacing a complete installation.
      if (!explicitlySelected && existing.version && complete) {
        completeAlternate = existing;
      } else {
        console.log(
          `   ⚠ Existing LeIndex binary is stale or unreadable: ${existing.version || existing.output}`
        );
        console.log(`   Reinstalling binary for version ${expectedVersion}...`);
      }
    } else {
      // A legacy release cannot restore a missing daemon or runtime.
      const gap = !hasAssets
        ? 'Bundled ORT runtime assets missing'
        : 'Daemon binary (leindexd) missing or not executable';
      try {
        resolved ??= await resolveReleaseConfig(platform, arch, selector);
      } catch (error) {
        if (error.code === 'GITHUB_METADATA_SIZE') throw error;
        resolveFailed = true;
      }

      if (resolved && !resolved.isBundle) {
        console.log(
          `   ⚠ ${gap}, but resolved release ${resolved.version} is the legacy bare-binary format and carries neither leindexd nor the ORT bundle.`
        );
        console.log('   Keeping the installed binary; reinstalling would recreate the same state.');
        console.log('   Sessions run inline (no shared daemon) until a bundle-format release is installed.');
        return;
      }

      // Release resolution failed (offline, rate limit): leave the working
      // binary in place and report, rather than gambling it on the cargo
      // fallback below.
      if (resolveFailed) {
        console.log(`   ⚠ ${gap}, and no release could be resolved to repair it (${selector}).`);
        console.log('   Keeping the installed binary; fix connectivity or set LEINDEX_BINARY_VERSION and rerun.');
        return;
      }

      console.log(`   ⚠ ${gap}; reinstalling release bundle...`);
    }

  }
  
  try {
    // On the repair path this is the resolution the guard already fetched;
    // a fresh resolve happens only when the guard never ran.
    const release = resolved ??= await resolveReleaseConfig(platform, arch, selector);
    console.log(`   Resolved version: ${release.version} (${release.isBundle ? 'bundle' : 'legacy binary'})`);
    if (completeAlternate?.version === release.version) {
      const artifactUrl = release.isBundle ? release.bundleUrl : release.binaryUrl;
      if (!isExpectedReleaseAssetUrl(artifactUrl, release.tag, release.assetName)
          || !isExpectedReleaseAssetUrl(release.checksumUrl, release.tag, 'SHA256SUMS')) {
        throw new Error('GitHub release metadata does not identify the expected release assets');
      }
      // A same-version legacy binary offers no improvement over the complete bundle.
      logExistingInstallation(completeAlternate, needsDaemon);
      return;
    }

    if (release.isBundle) {
      await installFromBundle(release);
    } else {
      await installFromBinary(release);
    }
    
  } catch (error) {
    if (error.code === 'INTEGRITY') {
      console.error(`\n❌ Installation failed integrity verification: ${error.message}`);
      console.error('\n   Refusing to execute an unverified binary.');
      process.exitCode = 1;
      return;
    }

    // Defer an implicit update only if metadata was temporarily unavailable.
    // Once a release resolves, failures fetching or validating its assets still fail.
    if (completeAlternate && !resolved && error.releaseLookupUnavailable === true) {
      console.warn(`   ⚠ Could not verify the latest GitHub release: ${error.message}`);
      console.log(`   Keeping complete LeIndex ${completeAlternate.version}; no update applied.`);
      return;
    }

    // Keep a working package intact on replacement failure. Only a fresh
    // package without its main binary takes the existing Cargo fallback.
    if (hadBinary || error.code === 'INSTALL_ROLLBACK' || error.code === 'GITHUB_METADATA_SIZE') throw error;
    // An explicit latest must identify the exact tag before we can use Cargo.
    // A missing platform asset still leaves a known release tag; a failed lookup does not.
    const releaseVersion = resolved?.version
      ?? (error.code === 'RELEASE_ASSET' ? error.releaseVersion : undefined);
    const selectedVersion = selector === DEFAULT_RELEASE_SELECTOR ? releaseVersion : selector;
    if (explicitlySelected && selectedVersion !== pkg.version) {
      const selection = releaseVersion && selector === DEFAULT_RELEASE_SELECTOR
        ? `${selector} (resolved to ${releaseVersion})` : selector;
      throw new Error(`Could not install requested release ${selection}; Cargo fallback would install package version ${pkg.version}: ${error.message}`);
    }

    console.error(`\n❌ Download failed: ${error.message}`);
    console.error('\n   Falling back to cargo because the GitHub release could not be resolved or downloaded.');
    console.error('\n   Attempting fallback to cargo install...');
    
    try {
      // One published crate (leindex) ships BOTH binaries: `cargo install
      // leindex --features onnx` installs the single `leindex` binary
      // (VAL-CARGO-005). The retired leindex-embed subcrate is gone, so
      // there is no separate worker crate to install — a second
      // `cargo install leindex-embed` would now fail.
      await withInstallStaging(async (staging) => {
        // Cargo may reuse its download cache, but must not replace executables
        // in the user's normal installation before validation or rollback.
        const cargoRoot = path.join(staging, 'cargo-root');
        execFileSync('cargo', ['install', 'leindex', '--version', `=${pkg.version}`, '--root', cargoRoot, '--features', 'onnx'], { stdio: 'inherit' });
        const cargoBin = path.join(cargoRoot, 'bin');
        const binary = path.join(staging, binaryName);
        fs.copyFileSync(path.join(cargoBin, binaryName), binary);
        if (process.platform !== 'win32') fs.chmodSync(binary, 0o755);
        const updates = [];
        const cargoDaemon = path.join(cargoBin, 'leindexd');
        if (needsDaemon) {
          if (!fs.existsSync(cargoDaemon)) throw new Error('Exact Cargo install did not provide leindexd');
          const daemon = path.join(staging, 'leindexd');
          fs.copyFileSync(cargoDaemon, daemon);
          fs.chmodSync(daemon, 0o755);
          if (!hasUsableDaemon(daemon)) throw new Error('Exact Cargo install provided an unusable leindexd');
          updates.push([daemon, daemonPath]);
        }
        verifyBinaryVersion(binary, pkg.version);
        updates.push([binary, binaryPath]);
        publishInstall(staging, updates);
        console.log('   ✓ Cargo binary linked to the package directory');
      });
    } catch (cargoError) {
      if (cargoError.code === 'INSTALL_ROLLBACK') throw cargoError;
      console.error(`\n❌ Installation failed: ${cargoError.message}`);
      console.error('\n   Please install manually:');
      console.error(`   1. cargo install leindex --version =${pkg.version} --force --features onnx`);
      console.error('   2. Or build from source: git clone + cargo build --release');
      console.error('   3. Or wait for GitHub release and reinstall this package');
      process.exitCode = 1;
    }
  }
}

/**
 * Static guard against resurrecting the retired leindex-embed subcrate.
 *
 * One published crate (leindex) ships BOTH binaries; the separate
 * `leindex-embed` crate was deleted. These active command/package forms
 * would now fail or pull a non-existent crate, so any of them appearing
 * in THIS installer is a regression:
 *
 *   - `cargo install leindex-embed`        (subcrate crate name; gone)
 *   - `-p leindex-embed`                    (package selector; gone)
 *   - `leindex-embed/onnx`                  (package/feature ref; gone)
 *
 * Executable-NAME references are still valid and intentionally allowed:
 *   - `--bin leindex-embed`                 (cargo binary selector)
 *   - prose like "leindex-embed binary" or "the leindex-embed worker"
 *
 * Returns an array of offending line descriptors (empty when clean).
 * `runRetiredSubcrateGuard(file)` throws on the first offender.
 */
function findRetiredSubcrateInstallCommands(sourceText) {
  const offenders = [];
  const lines = String(sourceText).split(/\r?\n/);
  lines.forEach((line, idx) => {
    const trimmed = line.trim();
    // Skip comments and the guard's own documentation/regex.
    if (trimmed.startsWith('//') || trimmed.startsWith('*') || trimmed.startsWith('/*')) {
      return;
    }
    // Active command/package forms (whole-word-ish matches). `-p` and `-` are
    // non-word characters, so use (?:^|\s) rather than \b before them.
    const isActiveForm =
      /(?:^|\s)cargo\s+install\s+leindex-embed\b/.test(line) ||
      /(?:^|\s)-p\s+leindex-embed\b/.test(line) ||
      /\bleindex-embed\/onnx\b/.test(line);
    if (isActiveForm) {
      offenders.push({ line: idx + 1, text: line });
    }
  });
  return offenders;
}

function runRetiredSubcrateGuard(filePath) {
  const src = fs.readFileSync(filePath, 'utf8');
  const offenders = findRetiredSubcrateInstallCommands(src);
  if (offenders.length > 0) {
    const details = offenders
      .map((o) => `  ${filePath}:${o.line}: ${o.text.trim()}`)
      .join('\n');
    throw new Error(
      `install.js resurrected a retired leindex-embed subcrate install/publish form ` +
        `(one crate ships both binaries now). Offending lines:\n${details}`
    );
  }
}

module.exports = {
  BIN_DIR,
  LIB_DIR,
  computeFileSha256,
  copyBundledEntry,
  copyRegularBundledFile,
  copyRegularFileNoFollow,
  findRetiredSubcrateInstallCommands,
  runRetiredSubcrateGuard,
  getAssetName,
  getBundleAssetName,
  getOrtLibNames,
  getRequestedRelease,
  hasBundledOrtRuntime,
  bundledAssetsComplete,
  assertNoUnsafeExtractedSymlinks,
  assertSafeArchiveFileName,
  assertSafeSymlinkTarget,
  isSafeArchiveMemberName,
  isOrtBundleLibraryName,
  isOrtRuntimeLibraryName,
  parseExpectedChecksum,
  parseReleaseVersion,
  resolveReleaseConfig,
  verifyChecksum
};

if (require.main === module) {
  // `node install.js --self-check` runs the static retired-subcrate guard
  // against this file and exits non-zero on a regression. Used by CI / the
  // npm test suite to keep the one-crate install layout intact.
  if (process.argv.includes('--self-check')) {
    try {
      runRetiredSubcrateGuard(__filename);
      console.log('✓ install.js self-check: no retired leindex-embed install forms');
      process.exit(0);
    } catch (err) {
      console.error('❌ ' + err.message);
      process.exit(1);
    }
  }
  install().catch((err) => {
    console.error('❌ Installation error:', err);
    process.exitCode = 1;
  });
}
