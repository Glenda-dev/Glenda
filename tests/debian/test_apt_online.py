"""Host-only checks. No repository access or guest boots."""
import unittest

import apt_online as a


class AptOnline(unittest.TestCase):
    def test_scope(self):
        for arch, (deb, _, _) in a.c.ARCH.items():
            info = dict(arch=arch, debian_arch=deb, version="13.8", packages={"apt": "3.0.4"})
            steps = dict((k, command) for k, command, _, _ in a.steps("A", info))
            self.assertIn("main_binary-" + deb + "_Packages", steps["fresh"])
            self.assertIn(a.c.codename(arch), steps["metadata"])
            self.assertIn("Error-Mode=any", steps["update"])
            self.assertIn("--download-only install tree", steps["download"])
            for name in ("update", "download", "install"):
                self.assertIn("Verify-Peer=true", steps[name])
                self.assertIn("Verify-Host=true", steps[name])
                self.assertIn("AllowUnauthenticated=false", steps[name])
            after = {k for k, *_ in a.steps("B", info)}
            self.assertTrue({"package", "binary", "version", "execute", "audit"} <= after)
            self.assertFalse(after & {"update", "download", "install"})

    def test_wrong_index_signature(self):
        import tempfile
        from pathlib import Path
        from subprocess import CalledProcessError
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp)
            (out/"InRelease").write_bytes(b"Origin: Debian\nCodename: trixie\n")
            with self.assertRaises(CalledProcessError):
                a.authenticate(out, {})


if __name__ == "__main__":
    unittest.main()
