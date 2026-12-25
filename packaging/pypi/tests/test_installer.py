"""Unit tests for the whatsapp-mcp-rs PyPI wrapper."""

from __future__ import annotations

import hashlib
import json
import re
import sys
import tempfile
import unittest
from pathlib import Path

PYPI_DIR = Path(__file__).resolve().parents[1]
REPO_ROOT = PYPI_DIR.parents[1]
SRC_DIR = PYPI_DIR / "src"

if str(SRC_DIR) not in sys.path:
    sys.path.insert(0, str(SRC_DIR))

from whatsapp_mcp_rs import __version__
from whatsapp_mcp_rs.installer import (
    ALLOWED_REDIRECT_HOSTS,
    _extract_binary,
    build_release_urls,
    get_cache_binary_path,
    parse_sha256sums,
    resolve_target,
    validate_download_url,
    verify_sha256,
)


class InstallerTests(unittest.TestCase):
    def test_resolve_target_maps_all_five_platforms(self) -> None:
        self.assertEqual(
            resolve_target("Linux", "x86_64"),
            {"target": "x86_64-unknown-linux-gnu", "ext": "tar.gz", "bin": "whatsapp-mcp-rs"},
        )
        self.assertEqual(
            resolve_target("Linux", "aarch64"),
            {"target": "aarch64-unknown-linux-gnu", "ext": "tar.gz", "bin": "whatsapp-mcp-rs"},
        )
        self.assertEqual(
            resolve_target("Darwin", "arm64"),
            {"target": "aarch64-apple-darwin", "ext": "tar.gz", "bin": "whatsapp-mcp-rs"},
        )
        self.assertEqual(
            resolve_target("Darwin", "x86_64"),
            {"target": "x86_64-apple-darwin", "ext": "tar.gz", "bin": "whatsapp-mcp-rs"},
        )
        self.assertEqual(
            resolve_target("Windows", "AMD64"),
            {"target": "x86_64-pc-windows-msvc", "ext": "zip", "bin": "whatsapp-mcp-rs.exe"},
        )

    def test_resolve_target_rejects_unsupported_platform(self) -> None:
        with self.assertRaisesRegex(RuntimeError, "cargo install whatsapp-mcp-rs"):
            resolve_target("FreeBSD", "amd64")

    def test_build_release_urls_pins_release_yml_convention(self) -> None:
        urls = build_release_urls(__version__, resolve_target("Linux", "x86_64"))
        self.assertEqual(urls["tag"], f"v{__version__}")
        self.assertEqual(
            urls["archive_url"],
            f"https://github.com/jrsimog/whatsapp-mcp-rs/releases/download/v{__version__}/whatsapp-mcp-rs-v{__version__}-x86_64-unknown-linux-gnu.tar.gz",
        )
        self.assertEqual(
            urls["checksums_url"],
            f"https://github.com/jrsimog/whatsapp-mcp-rs/releases/download/v{__version__}/SHA256SUMS.txt",
        )
        with self.assertRaises(ValueError):
            build_release_urls("latest", resolve_target("Linux", "x86_64"))

    def test_parse_sha256sums_handles_valid_and_invalid_entries(self) -> None:
        digest_a = "a" * 64
        digest_b = "B" * 64
        archive_a = f"whatsapp-mcp-rs-v{__version__}-x86_64-unknown-linux-gnu.tar.gz"
        archive_b = f"whatsapp-mcp-rs-v{__version__}-aarch64-apple-darwin.tar.gz"
        content = "\n".join([f"{digest_a}  {archive_a}", f"{digest_b} *{archive_b}"])
        self.assertEqual(parse_sha256sums(content, archive_a), digest_a)
        self.assertEqual(parse_sha256sums(content, archive_b), "b" * 64)
        with self.assertRaisesRegex(ValueError, "Checksum entry not found"):
            parse_sha256sums(content, "missing.tar.gz")

    def test_verify_sha256_accepts_match_and_rejects_tamper(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            payload = Path(tmp) / "payload.bin"
            data = b"whatsapp-mcp-rs pypi verification payload"
            payload.write_bytes(data)
            expected = hashlib.sha256(data).hexdigest()

            self.assertEqual(verify_sha256(payload, expected), expected)
            with self.assertRaisesRegex(ValueError, "SHA-256 verification failed"):
                verify_sha256(payload, "0" * 64)
            with self.assertRaisesRegex(ValueError, "Malformed expected SHA-256"):
                verify_sha256(payload, "bad")

    def test_validate_download_url_enforces_https_and_allowlist(self) -> None:
        for host in ALLOWED_REDIRECT_HOSTS:
            url = f"https://{host}/jrsimog/whatsapp-mcp-rs/releases/download/v{__version__}/file"
            self.assertEqual(validate_download_url(url), url)
        with self.assertRaisesRegex(ValueError, "non-HTTPS"):
            validate_download_url("http://github.com/jrsimog/whatsapp-mcp-rs")
        with self.assertRaisesRegex(ValueError, "untrusted host"):
            validate_download_url("https://evil.example.com/whatsapp-mcp-rs")

    def test_get_cache_binary_path_honors_env_override(self) -> None:
        custom = Path(tempfile.gettempdir()) / "whatsapp-mcp-rs-custom-cache"
        resolved = get_cache_binary_path(
            version=__version__,
            target_info=resolve_target("Linux", "x86_64"),
            env={"WHATSAPP_MCP_RS_CACHE_DIR": str(custom)},
        )
        self.assertEqual(
            resolved,
            custom / f"v{__version__}" / "x86_64-unknown-linux-gnu" / "whatsapp-mcp-rs",
        )

    def test_versions_match_root_cargo_toml_and_server_json(self) -> None:
        cargo_toml = (REPO_ROOT / "Cargo.toml").read_text(encoding="utf-8")
        cargo_match = re.search(
            r'^\[package\][\s\S]*?^version\s*=\s*"([^"]+)"',
            cargo_toml,
            re.MULTILINE,
        )
        self.assertIsNotNone(cargo_match)
        root_version = cargo_match.group(1)

        pyproject = (PYPI_DIR / "pyproject.toml").read_text(encoding="utf-8")
        py_match = re.search(r'^version\s*=\s*"([^"]+)"', pyproject, re.MULTILINE)
        self.assertIsNotNone(py_match)

        self.assertEqual(__version__, root_version)
        self.assertEqual(py_match.group(1), root_version)

        server_json = json.loads((REPO_ROOT / "server.json").read_text(encoding="utf-8"))
        self.assertEqual(server_json["version"], root_version)

    def test_license_matches_repo_root(self) -> None:
        self.assertEqual(
            (PYPI_DIR / "LICENSE").read_text(encoding="utf-8"),
            (REPO_ROOT / "LICENSE").read_text(encoding="utf-8"),
        )

    def test_mcp_registry_contract_and_ownership_markers(self) -> None:
        server_json = json.loads((REPO_ROOT / "server.json").read_text(encoding="utf-8"))
        mcp_name = server_json["name"]
        self.assertLessEqual(len(server_json["description"]), 100)
        self.assertLessEqual(len(server_json.get("title", "")), 100)

        pypi_readme = (PYPI_DIR / "README.md").read_text(encoding="utf-8")
        self.assertIn(f"mcp-name: {mcp_name}", pypi_readme)

        npm_pkg = json.loads(
            (REPO_ROOT / "packaging" / "npm" / "package.json").read_text(encoding="utf-8")
        )
        self.assertEqual(npm_pkg.get("mcpName"), mcp_name)

        dockerfile = (REPO_ROOT / "Dockerfile").read_text(encoding="utf-8")
        self.assertIn(f'LABEL io.modelcontextprotocol.server.name="{mcp_name}"', dockerfile)

    def test_cli_uses_execv_on_posix_and_subprocess_on_windows(self) -> None:
        from unittest import mock
        from whatsapp_mcp_rs import cli

        fake_bin = Path("/tmp/whatsapp-mcp-rs-fake")
        exec_calls: list[tuple[str, list[str]]] = []

        def fake_execv(path: str, argv: list[str]) -> None:
            exec_calls.append((path, argv))
            raise SystemExit(0)

        with (
            mock.patch.object(cli, "ensure_binary", return_value=fake_bin),
            mock.patch.object(cli.os, "name", "posix"),
            mock.patch.object(cli.os, "execv", side_effect=fake_execv),
        ):
            with self.assertRaises(SystemExit) as ctx:
                cli.main(["mcp", "--read-only"])
            self.assertEqual(ctx.exception.code, 0)

        self.assertEqual(
            exec_calls,
            [(str(fake_bin), [str(fake_bin), "mcp", "--read-only"])],
        )

        completed = mock.Mock(returncode=7)
        with (
            mock.patch.object(cli, "ensure_binary", return_value=fake_bin),
            mock.patch.object(cli.os, "name", "nt"),
            mock.patch.object(cli.subprocess, "run", return_value=completed) as run_mock,
        ):
            rc = cli.main(["doctor"])
            self.assertEqual(rc, 7)
            run_mock.assert_called_once_with([str(fake_bin), "doctor"], check=False)

    def test_extract_binary_accepts_regular_tar_gz_and_zip(self) -> None:
        import io
        import tarfile
        import zipfile

        payload = b"#!/bin/sh\necho ok\n"
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)

            tar_path = tmp_path / "valid.tar.gz"
            with tarfile.open(tar_path, "w:gz") as tf:
                info = tarfile.TarInfo("whatsapp-mcp-rs")
                info.size = len(payload)
                info.mode = 0o755
                tf.addfile(info, io.BytesIO(payload))
            out_tar = tmp_path / "out_tar"
            _extract_binary(tar_path, out_tar, "tar.gz", "whatsapp-mcp-rs")
            self.assertEqual(out_tar.read_bytes(), payload)

            zip_path = tmp_path / "valid.zip"
            with zipfile.ZipFile(zip_path, "w") as zf:
                zf.writestr("whatsapp-mcp-rs.exe", payload)
            out_zip = tmp_path / "out_zip"
            _extract_binary(zip_path, out_zip, "zip", "whatsapp-mcp-rs.exe")
            self.assertEqual(out_zip.read_bytes(), payload)

    def test_extract_binary_rejects_links_and_path_traversal(self) -> None:
        import io
        import stat
        import tarfile
        import zipfile

        payload = b"evil"
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)

            sym_tar = tmp_path / "sym.tar.gz"
            with tarfile.open(sym_tar, "w:gz") as tf:
                sym = tarfile.TarInfo("whatsapp-mcp-rs")
                sym.type = tarfile.SYMTYPE
                sym.linkname = "/etc/passwd"
                tf.addfile(sym)
            with self.assertRaisesRegex(RuntimeError, "link or device"):
                _extract_binary(sym_tar, tmp_path / "out1", "tar.gz", "whatsapp-mcp-rs")

            lnk_tar = tmp_path / "lnk.tar.gz"
            with tarfile.open(lnk_tar, "w:gz") as tf:
                lnk = tarfile.TarInfo("whatsapp-mcp-rs")
                lnk.type = tarfile.LNKTYPE
                lnk.linkname = "other"
                tf.addfile(lnk)
            with self.assertRaisesRegex(RuntimeError, "link or device"):
                _extract_binary(lnk_tar, tmp_path / "out2", "tar.gz", "whatsapp-mcp-rs")

            for bad_name in ("../whatsapp-mcp-rs", "/usr/bin/whatsapp-mcp-rs"):
                trav_tar = tmp_path / f"trav_{hashlib.sha256(bad_name.encode()).hexdigest()[:6]}.tar.gz"
                with tarfile.open(trav_tar, "w:gz") as tf:
                    info = tarfile.TarInfo(bad_name)
                    info.size = len(payload)
                    tf.addfile(info, io.BytesIO(payload))
                with self.assertRaisesRegex(RuntimeError, "Unsafe archive entry path"):
                    _extract_binary(trav_tar, tmp_path / "out3", "tar.gz", "whatsapp-mcp-rs")

                trav_zip = tmp_path / f"trav_{hashlib.sha256(bad_name.encode()).hexdigest()[:6]}.zip"
                with zipfile.ZipFile(trav_zip, "w") as zf:
                    zf.writestr(bad_name, payload)
                with self.assertRaisesRegex(RuntimeError, "Unsafe archive entry path"):
                    _extract_binary(trav_zip, tmp_path / "out4", "zip", "whatsapp-mcp-rs")

            sym_zip = tmp_path / "sym.zip"
            with zipfile.ZipFile(sym_zip, "w") as zf:
                zinfo = zipfile.ZipInfo("whatsapp-mcp-rs.exe")
                zinfo.external_attr = (stat.S_IFLNK | 0o777) << 16
                zf.writestr(zinfo, "/etc/passwd")
            with self.assertRaisesRegex(RuntimeError, "symlink"):
                _extract_binary(sym_zip, tmp_path / "out5", "zip", "whatsapp-mcp-rs.exe")


if __name__ == "__main__":
    unittest.main()
