#!/usr/bin/env node

/**
 * LeIndex MCP - Setup Wrapper
 *
 * VAL-NPM-005 / VAL-NPM-006: Forward setup flags to this package's resolved
 * binary and keep stdout/stderr visible. From outside this package, use
 * its actual absolute path, for example:
 *
 *   node -- "/path/to/@leindex/mcp/bin/setup-wrapper.js" --check
 *
 * Invoke without flags for the interactive wizard. `npm run setup` is
 * a convenience when this package is itself the current npm project.
 *
 * Run synchronously because setup is a one-shot command, not a long-running
 * server. The same bundled-lib detection the MCP wrapper uses is applied so
 * `setup` can mutate user-level config while seeing the packaged runtime.
 * Exit status matches the underlying
 * binary so CI gates and `&&` chains behave correctly.
 */

const { spawnSync } = require('child_process');
const { resolveRuntime, runtimeEnvironment } = require('../native-runtime.js');

let runtime;
try {
  runtime = resolveRuntime();
} catch (err) {
  console.error(err.message);
  process.exit(1);
}

// Forward everything after the wrapper script name. With `npm run setup`,
// npm passes additional args after `--`, so `process.argv.slice(2)` captures
// user flags like `--neural --cpu` or `--check`.
const userArgs = process.argv.slice(2);

const result = spawnSync(runtime.binary, ['setup', ...userArgs], {
  stdio: 'inherit',
  env: runtimeEnvironment(runtime)
});

if (result.error) {
  console.error('❌ Failed to start LeIndex setup:', result.error.message);
  process.exit(1);
}

// Preserve the binary's exit code so CI / `npm run` chains see the real
// outcome (e.g. `--check` returns non-zero when not configured).
process.exit(result.status === null ? 1 : result.status);
