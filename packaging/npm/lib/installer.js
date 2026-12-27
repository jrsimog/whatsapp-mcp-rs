'use strict';

const crypto = require('node:crypto');
const fs = require('node:fs');
const https = require('node:https');
const os = require('node:os');
const path = require('node:path');
const { spawnSync } = require('node:child_process');

const REPO = 'jrsimog/whatsapp-mcp-rs';
const MAX_REDIRECTS = 5;
const MAX_BYTES = 60 * 1024 * 1024;
const REQUEST_TIMEOUT_MS = 60_000;

const ALLOWED_REDIRECT_HOSTS = Object.freeze([
  'github.com',
  'objects.githubusercontent.com',
  'release-assets.githubusercontent.com',
  'github-releases.githubusercontent.com',
]);

const TARGET_MAP = Object.freeze({
  'linux-x64': { target: 'x86_64-unknown-linux-gnu', ext: 'tar.gz', bin: 'whatsapp-mcp-rs' },
  'linux-arm64': { target: 'aarch64-unknown-linux-gnu', ext: 'tar.gz', bin: 'whatsapp-mcp-rs' },
  'darwin-arm64': { target: 'aarch64-apple-darwin', ext: 'tar.gz', bin: 'whatsapp-mcp-rs' },
  'darwin-x64': { target: 'x86_64-apple-darwin', ext: 'tar.gz', bin: 'whatsapp-mcp-rs' },
  'win32-x64': { target: 'x86_64-pc-windows-msvc', ext: 'zip', bin: 'whatsapp-mcp-rs.exe' },
});

const PACKAGE_DIR = path.resolve(__dirname, '..');
const DEFAULT_VERSION = require('../package.json').version;

function resolveTarget(platform = process.platform, arch = process.arch) {
  const key = `${platform}-${arch}`;
  const entry = TARGET_MAP[key];
  if (!entry) {
    throw new Error(
      `Unsupported platform '${key}' for prebuilt whatsapp-mcp-rs binary. Install from crates.io instead: cargo install whatsapp-mcp-rs`
    );
  }
  return entry;
}

