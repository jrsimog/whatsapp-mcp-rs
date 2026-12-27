"""Stdlib-only downloader and SHA-256 verifier for whatsapp-mcp-rs release binaries."""

from __future__ import annotations

import hashlib
import hmac
import os
import platform
import re
import shutil
import stat
import tarfile
import tempfile
import urllib.error
import urllib.parse
import urllib.request
import zipfile
from pathlib import Path
from typing import Mapping

from whatsapp_mcp_rs import __version__

REPO = "jrsimog/whatsapp-mcp-rs"
MAX_REDIRECTS = 5
MAX_BYTES = 60 * 1024 * 1024
TIMEOUT_SECS = 60

ALLOWED_REDIRECT_HOSTS = frozenset(
    {
        "github.com",
        "objects.githubusercontent.com",
        "release-assets.githubusercontent.com",
        "github-releases.githubusercontent.com",
    }
)

_TARGET_MAP: dict[tuple[str, str], dict[str, str]] = {
    ("linux", "x86_64"): {
        "target": "x86_64-unknown-linux-gnu",
        "ext": "tar.gz",
        "bin": "whatsapp-mcp-rs",
    },
    ("linux", "amd64"): {
        "target": "x86_64-unknown-linux-gnu",
        "ext": "tar.gz",
        "bin": "whatsapp-mcp-rs",
    },
    ("linux", "aarch64"): {
        "target": "aarch64-unknown-linux-gnu",
        "ext": "tar.gz",
        "bin": "whatsapp-mcp-rs",
    },
    ("linux", "arm64"): {
        "target": "aarch64-unknown-linux-gnu",
        "ext": "tar.gz",
        "bin": "whatsapp-mcp-rs",
    },
    ("darwin", "arm64"): {
        "target": "aarch64-apple-darwin",
        "ext": "tar.gz",
        "bin": "whatsapp-mcp-rs",
    },
    ("darwin", "aarch64"): {
        "target": "aarch64-apple-darwin",
        "ext": "tar.gz",
        "bin": "whatsapp-mcp-rs",
    },
    ("darwin", "x86_64"): {
        "target": "x86_64-apple-darwin",
        "ext": "tar.gz",
        "bin": "whatsapp-mcp-rs",
    },
    ("darwin", "amd64"): {
        "target": "x86_64-apple-darwin",
        "ext": "tar.gz",
        "bin": "whatsapp-mcp-rs",
    },
    ("windows", "amd64"): {
        "target": "x86_64-pc-windows-msvc",
        "ext": "zip",
        "bin": "whatsapp-mcp-rs.exe",
    },
    ("windows", "x86_64"): {
        "target": "x86_64-pc-windows-msvc",
        "ext": "zip",
        "bin": "whatsapp-mcp-rs.exe",
    },
}

_SEMVER_RE = re.compile(r"^\d+\.\d+\.\d+(?:-[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?\Z")
_SHA256_LINE_RE = re.compile(r"^([0-9a-fA-F]{64})\s+\*?(.+)$")
_HEX64_RE = re.compile(r"^[0-9a-f]{64}$")


def resolve_target(
    system: str | None = None,
    machine: str | None = None,
) -> dict[str, str]:
    """Return the GitHub Release target metadata for the given OS and architecture."""
    os_name = (system if system is not None else platform.system()).strip().lower()
    arch_name = (machine if machine is not None else platform.machine()).strip().lower()
    entry = _TARGET_MAP.get((os_name, arch_name))
    if entry is None:
        raise RuntimeError(
            f"Unsupported platform '{os_name}-{arch_name}' for prebuilt whatsapp-mcp-rs binary. "
            "Install from crates.io instead: cargo install whatsapp-mcp-rs"
        )
    return dict(entry)


def build_release_urls(
    version: str = __version__,
    target_info: Mapping[str, str] | None = None,
) -> dict[str, str]:
    """Build pinned HTTPS download URLs for the specified semver release."""
    normalized = str(version).removeprefix("v")
    if not _SEMVER_RE.match(normalized):
        raise ValueError(f"Invalid whatsapp-mcp-rs version '{version}'.")
    info = target_info if target_info is not None else resolve_target()
    tag = f"v{normalized}"
    archive = f"whatsapp-mcp-rs-{tag}-{info['target']}.{info['ext']}"
    base_url = f"https://github.com/{REPO}/releases/download/{tag}"
    return {
        "tag": tag,
        "archive": archive,
        "archive_url": f"{base_url}/{archive}",
        "checksums_url": f"{base_url}/SHA256SUMS.txt",
    }


