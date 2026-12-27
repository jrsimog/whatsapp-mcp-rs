"""Module entrypoint supporting `python -m whatsapp_mcp_rs`."""

from __future__ import annotations

import sys

from whatsapp_mcp_rs.cli import main

if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
