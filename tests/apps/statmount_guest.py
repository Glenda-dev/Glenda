#!/usr/bin/env python3
"""Test statmount and listmount."""
from private_probe import main


if __name__ == "__main__":
    main("statmount", [
        "STATMOUNT_ERRORS_PASS",
        "STATMOUNT_POLICY_PASS",
        "STATMOUNT_LIST_PASS",
        "STATMOUNT_PASS",
    ])
