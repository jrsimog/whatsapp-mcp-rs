'use strict';

const { ensureBinary } = require('../lib/installer');

async function main() {
  const skip = String(process.env.WHATSAPP_MCP_RS_SKIP_DOWNLOAD || '').toLowerCase();
  if (skip === '1' || skip === 'true') {
    return;
  }
  try {
    await ensureBinary();
  } catch (err) {
    const message = err && err.message ? err.message : String(err);
    process.stderr.write(`whatsapp-mcp-rs: skipped prebuilt download during install (${message})\n`);
  }
}

main();