function buildReleaseUrls(version = DEFAULT_VERSION, targetInfo = resolveTarget()) {
  const normalized = String(version).replace(/^v/, '');
  if (!/^\d+\.\d+\.\d+(?:-[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?$/.test(normalized)) {
    throw new Error(`Invalid whatsapp-mcp-rs version '${version}'.`);
  }
  const tag = `v${normalized}`;
  const archive = `whatsapp-mcp-rs-${tag}-${targetInfo.target}.${targetInfo.ext}`;
  const baseUrl = `https://github.com/${REPO}/releases/download/${tag}`;
  return {
    tag,
    archive,
    archiveUrl: `${baseUrl}/${archive}`,
    checksumsUrl: `${baseUrl}/SHA256SUMS.txt`,
  };
}

function validateDownloadUrl(rawUrl) {
  let parsed;
  try {
    parsed = new URL(rawUrl);
  } catch {
    throw new Error(`Invalid download URL: ${rawUrl}`);
  }
  if (parsed.protocol !== 'https:') {
    throw new Error(`Refusing non-HTTPS download URL: ${rawUrl}`);
  }
  if (!ALLOWED_REDIRECT_HOSTS.includes(parsed.hostname)) {
    throw new Error(`Refusing download from untrusted host '${parsed.hostname}'.`);
  }
  return parsed;
}

function parseSha256Sums(content, archiveName) {
  const lines = String(content).split(/\r?\n/);
  for (const line of lines) {
    const match = line.match(/^([0-9a-fA-F]{64})\s+\*?(.+)$/);
    if (!match) {
      continue;
    }
    if (match[2].trim() === archiveName) {
      return match[1].toLowerCase();
    }
  }
  throw new Error(`Checksum entry not found for '${archiveName}' in SHA256SUMS.txt.`);
}

function verifySha256(filePath, expectedHex) {
  const normalizedExpected = String(expectedHex).trim().toLowerCase();
  if (!/^[0-9a-f]{64}$/.test(normalizedExpected)) {
    throw new Error(`Malformed expected SHA-256 digest '${expectedHex}'.`);
  }
  const hash = crypto.createHash('sha256');
  const fd = fs.openSync(filePath, 'r');
  try {
    const buf = Buffer.allocUnsafe(65536);
    let bytesRead = 0;
    while ((bytesRead = fs.readSync(fd, buf, 0, buf.length, null)) > 0) {
      hash.update(bytesRead === buf.length ? buf : buf.subarray(0, bytesRead));
    }
  } finally {
    fs.closeSync(fd);
  }
  const actualBuf = hash.digest();
  const expectedBuf = Buffer.from(normalizedExpected, 'hex');
  if (actualBuf.length !== expectedBuf.length || !crypto.timingSafeEqual(actualBuf, expectedBuf)) {
    throw new Error(
      `SHA-256 verification failed for '${path.basename(filePath)}' (expected ${normalizedExpected}, got ${actualBuf.toString('hex')}).`
    );
  }
  return normalizedExpected;
}

function isWritableDir(dirPath) {
  try {
    fs.accessSync(dirPath, fs.constants.W_OK);
    return true;
  } catch {
    return false;
  }
}

function getCacheBinaryPath(options = {}) {
  const version = String(options.version || DEFAULT_VERSION).replace(/^v/, '');
  const targetInfo = options.targetInfo || resolveTarget();
  const env = options.env || process.env;
  const packageDir = options.packageDir || PACKAGE_DIR;

  if (env.WHATSAPP_MCP_RS_CACHE_DIR && env.WHATSAPP_MCP_RS_CACHE_DIR.trim() !== '') {
    return path.join(env.WHATSAPP_MCP_RS_CACHE_DIR, `v${version}`, targetInfo.target, targetInfo.bin);
  }

  const vendorRoot = path.join(packageDir, 'vendor');
  if (fs.existsSync(vendorRoot) ? isWritableDir(vendorRoot) : isWritableDir(packageDir)) {
    return path.join(vendorRoot, `v${version}`, targetInfo.target, targetInfo.bin);
  }

  const baseCache =
    env.XDG_CACHE_HOME && env.XDG_CACHE_HOME.trim() !== ''
      ? env.XDG_CACHE_HOME
      : path.join(os.homedir(), '.cache');
  return path.join(baseCache, 'whatsapp-mcp-rs', `v${version}`, targetInfo.target, targetInfo.bin);
}

function downloadToFile(rawUrl, destPath, redirectCount = 0) {
  return new Promise((resolve, reject) => {
    let parsed;
    try {
      parsed = validateDownloadUrl(rawUrl);
    } catch (err) {
      reject(err);
      return;
    }

    let activeFail = null;
    const req = https.get(
      parsed,
      { headers: { 'User-Agent': `whatsapp-mcp-rs-npm/${DEFAULT_VERSION}` } },
      (res) => {
        const status = res.statusCode || 0;
        if (status >= 300 && status < 400 && res.headers.location) {
          res.resume();
          if (redirectCount >= MAX_REDIRECTS) {
            reject(new Error(`Exceeded maximum redirect count (${MAX_REDIRECTS}) while downloading whatsapp-mcp-rs.`));
            return;
          }
          let nextUrl;
          try {
            nextUrl = new URL(res.headers.location, parsed).toString();
          } catch (err) {
            reject(new Error(`Invalid redirect location header: ${err.message}`));
            return;
          }
          downloadToFile(nextUrl, destPath, redirectCount + 1).then(resolve, reject);
          return;
        }

        if (status !== 200) {
          res.resume();
          reject(new Error(`Download failed with HTTP ${status} for ${parsed.hostname}${parsed.pathname}.`));
          return;
        }

        let totalBytes = 0;
        let settled = false;
        let outClosed = false;
        const out = fs.createWriteStream(destPath);
        out.once('close', () => {
          outClosed = true;
        });

        const cleanupAndReject = (err) => {
          try {
            fs.rmSync(destPath, { force: true });
          } catch {
            // Best-effort cleanup
          }
          reject(err);
        };

        const fail = (err) => {
          if (settled) {
            return;
          }
          settled = true;
          res.destroy();
          if (outClosed) {
            cleanupAndReject(err);
          } else {
            out.once('close', () => cleanupAndReject(err));
            out.destroy();
          }
        };
        activeFail = fail;

        res.on('data', (chunk) => {
          totalBytes += chunk.length;
          if (totalBytes > MAX_BYTES) {
            fail(new Error(`Download exceeded maximum allowed size (${MAX_BYTES} bytes).`));
          }
        });
        res.on('error', fail);
        out.on('error', fail);
        out.on('finish', () => {
          if (settled) {
            return;
          }
          settled = true;
          out.close((err) => {
            if (err) {
              reject(err);
            } else {
              resolve(destPath);
            }
          });
        });

        res.pipe(out);
      }
    );

    req.setTimeout(REQUEST_TIMEOUT_MS, () => {
      req.destroy(new Error(`Download timed out after ${REQUEST_TIMEOUT_MS}ms.`));
    });
    req.on('error', (err) => {
      if (activeFail) {
        activeFail(err);
      } else {
        reject(err);
      }
    });
  });
}

function isSafeArchiveMemberPath(entry) {
  if (!entry || entry.length === 0) {
    return false;
  }
  if (entry.startsWith('/') || entry.startsWith('\\')) {
    return false;
  }
  if (/^[A-Za-z]:/.test(entry)) {
    return false;
  }
  const parts = entry.split(/[\\/]+/);
  return !parts.some((part) => part === '..');
}

function validateTarMemberPaths(archivePath) {
  const listResult = spawnSync('tar', ['-tzf', archivePath], {
    stdio: 'pipe',
    encoding: 'utf8',
  });
  if (listResult.error) {
    throw new Error(`Failed to execute 'tar': ${listResult.error.message}`);
  }
  if (listResult.status !== 0) {
    throw new Error(`Failed to list archive entries: ${String(listResult.stderr || '').trim()}`);
  }
  const raw = String(listResult.stdout || '');
  const trimmed = raw.endsWith('\n') ? raw.slice(0, -1).replace(/\r$/, '') : raw;
  const entries = trimmed.length === 0 ? [] : trimmed.split(/\r?\n/);
  if (entries.length === 0) {
    throw new Error('Archive contains no entries.');
  }
  for (const entry of entries) {
    if (!isSafeArchiveMemberPath(entry)) {
      throw new Error(`Refusing unsafe archive member path: '${entry}'.`);
    }
  }
}

function extractArchive(archivePath, destDir, ext) {
  if (ext === 'tar.gz') {
    validateTarMemberPaths(archivePath);
    const result = spawnSync('tar', ['-xzf', archivePath, '--no-same-owner', '-C', destDir], {
      stdio: 'pipe',
    });
    if (result.error) {
      throw new Error(`Failed to execute 'tar': ${result.error.message}`);
    }
    if (result.status !== 0) {
      throw new Error(`Failed to extract archive: ${String(result.stderr || '').trim()}`);
    }
    return;
  }

  const tarAttempt = spawnSync('tar', ['-xf', archivePath, '-C', destDir], { stdio: 'pipe' });
  if (!tarAttempt.error && tarAttempt.status === 0) {
    return;
  }

  const psResult = spawnSync(
    'powershell.exe',
    [
      '-NoProfile',
      '-Command',
      'Expand-Archive -LiteralPath $env:WA_MCP_ZIP_PATH -DestinationPath $env:WA_MCP_DEST_DIR -Force',
    ],
    {
      stdio: 'pipe',
      env: {
        ...process.env,
        WA_MCP_ZIP_PATH: archivePath,
        WA_MCP_DEST_DIR: destDir,
      },
    }
  );
  if (psResult.error) {
    throw new Error(`Failed to extract zip archive: ${psResult.error.message}`);
  }
  if (psResult.status !== 0) {
    throw new Error(`Failed to extract zip archive: ${String(psResult.stderr || '').trim()}`);
  }
}

function moveFileAtomic(srcPath, destPath) {
  try {
    fs.renameSync(srcPath, destPath);
  } catch (err) {
    if (err && err.code === 'EXDEV') {
      fs.copyFileSync(srcPath, destPath);
      fs.rmSync(srcPath, { force: true });
      return;
    }
    throw err;
  }
}

function verifyExtractedBinary(extractDir, archiveName, binName) {
  const extractedBin = path.join(extractDir, binName);
  let binStat;
  try {
    binStat = fs.lstatSync(extractedBin);
  } catch {
    throw new Error(`Extracted archive '${archiveName}' did not contain '${binName}'.`);
  }
  if (!binStat.isFile() || binStat.isSymbolicLink()) {
    throw new Error(`Extracted '${binName}' is not a regular file.`);
  }
  return extractedBin;
}

async function ensureBinary(options = {}) {
  const env = options.env || process.env;
  if (env.WHATSAPP_MCP_RS_BINARY_PATH && env.WHATSAPP_MCP_RS_BINARY_PATH.trim() !== '') {
    const override = path.resolve(env.WHATSAPP_MCP_RS_BINARY_PATH);
    if (!fs.existsSync(override)) {
      throw new Error(`WHATSAPP_MCP_RS_BINARY_PATH does not exist: ${override}`);
    }
    return override;
  }

  const version = options.version || DEFAULT_VERSION;
  const targetInfo = options.targetInfo || resolveTarget();
  const binaryPath = getCacheBinaryPath({
    version,
    targetInfo,
    env,
    packageDir: options.packageDir || PACKAGE_DIR,
  });

  if (fs.existsSync(binaryPath)) {
    return binaryPath;
  }

  const urls = buildReleaseUrls(version, targetInfo);
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'whatsapp-mcp-rs-npm-'));
  try {
    const archivePath = path.join(tmpDir, urls.archive);
    const checksumsPath = path.join(tmpDir, 'SHA256SUMS.txt');
    const extractDir = path.join(tmpDir, 'extract');
    fs.mkdirSync(extractDir, { recursive: true });

    await downloadToFile(urls.archiveUrl, archivePath);
    await downloadToFile(urls.checksumsUrl, checksumsPath);

    const checksumsText = fs.readFileSync(checksumsPath, 'utf8');
    const expectedHash = parseSha256Sums(checksumsText, urls.archive);
    verifySha256(archivePath, expectedHash);

    extractArchive(archivePath, extractDir, targetInfo.ext);

    const extractedBin = verifyExtractedBinary(extractDir, urls.archive, targetInfo.bin);

    const destDir = path.dirname(binaryPath);
    fs.mkdirSync(destDir, { recursive: true });
    const stagedPath = path.join(destDir, `.${targetInfo.bin}.tmp.${process.pid}`);
    try {
      fs.copyFileSync(extractedBin, stagedPath);
      if (process.platform !== 'win32') {
        fs.chmodSync(stagedPath, 0o755);
      }
      moveFileAtomic(stagedPath, binaryPath);
    } catch (err) {
      try {
        fs.rmSync(stagedPath, { force: true });
      } catch {
        // Best-effort cleanup
      }
      throw err;
    }

    return binaryPath;
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
}

module.exports = {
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
  ensureBinary,
};
