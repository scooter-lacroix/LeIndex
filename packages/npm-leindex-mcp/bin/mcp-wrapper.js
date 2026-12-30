#!/usr/bin/env node
'use strict';

// MCP stdio remains the only bin entry; diagnostics never use stdout.
const { spawn } = require('child_process');
const { resolveRuntime, runtimeEnvironment } = require('../native-runtime.js');

let runtime;
try {
  runtime = resolveRuntime();
} catch (err) {
  console.error(err.message);
  process.exit(1);
}

// Launch LeIndex in MCP mode
const leindex = spawn(runtime.binary, ['mcp', '--stdio'], {
  stdio: ['pipe', 'pipe', 'pipe'],
  env: runtimeEnvironment(runtime)
});

// Forward stdin to LeIndex
process.stdin.pipe(leindex.stdin);

// Forward LeIndex stdout to process stdout
leindex.stdout.pipe(process.stdout);

// Handle stderr (log but don't forward to avoid protocol corruption)
leindex.stderr.on('data', (data) => {
  // Write to stderr of the wrapper process
  process.stderr.write(data);
});

// Handle process exit
leindex.on('exit', (code) => {
  process.exit(code === null ? 1 : code);
});

leindex.on('error', (err) => {
  console.error('❌ Failed to start LeIndex:', err.message);
  process.exit(1);
});

// Handle wrapper process signals
process.on('SIGINT', () => {
  leindex.kill('SIGINT');
});

process.on('SIGTERM', () => {
  leindex.kill('SIGTERM');
});

