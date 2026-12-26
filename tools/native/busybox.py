"""Select ash's normal fork path for the Glenda target."""
from pathlib import Path
import sys

path = Path(sys.argv[1]) / "shell/ash.c"
text = path.read_text()
old = "vforked = 1;\n\n\tpid = vfork();"
if text.count(old) != 1:
    raise ValueError("unexpected ash process creation code")
# A normal fork has a private address space. ash may therefore use its
# existing NOEXEC applet path and clean up the child's inherited state.
path.write_text(text.replace(old, "vforked = 0;\n\n\tpid = fork();"))
