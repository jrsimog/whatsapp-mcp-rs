"""CLI launcher forwarding arguments and exit codes to the verified whatsapp-mcp-rs binary."""

from __future__ import annotations

import os
import subprocess
import sys

from whatsapp_mcp_rs.installer import ensure_binary


def main(argv: list[str] | None = None) -> int:
    """Ensure the native whatsapp-mcp-rs binary exists and execute it with ``argv``."""
    args = sys.argv[1:] if argv is None else argv
    try:
        binary_path = ensure_binary()
    except Exception as exc:
        print(f"whatsapp-mcp-rs: {exc}", file=sys.stderr)
        return 2

    if os.name != "nt":
        try:
            os.execv(str(binary_path), [str(binary_path), *args])
        except OSError as exc:
            print(f"whatsapp-mcp-rs: failed to execute binary ({exc})", file=sys.stderr)
            return 2

    try:
        completed = subprocess.run([str(binary_path), *args], check=False)
    except KeyboardInterrupt:
        return 130
    except OSError as exc:
        print(f"whatsapp-mcp-rs: failed to execute binary ({exc})", file=sys.stderr)
        return 2
    rc = int(completed.returncode)
    if rc < 0:
        return 128 + abs(rc)
    return rc
