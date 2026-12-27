'use strict';

const assert = require('node:assert/strict');
const crypto = require('node:crypto');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const test = require('node:test');

const {
  ALLOWED_REDIRECT_HOSTS,
  resolveTarget,
  buildReleaseUrls,
  parseSha256Sums,
  verifySha256,
  validateDownloadUrl,
  getCacheBinaryPath,
  isSafeArchiveMemberPath,
  validateTarMemberPaths,
  extractArchive,
  verifyExtractedBinary,
} = require('../lib/installer');

const NPM_DIR = path.resolve(__dirname, '..');
const REPO_ROOT = path.resolve(NPM_DIR, '..', '..');
const PKG_VERSION = require('../package.json').version;

test('resolveTarget maps all 5 supported platforms', () => {
  assert.deepEqual(resolveTarget('linux', 'x64'), {
    target: 'x86_64-unknown-linux-gnu',
    ext: 'tar.gz',
    bin: 'whatsapp-mcp-rs',
  });
  assert.deepEqual(resolveTarget('linux', 'arm64'), {
    target: 'aarch64-unknown-linux-gnu',
    ext: 'tar.gz',
    bin: 'whatsapp-mcp-rs',
  });
  assert.deepEqual(resolveTarget('darwin', 'arm64'), {
    target: 'aarch64-apple-darwin',
    ext: 'tar.gz',
    bin: 'whatsapp-mcp-rs',
  });
  assert.deepEqual(resolveTarget('darwin', 'x64'), {
    target: 'x86_64-apple-darwin',
    ext: 'tar.gz',
    bin: 'whatsapp-mcp-rs',
  });
  assert.deepEqual(resolveTarget('win32', 'x64'), {
    target: 'x86_64-pc-windows-msvc',
    ext: 'zip',
    bin: 'whatsapp-mcp-rs.exe',
  });
});

test('resolveTarget rejects unsupported platforms with cargo guidance', () => {
  assert.throws(() => resolveTarget('freebsd', 'x64'), /cargo install whatsapp-mcp-rs/);
  assert.throws(() => resolveTarget('win32', 'arm64'), /cargo install whatsapp-mcp-rs/);
});

test('buildReleaseUrls pins strictly to release.yml v-prefixed archive and SHA256SUMS.txt', () => {
  const urls = buildReleaseUrls(PKG_VERSION, resolveTarget('linux', 'x64'));
  assert.equal(urls.tag, `v${PKG_VERSION}`);
  assert.equal(
    urls.archiveUrl,
    `https://github.com/jrsimog/whatsapp-mcp-rs/releases/download/v${PKG_VERSION}/whatsapp-mcp-rs-v${PKG_VERSION}-x86_64-unknown-linux-gnu.tar.gz`
  );
  assert.equal(
    urls.checksumsUrl,
    `https://github.com/jrsimog/whatsapp-mcp-rs/releases/download/v${PKG_VERSION}/SHA256SUMS.txt`
  );
  assert.throws(() => buildReleaseUrls('latest', resolveTarget('linux', 'x64')));
});

test('parseSha256Sums handles standard and binary asterisk prefixes', () => {
  const digestA = 'a'.repeat(64);
  const digestB = 'B'.repeat(64);
  const archiveA = `whatsapp-mcp-rs-v${PKG_VERSION}-x86_64-unknown-linux-gnu.tar.gz`;
  const archiveB = `whatsapp-mcp-rs-v${PKG_VERSION}-aarch64-apple-darwin.tar.gz`;
  const content = [`${digestA}  ${archiveA}`, `${digestB} *${archiveB}`].join('\n');

  assert.equal(parseSha256Sums(content, archiveA), digestA);
  assert.equal(parseSha256Sums(content, archiveB), 'b'.repeat(64));
  assert.throws(() => parseSha256Sums(content, 'missing.tar.gz'), /Checksum entry not found/);
});

