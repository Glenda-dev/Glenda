#!/usr/bin/env python3
"""Test inheritance and replacement of an anonymous empty session ring."""
from private_probe import main


if __name__ == "__main__":
    main("session_ring", [
        "SESSION_EMPTY_PASS",
        "SESSION_FORK_PASS",
        "SESSION_EXEC_PASS",
        "SESSION_REJOIN_PASS",
        "SESSION_PASS",
    ])
