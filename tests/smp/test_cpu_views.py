"""Parser regression tests for cpu_views.py. These are synthetic fixtures."""
from pathlib import Path
import sys
import tempfile
import unittest

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
from cpu_views import parse  # noqa: E402

EXAMPLE = """root=0x1000 direct_bytes=4096 cpus=2
SMP_AFFINITY 00000011
SMP_ONLINE
0-1
SMP_CPUINFO
processor	: 0
processor	: 1
SMP_STAT_BEFORE
cpu  7 0 3 0 0 0 0 0 0 0
cpu0 3 0 1 0 0 0 0 0 0 0
cpu1 4 0 2 0 0 0 0 0 0 0
intr 8
ctxt 17
btime 123
SMP_STAT_AFTER
cpu  9 0 3 1 0 0 0 0 0 0
cpu0 5 0 1 0 0 0 0 0 0 0
cpu1 4 0 2 1 0 0 0 0 0 0
intr 10
ctxt 31
btime 123
SMP_VIEWS_OK
GLENDA:FLUSH status=0
GLENDA:ENVIRONMENT_REAPED
"""


class Views(unittest.TestCase):
    def test_consistency(self):
        with tempfile.TemporaryDirectory() as td:
            log = Path(td) / "sample.log"
            log.write_text(EXAMPLE)
            self.assertEqual(parse(log, 2)["after"]["totals"][0], 9)
            for old, new in (("00000011", "00000001"), ("0-1", "0,2"),
                             ("processor\t: 1", "processor\t: 0"),
                             ("cpu  7", "cpu  8"), ("cpu1 ", "cpu0 "),
                             ("ctxt 31", "ctxt 17"), ("SMP_VIEWS_OK", "SMP_VIEWS_ERROR"),
                             ("FLUSH status=0", "FLUSH status=1")):
                log.write_text(EXAMPLE.replace(old, new))
                with self.assertRaises(RuntimeError):
                    parse(log, 2)


if __name__ == "__main__":
    unittest.main()
