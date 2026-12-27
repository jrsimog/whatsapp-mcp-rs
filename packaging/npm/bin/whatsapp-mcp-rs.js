#!/usr/bin/env node
'use strict';

const { spawnSync } = require('node:child_process');
const { ensureBinary } = require('../lib/installer');

async function main() {
  let binaryPath;
  try {
    binaryPath = await ensureBinary();
  } catch (err) {
    const message = err && err.message ? err.message : String(err);
    process.stderr.write(`whatsapp-mcp-rs: ${message}\n`);
    process.exit(2);
  }

  const result = spawnSync(binaryPath, process.argv.slice(2), { stdio: 'inherit' });
  if (result.error) {
    process.stderr.write(`whatsapp-mcp-rs: failed to execute binary (${result.error.message})\n`);
    process.exit(2);
  }
  if (result.signal) {
    process.kill(process.pid, result.signal);
    return;
  }
  process.exit(result.status === null ? 2 : result.status);
}

main();