test('verifySha256 accepts matching digest and rejects tampered payload', () => {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'wa-mcp-sha-test-'));
  try {
    const filePath = path.join(tmpDir, 'payload.bin');
    const content = Buffer.from('whatsapp-mcp-rs verification payload');
    fs.writeFileSync(filePath, content);
    const expected = crypto.createHash('sha256').update(content).digest('hex');

    assert.equal(verifySha256(filePath, expected), expected);
    assert.throws(() => verifySha256(filePath, '0'.repeat(64)), /SHA-256 verification failed/);
    assert.throws(() => verifySha256(filePath, 'short'), /Malformed expected SHA-256/);
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
});

test('validateDownloadUrl enforces HTTPS and allowed GitHub hosts', () => {
  for (const host of ALLOWED_REDIRECT_HOSTS) {
    const url = validateDownloadUrl(`https://${host}/jrsimog/whatsapp-mcp-rs/releases/download/v${PKG_VERSION}/file`);
    assert.equal(url.hostname, host);
  }
  assert.throws(() => validateDownloadUrl('http://github.com/jrsimog/whatsapp-mcp-rs'), /non-HTTPS/);
  assert.throws(() => validateDownloadUrl('https://evil.example.com/whatsapp-mcp-rs'), /untrusted host/);
});

test('getCacheBinaryPath honors WHATSAPP_MCP_RS_CACHE_DIR precedence', () => {
  const customCache = path.join(os.tmpdir(), 'custom-wa-mcp-cache');
  const resolved = getCacheBinaryPath({
    version: PKG_VERSION,
    targetInfo: resolveTarget('linux', 'x64'),
    env: { WHATSAPP_MCP_RS_CACHE_DIR: customCache },
  });
  assert.equal(
    resolved,
    path.join(customCache, `v${PKG_VERSION}`, 'x86_64-unknown-linux-gnu', 'whatsapp-mcp-rs')
  );
});

test('npm package version matches root Cargo.toml and server.json', () => {
  const cargoToml = fs.readFileSync(path.join(REPO_ROOT, 'Cargo.toml'), 'utf8');
  const match = cargoToml.match(/^\[package\][\s\S]*?^version\s*=\s*"([^"]+)"/m);
  assert.ok(match, 'package version not found in Cargo.toml');
  assert.equal(PKG_VERSION, match[1]);

  const serverJson = JSON.parse(fs.readFileSync(path.join(REPO_ROOT, 'server.json'), 'utf8'));
  assert.equal(serverJson.version, match[1]);
});

test('npm LICENSE matches repository root LICENSE', () => {
  const rootText = fs.readFileSync(path.join(REPO_ROOT, 'LICENSE'), 'utf8');
  const npmText = fs.readFileSync(path.join(NPM_DIR, 'LICENSE'), 'utf8');
  assert.equal(npmText, rootText);
});

test('extractArchive safely extracts tar.gz payload with --no-same-owner', (t) => {
  if (process.platform === 'win32') {
    t.skip('tar.gz extraction test runs on POSIX targets');
    return;
  }
  const { spawnSync } = require('node:child_process');
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'wa-mcp-tar-test-'));
  try {
    const srcDir = path.join(tmpDir, 'src');
    const dstDir = path.join(tmpDir, 'dst');
    fs.mkdirSync(srcDir);
    fs.mkdirSync(dstDir);
    fs.writeFileSync(path.join(srcDir, 'whatsapp-mcp-rs'), '#!/bin/sh\necho ok\n', { mode: 0o755 });
    const archivePath = path.join(tmpDir, 'sample.tar.gz');
    const pack = spawnSync('tar', ['-czf', archivePath, '-C', srcDir, 'whatsapp-mcp-rs'], {
      stdio: 'pipe',
    });
    assert.equal(pack.status, 0);

    extractArchive(archivePath, dstDir, 'tar.gz');
    const extracted = verifyExtractedBinary(dstDir, 'sample.tar.gz', 'whatsapp-mcp-rs');
    assert.equal(fs.existsSync(extracted), true);
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
});

