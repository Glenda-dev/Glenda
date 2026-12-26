"""Exercise mirror routing and offline replay with synthetic inputs."""
import hashlib
import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[2]/"tools/selfhost"))
import packages
import prepare_base as base
import rootfs

TUNA = "https://mirrors.tuna.tsinghua.edu.cn/alpine/v3.25/"
ARCH = "riscv64"
DATA = b"fixture"
DIGEST = hashlib.sha256(DATA).hexdigest()


@patch.dict(os.environ, GLENDA_ALPINE_MIRROR="tuna")
class DownloadMirrors(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.urls = []

    def curl(self, *args):
        self.assertEqual(args[0], "curl")
        self.urls.append(args[-1])
        payload = DATA
        if args[-1].endswith(".sha256"):
            payload = f"{DIGEST}  {Path(args[-2]).stem}\n".encode()
        Path(args[-2]).write_bytes(payload)

    def test_index_and_package(self):
        for repo in packages.REPOS:
            for name in (packages.INDEX, "example.apk"):
                rel = f"{repo}/{ARCH}/{name}"
                path = self.root/rel
                path.parent.mkdir(parents=True, exist_ok=True)
                with patch.object(packages, "run", self.curl):
                    packages.acquire(self.root, path, False, len(DATA))
                self.assertEqual(self.urls[-1], TUNA + rel)
                with patch.object(packages, "download_url", side_effect=AssertionError):
                    packages.acquire(self.root, path, True, len(DATA))
                    with self.assertRaisesRegex(ValueError, "wrong size"):
                        packages.acquire(self.root, path, True, 1)
                    with self.assertRaisesRegex(ValueError, "offline input missing"):
                        packages.acquire(self.root, path.with_suffix(".missing"), True)

    def test_locked_artifact(self):
        cache = self.root/"cache"
        prefix = base.REPO + ARCH + "/"
        with patch.object(base, "run", self.curl):
            base.artifact(cache, self.root, base.HOST, base.HOST_URL, DIGEST, False)
            with self.assertRaisesRegex(ValueError, "unexpected SHA-256"):
                base.artifact(cache, self.root, packages.INDEX, prefix, "0"*64, False)
        self.assertEqual(self.urls, [base.HOST_URL + base.HOST, TUNA + f"main/{ARCH}/" + packages.INDEX])
        self.assertFalse((cache/packages.INDEX).exists())
        (cache/packages.INDEX).write_bytes(DATA)
        with patch.object(base, "download_url", side_effect=AssertionError):
            with self.assertRaisesRegex(ValueError, "unexpected SHA-256"):
                base.artifact(cache, self.root, packages.INDEX, prefix, "0"*64, True)

    def test_release_manifest_and_replay(self):
        name = f"alpine-minirootfs-{rootfs.VERSION}-{ARCH}.tar.gz"

        def run(*args):
            if args[0] == "curl":
                self.curl(*args)
            elif args[0] == "gpgv":
                return f"[GNUPG:] VALIDSIG {rootfs.KEY}\n".encode()
            else:
                self.assertEqual(args[0], "gpg")

        source = self.root/"online"
        with patch.dict(rootfs.TARGETS, {ARCH: (243, len(DATA), DIGEST)}), patch.object(rootfs, "run", run):
            _, manifest = rootfs.sources(ARCH, source, None)
            with patch.object(rootfs, "download_url", side_effect=AssertionError):
                _, replay = rootfs.sources(ARCH, self.root/"offline", source)
        self.assertEqual(manifest, replay)
        release = f"releases/{ARCH}/{name}"
        self.assertEqual(manifest["urls"][name], "https://dl-cdn.alpinelinux.org/alpine/v3.25/" + release)
        self.assertEqual(self.urls, [TUNA + release + ext for ext in ("", ".sha256", ".asc")]
                         + ["https://alpinelinux.org/keys/ncopa.asc"])


if __name__ == "__main__":
    unittest.main()