def validate_download_url(raw_url: str) -> str:
    """Ensure a download or redirect URL uses HTTPS and an allowlisted GitHub host."""
    parsed = urllib.parse.urlparse(raw_url)
    if parsed.scheme != "https":
        raise ValueError(f"Refusing non-HTTPS download URL: {raw_url}")
    if parsed.hostname not in ALLOWED_REDIRECT_HOSTS:
        raise ValueError(f"Refusing download from untrusted host '{parsed.hostname}'.")
    return raw_url


def parse_sha256sums(content: str, archive_name: str) -> str:
    """Extract the expected lowercase SHA-256 hex digest for ``archive_name``."""
    for line in str(content).splitlines():
        match = _SHA256_LINE_RE.match(line.strip())
        if match and match.group(2).strip() == archive_name:
            return match.group(1).lower()
    raise ValueError(f"Checksum entry not found for '{archive_name}' in SHA256SUMS.txt.")


def verify_sha256(file_path: str | Path, expected_hex: str) -> str:
    """Verify ``file_path`` against ``expected_hex`` using constant-time comparison."""
    expected = str(expected_hex).strip().lower()
    if not _HEX64_RE.match(expected):
        raise ValueError(f"Malformed expected SHA-256 digest '{expected_hex}'.")
    digest = hashlib.sha256()
    with open(file_path, "rb") as handle:
        for chunk in iter(lambda: handle.read(65536), b""):
            digest.update(chunk)
    actual = digest.hexdigest()
    if not hmac.compare_digest(actual, expected):
        raise ValueError(
            f"SHA-256 verification failed for '{Path(file_path).name}' "
            f"(expected {expected}, got {actual})."
        )
    return expected


def get_cache_binary_path(
    version: str = __version__,
    target_info: Mapping[str, str] | None = None,
    env: Mapping[str, str] | None = None,
) -> Path:
    """Resolve the cached binary location honoring ``WHATSAPP_MCP_RS_CACHE_DIR`` and OS defaults."""
    normalized = str(version).removeprefix("v")
    info = target_info if target_info is not None else resolve_target()
    active_env = env if env is not None else os.environ

    custom_cache = active_env.get("WHATSAPP_MCP_RS_CACHE_DIR", "").strip()
    if custom_cache:
        return Path(custom_cache) / f"v{normalized}" / info["target"] / info["bin"]

    if os.name == "nt":
        local_app_data = active_env.get("LOCALAPPDATA", "").strip()
        base = Path(local_app_data) if local_app_data else Path.home() / "AppData" / "Local"
        return base / "whatsapp-mcp-rs" / "cache" / f"v{normalized}" / info["target"] / info["bin"]

    xdg_cache = active_env.get("XDG_CACHE_HOME", "").strip()
    base = Path(xdg_cache) if xdg_cache else Path.home() / ".cache"
    return base / "whatsapp-mcp-rs" / f"v{normalized}" / info["target"] / info["bin"]


class _SafeRedirectHandler(urllib.request.HTTPRedirectHandler):
    def __init__(self) -> None:
        super().__init__()
        self._redirects = 0

    def redirect_request(self, req, fp, code, msg, headers, newurl):
        self._redirects += 1
        if self._redirects > MAX_REDIRECTS:
            raise urllib.error.HTTPError(
                newurl,
                code,
                f"Exceeded maximum redirect count ({MAX_REDIRECTS})",
                headers,
                fp,
            )
        next_url = urllib.parse.urljoin(req.full_url, newurl)
        validate_download_url(next_url)
        return super().redirect_request(req, fp, code, msg, headers, next_url)


def _download_to_file(raw_url: str, dest_path: Path) -> Path:
    validate_download_url(raw_url)
    opener = urllib.request.build_opener(_SafeRedirectHandler())
    request = urllib.request.Request(
        raw_url,
        headers={"User-Agent": f"whatsapp-mcp-rs-pypi/{__version__}"},
    )
    total = 0
    with opener.open(request, timeout=TIMEOUT_SECS) as response:
        if response.status != 200:
            raise RuntimeError(f"Download failed with HTTP {response.status}.")
        with open(dest_path, "wb") as out:
            while True:
                chunk = response.read(65536)
                if not chunk:
                    break
                total += len(chunk)
                if total > MAX_BYTES:
                    raise RuntimeError(f"Download exceeded maximum allowed size ({MAX_BYTES} bytes).")
                out.write(chunk)
    return dest_path


def _is_safe_archive_path(name: str) -> bool:
    if not name or name.startswith("/") or name.startswith("\\"):
        return False
    parts = [part for part in re.split(r"[\\/]+", name) if part and part != "."]
    if any(part == ".." for part in parts):
        return False
    return True


