#!/usr/bin/env node
'use strict';

// The npm resolver gets its exact native dependency from node_modules. A user
// may explicitly supply a separately installed LeIndex via LEINDEX_BINARY_PATH.
const { execFileSync, spawn } = require('child_process');
const path = require('path');
const { resolveRuntime, runtimeEnvironment, optionalPath } = require('./native-runtime.js');

function getBinaryPath() {
  return resolveRuntime().binary;
}

function getWorkerBinaryPath() {
  // The worker is integrated into the main LeIndex executable.
  return optionalPath('binary');
}

function getLibPath() {
  return optionalPath('lib');
}

function exec(args = []) {
  const runtime = resolveRuntime();
  return execFileSync(runtime.binary, args, { encoding: 'utf8', env: runtimeEnvironment(runtime) });
}

function startMcpServer() {
  const runtime = resolveRuntime();
  return spawn(runtime.binary, ['mcp', '--stdio'], {
    stdio: ['pipe', 'pipe', 'pipe'],
    env: runtimeEnvironment(runtime),
  });
}

function getVersion() {
  return exec(['--version']).trim();
}

module.exports = {
  getBinaryPath,
  getWorkerBinaryPath,
  getLibPath,
  exec,
  startMcpServer,
  getVersion
};

// Report exactly the wrapper and native installation in use.
if (require.main === module) {
  try {
    const runtime = resolveRuntime();
    console.log('LeIndex MCP npm package:', require('./package.json').version);
    console.log('Native version:', execFileSync(runtime.binary, ['--version'],
      { encoding: 'utf8', env: runtimeEnvironment(runtime) }).trim());
    console.log('Binary:', runtime.binary);
    if (runtime.daemon) console.log('Daemon:', runtime.daemon);
    if (runtime.lib) console.log('Libraries:', runtime.lib);
    console.log('MCP entry point:', path.join(__dirname, 'bin', 'mcp-wrapper.js'));
  } catch (err) {
    console.error(err.message);
    process.exitCode = 1;
  }
}