test('verifyExtractedBinary accepts regular file and rejects symlinks, dirs, and missing files', (t) => {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'wa-mcp-verify-bin-'));
  try {
    assert.throws(
      () => verifyExtractedBinary(tmpDir, 'sample.tar.gz', 'whatsapp-mcp-rs'),
      /did not contain/
    );

    const dirTarget = path.join(tmpDir, 'dir-case');
    fs.mkdirSync(path.join(dirTarget, 'whatsapp-mcp-rs'), { recursive: true });
    assert.throws(
      () => verifyExtractedBinary(dirTarget, 'sample.tar.gz', 'whatsapp-mcp-rs'),
      /not a regular file/
    );

    const fileTarget = path.join(tmpDir, 'file-case');
    fs.mkdirSync(fileTarget);
    const binFile = path.join(fileTarget, 'whatsapp-mcp-rs');
    fs.writeFileSync(binFile, '#!/bin/sh\n', { mode: 0o755 });
    assert.equal(verifyExtractedBinary(fileTarget, 'sample.tar.gz', 'whatsapp-mcp-rs'), binFile);

    if (process.platform !== 'win32') {
      const symTarget = path.join(tmpDir, 'sym-case');
      fs.mkdirSync(symTarget);
      fs.symlinkSync(binFile, path.join(symTarget, 'whatsapp-mcp-rs'));
      assert.throws(
        () => verifyExtractedBinary(symTarget, 'sample.tar.gz', 'whatsapp-mcp-rs'),
        /not a regular file/
      );
    }
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
});

test('extractArchive invokes tar with --no-same-owner for tar.gz archives', () => {
  const source = fs.readFileSync(path.join(NPM_DIR, 'lib', 'installer.js'), 'utf8');
  assert.match(source, /'-xzf',\s*archivePath,\s*'--no-same-owner'/);
});

test('isSafeArchiveMemberPath rejects traversal, absolute, drive-letter, and empty paths', () => {
  assert.equal(isSafeArchiveMemberPath('whatsapp-mcp-rs'), true);
  assert.equal(isSafeArchiveMemberPath('./whatsapp-mcp-rs'), true);
  assert.equal(isSafeArchiveMemberPath('pkg/whatsapp-mcp-rs'), true);
  assert.equal(isSafeArchiveMemberPath(''), false);
  assert.equal(isSafeArchiveMemberPath('../evil'), false);
  assert.equal(isSafeArchiveMemberPath('pkg/../../evil'), false);
  assert.equal(isSafeArchiveMemberPath('/etc/passwd'), false);
  assert.equal(isSafeArchiveMemberPath('\\Windows\\System32\\evil'), false);
  assert.equal(isSafeArchiveMemberPath('C:\\evil.exe'), false);
  assert.equal(isSafeArchiveMemberPath('d:/evil.exe'), false);
});

test('extractArchive rejects tar.gz archives with traversal or absolute member paths', (t) => {
  if (process.platform === 'win32') {
    t.skip('tar.gz validation test runs on POSIX targets');
    return;
  }
  const { spawnSync } = require('node:child_process');
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'wa-mcp-tar-unsafe-'));
  try {
    const srcDir = path.join(tmpDir, 'src');
    const dstDir = path.join(tmpDir, 'dst');
    fs.mkdirSync(srcDir);
    fs.mkdirSync(dstDir);
    fs.writeFileSync(path.join(srcDir, 'evil'), 'bad');

    const travArchive = path.join(tmpDir, 'traversal.tar.gz');
    const packTrav = spawnSync(
      'tar',
      ['-czf', travArchive, '-P', '-C', srcDir, '--transform=s,^evil$,../evil,', 'evil'],
      { stdio: 'pipe' }
    );
    assert.equal(packTrav.status, 0);
    assert.throws(
      () => validateTarMemberPaths(travArchive),
      /unsafe archive member path/i
    );
    assert.throws(
      () => extractArchive(travArchive, dstDir, 'tar.gz'),
      /unsafe archive member path/i
    );

    const absArchive = path.join(tmpDir, 'absolute.tar.gz');
    const packAbs = spawnSync(
      'tar',
      ['-czf', absArchive, '-P', '-C', srcDir, '--transform=s,^evil$,/etc/passwd,', 'evil'],
      { stdio: 'pipe' }
    );
    assert.equal(packAbs.status, 0);
    assert.throws(
      () => validateTarMemberPaths(absArchive),
      /unsafe archive member path/i
    );
    assert.throws(
      () => extractArchive(absArchive, dstDir, 'tar.gz'),
      /unsafe archive member path/i
    );
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
});
