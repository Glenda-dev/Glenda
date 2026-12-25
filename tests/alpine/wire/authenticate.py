"""Re-verify N2 downloads with pinned host apk and signed Mini trust roots."""

from pathlib import Path
import shutil
import subprocess
import tempfile

from prepare_base import native_apk, official_sources
from rootfs import DEFAULT, require, run, sha, sources
from wire import accept as external


def verify(directory, evidence, originals):
    """Use only trusted local tools and temporary copies of retained data.

    The directory is read-only. Run audit_artifacts first to bind the
    canonical filenames to the guest's successful verification and reboot.
    """
    retained = external.audit_artifacts(directory, evidence)
    arch = evidence["arch"]
    package = evidence["package"]
    paths = external.verified_paths(package)
    with tempfile.TemporaryDirectory(prefix="glenda-n2-") as tmp:
        stage = Path(tmp)
        mini, _ = sources(arch, stage/"source", DEFAULT/arch/"source")
        require(official_sources(arch, mini, DEFAULT/"packages"/arch) == originals,
                "official files do not match pinned Alpine inputs")
        host = native_apk(DEFAULT/"packages", stage, stage, offline=True)
        trust = stage/"trust"
        trust.mkdir()
        run("tar", "-xzf", mini, "-C", trust, "./etc/apk/keys")
        policy = [*host, "--root", trust, "--arch", arch, "--no-network", "--no-cache",
                  "--repositories-file", "/dev/null"]
        copies = []
        for path in paths:
            entry = retained["files"][path]
            dest = stage/Path(path).name
            shutil.copyfile(directory/entry["path"], dest)
            require(sha(dest) == entry["sha256"], "retained artifact changed during verification")
            copies.append(dest)
        log = run(*policy, "verify", *copies, stderr=subprocess.STDOUT)
        require(log.count(b": OK") == 3, "native apk did not verify every signature")
        # Ask apk to select the exact package from the two live indexes. The
        # only package available in the offline mirror is the retained APK.
        for i, index in enumerate(copies[1:]):
            repo = stage/f"repo{i}"/arch
            repo.mkdir(parents=True)
            index.rename(repo/"APKINDEX.tar.gz")
            shutil.copyfile(copies[0], repo/copies[0].name)
            policy.extend(["-X", repo.parent])
        selected = stage/"selected"
        selected.mkdir()
        run(*policy, "fetch", "--output", selected, "openssl=" + package["version"],
            stderr=subprocess.STDOUT)
        require(sha(selected/copies[0].name) == sha(copies[0]), "signed index selection mismatch")