def _is_safe_archive_member(name: str, expected_bin: str) -> bool:
    if not _is_safe_archive_path(name):
        return False
    parts = [part for part in re.split(r"[\\/]+", name) if part and part != "."]
    return bool(parts) and parts[-1] == expected_bin


def _verify_extracted_binary(dest_path: Path) -> None:
    if os.path.islink(dest_path) or not os.path.isfile(dest_path):
        raise RuntimeError(f"Extracted binary '{dest_path.name}' is not a regular file.")


def _extract_binary(archive_path: Path, dest_path: Path, ext: str, expected_bin: str) -> None:
    if ext == "tar.gz":
        with tarfile.open(archive_path, "r:gz") as archive:
            members = archive.getmembers()
            for entry in members:
                if not _is_safe_archive_path(entry.name):
                    raise RuntimeError(f"Unsafe archive entry path rejected: '{entry.name}'.")
                if entry.issym() or entry.islnk() or entry.isdev():
                    raise RuntimeError(f"Refusing link or device entry in archive: '{entry.name}'.")
                if not entry.isfile() and not entry.isdir():
                    raise RuntimeError(f"Refusing non-regular entry in archive: '{entry.name}'.")
            member = next(
                (m for m in members if m.isfile() and _is_safe_archive_member(m.name, expected_bin)),
                None,
            )
            if member is None:
                raise RuntimeError(f"Extracted archive did not contain '{expected_bin}'.")
            source = archive.extractfile(member)
            if source is None:
                raise RuntimeError(f"Unable to read '{expected_bin}' from archive.")
            with source, open(dest_path, "wb") as out:
                shutil.copyfileobj(source, out)
        _verify_extracted_binary(dest_path)
        return

    with zipfile.ZipFile(archive_path, "r") as archive:
        members = archive.infolist()
        for entry in members:
            if not _is_safe_archive_path(entry.filename):
                raise RuntimeError(f"Unsafe archive entry path rejected: '{entry.filename}'.")
            if stat.S_ISLNK((entry.external_attr >> 16) & 0o170000):
                raise RuntimeError(f"Refusing symlink entry in archive: '{entry.filename}'.")
        member = next(
            (m for m in members if not m.is_dir() and _is_safe_archive_member(m.filename, expected_bin)),
            None,
        )
        if member is None:
            raise RuntimeError(f"Extracted archive did not contain '{expected_bin}'.")
        with archive.open(member, "r") as source, open(dest_path, "wb") as out:
            shutil.copyfileobj(source, out)
    _verify_extracted_binary(dest_path)


def ensure_binary(
    version: str = __version__,
    target_info: Mapping[str, str] | None = None,
    env: Mapping[str, str] | None = None,
) -> Path:
    """Return the path to a verified ``whatsapp-mcp-rs`` binary, downloading it when missing."""
    active_env = env if env is not None else os.environ
    override = active_env.get("WHATSAPP_MCP_RS_BINARY_PATH", "").strip()
    if override:
        override_path = Path(override).resolve()
        if not override_path.exists():
            raise FileNotFoundError(f"WHATSAPP_MCP_RS_BINARY_PATH does not exist: {override_path}")
        return override_path

    info = target_info if target_info is not None else resolve_target()
    binary_path = get_cache_binary_path(version=version, target_info=info, env=active_env)
    if binary_path.exists():
        return binary_path

    urls = build_release_urls(version=version, target_info=info)
    tmp_dir = Path(tempfile.mkdtemp(prefix="whatsapp-mcp-rs-pypi-"))
    try:
        archive_path = tmp_dir / urls["archive"]
        checksums_path = tmp_dir / "SHA256SUMS.txt"
        _download_to_file(urls["archive_url"], archive_path)
        _download_to_file(urls["checksums_url"], checksums_path)

        expected = parse_sha256sums(checksums_path.read_text(encoding="utf-8"), urls["archive"])
        verify_sha256(archive_path, expected)

        binary_path.parent.mkdir(parents=True, exist_ok=True)
        staged = binary_path.parent / f".{info['bin']}.tmp.{os.getpid()}"
        try:
            _extract_binary(archive_path, staged, info["ext"], info["bin"])
            if os.name != "nt":
                staged.chmod(stat.S_IRWXU | stat.S_IRGRP | stat.S_IXGRP | stat.S_IROTH | stat.S_IXOTH)
            os.replace(staged, binary_path)
        except Exception:
            staged.unlink(missing_ok=True)
            raise
        return binary_path
    finally:
        shutil.rmtree(tmp_dir, ignore_errors=True)
