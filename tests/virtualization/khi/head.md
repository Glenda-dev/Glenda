# Clean integration of the common response trace

[Four runs](head-report.json) used an archive of 1d7cb1c6d2f2f124795a7a3b4707148d60c238ac
with the CLI rebuilt offline from the locked sources. The KHP1 input is
the same common response build as in [the original run](common.md).
Both placements ran the linked-device profile in single-thread TCG with
instruction counting. The VHE executions made 5149 calls each and the
hosted executions made 3586 each. These counts include backend-specific
entry points. Compare the response hashes and cursors for KHI equivalence.
This is functional evidence only.
