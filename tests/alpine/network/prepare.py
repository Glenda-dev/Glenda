"""Prepare an isolated mirror from signed Alpine artifacts and a one-run PKI."""

import gzip
import io
import json
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile
import zlib

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[3] / "tools/alpine"))
from prepare_base import HOST_SHA, LOCK, REPO, artifact, native_apk
from rootfs import DEFAULT, require, run, sha, sources

INDEX = "APKINDEX.tar.gz"
FILE = "file-5.48-r0.apk"
MAGIC = "libmagic-5.48-r0.apk"
PINS = {
    "x86_64": {
        FILE: "e6a970a657e0f766b0004e78a77a1b24ebb2ab04834570f88646edff96c4c807",
        MAGIC: "314efce49ce84bb2252acae71d558321a323a241ed1c60977aade312fde0e475",
    },
    "aarch64": {
        FILE: "799e8ec1e94511aa9ba31fe56107e25b2f08598c84c59c0d716b4bf79171380f",
        MAGIC: "263e5e6bb9f48f0d399ec1c70a57acde88b6c46767fbb25f4bcfe352a91ffbe1",
    },
    "loongarch64": {
        FILE: "25a31100e716506aafe1f4b38d9b99b05ae682d6b32e077b6c9bcfad2a99ed3c",
        MAGIC: "a89d46a2fccc993af881da9e786f7be229b71e1ae69d26dd90627e8165df42be",
    },
    "riscv64": {
        FILE: "bc856db66934a69d555abfa1f4b4248e6543b367619ade5cad72e1fbb913eb3b",
        MAGIC: "73b016dfbad54511402dbe03b6c4addb64c87b28fcba74d2d4cd6ee1e510249e",
    },
}


def corrupt_signature(data):
    """Flip one byte in the detached signature. Keep the signed part intact."""
    stream = zlib.decompressobj(31)
    first = bytearray(stream.decompress(data))
    require(stream.eof and stream.unused_data, "expected an Alpine v2 signature member")
    with tarfile.open(fileobj=io.BytesIO(first)) as tar:
        signature, = tar.getmembers()
        require(signature.name.startswith(".SIGN.") and signature.size > 0, "signature layout")
        first[signature.offset_data] ^= 1
    return gzip.compress(first, mtime=0) + stream.unused_data


def certificates(stage, out, trusted):
    ca = out / "test-ca.pem"
    server = out / "server.pem"
    key = out / "server.key"
    signer = stage / "ca.key"
    csr = stage / "server.csr"
    ext = stage / "extensions"
    ext.write_text("basicConstraints=critical,CA:FALSE\n"
                   "keyUsage=critical,digitalSignature,keyEncipherment\n"
                   "subjectKeyIdentifier=hash\nauthorityKeyIdentifier=keyid:always\n"
                   "extendedKeyUsage=serverAuth\nsubjectAltName=DNS:mirror.n1.test\n")
    common = ["openssl", "req", "-new", "-newkey", "rsa:2048", "-noenc", "-sha256"]
    run(*common, "-x509", "-days", "3", "-keyout", signer, "-out", ca,
        "-subj", "/CN=Glenda disposable N1 CA", "-addext", "basicConstraints=critical,CA:TRUE",
        "-addext", "subjectKeyIdentifier=hash",
        "-addext", "keyUsage=critical,keyCertSign,cRLSign", stderr=subprocess.PIPE)
    run(*common, "-keyout", key, "-out", csr, "-subj", "/CN=mirror.n1.test",
        stderr=subprocess.PIPE)
    key.chmod(0o600)
    run("openssl", "x509", "-req", "-in", csr, "-CA", ca, "-CAkey", signer, "-set_serial", "1",
        "-days", "2", "-extfile", ext, "-out", server, stderr=subprocess.PIPE)
    bundle = out / "ca-certificates.crt"
    bundle.write_bytes(trusted + b"\n" + ca.read_bytes())
    run("openssl", "verify", "-x509_strict", "-CAfile", bundle, "-verify_hostname", "mirror.n1.test", server)


def prepare(arch, out, offline):
    require(not out.exists(), "use a fresh fixture directory")
    out.parent.mkdir(parents=True, exist_ok=True)
    cache = DEFAULT / "packages"
    with tempfile.TemporaryDirectory(dir=out.parent) as tmp:
        stage = Path(tmp)
        result = stage / "result"
        result.mkdir(mode=0o700)
        archive, manifest = sources(arch, stage / "source", DEFAULT / arch / "source")
        apk = native_apk(cache, stage, result, offline)
        trust = stage / "trust"
        trust.mkdir()
        run("tar", "-xzf", archive, "-C", trust, "./etc/apk/keys")
        with tarfile.open(archive) as tar:
            db = tar.extractfile("./lib/apk/db/installed").read().decode()
            require("\nP:file\n" not in db and "\nP:libmagic\n" not in db, "packages already present")
            trusted = tar.extractfile("./etc/ssl/certs/ca-certificates.crt").read()
        repo = result / "main" / arch
        repo.mkdir(parents=True)
        lock = {INDEX: json.loads(LOCK.read_text())[arch][INDEX], **PINS[arch]}
        paths = [artifact(cache / arch, repo, name, REPO + arch + "/", digest, offline)
                 for name, digest in lock.items()]
        policy = [*apk, "--root", trust, "--arch", arch, "--no-network", "--no-cache",
                  "--repositories-file", "/dev/null", "-X", repo.parent]
        log = run(*policy, "verify", *paths, stderr=subprocess.STDOUT)
        require(log.count(b": OK") == 3, "incomplete signature verification")
        (result / "signatures.log").write_bytes(log)
        selected = stage / "selected"
        selected.mkdir()
        run(*policy, "fetch", "--output", selected, "file=5.48-r0", "libmagic=5.48-r0")
        for pkg in (FILE, MAGIC):
            require(sha(selected / pkg) == lock[pkg], "signed index package selection")
        for name in (INDEX, FILE):
            bad = result / "bad" / name
            bad.parent.mkdir(exist_ok=True)
            bad.write_bytes(corrupt_signature((repo / name).read_bytes()))
            rejected = subprocess.run([*policy, "verify", bad], stdout=subprocess.PIPE,
                                      stderr=subprocess.STDOUT)
            require(rejected.returncode != 0 and b"BAD signature" in rejected.stdout,
                    f"expected bad signature rejection for {name}")
            (result / (name + ".rejection.log")).write_bytes(rejected.stdout)
        certificates(stage, result, trusted)
        (result / "resolv.conf").write_text("nameserver 198.51.100.53\noptions attempts:1 timeout:2\n")
        for variant in ("main", "bad-index", "bad-package", "wrong"):
            host = "wrong" if variant == "wrong" else "mirror"
            prefix = "main" if variant == "wrong" else variant
            name = "repositories" if variant == "main" else "repositories." + variant
            (result / name).write_text(f"https://{host}.n1.test:18443/{prefix}\n")
        manifest.update(packages=lock, host_apk_sha256=HOST_SHA, origin=REPO + arch + "/",
                        guest="untested", local_ca_sha256=sha(result / "test-ca.pem"),
                        bundle_sha256=sha(result / "ca-certificates.crt"))
        (result / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")
        result.rename(out)
