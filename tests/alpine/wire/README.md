# Live Ethernet evidence

For a complete run, prepare the serial system layer and authenticated network
probe first. Choose a unique output directory. The offline switch uses cached
build inputs while the guest still contacts the live public repository.

```sh
python3 tests/alpine/wire/accept.py aarch64 target/n2-new --offline
```

The runner checks the first boot, repeats execution on the same disk after
a clean reboot, and writes n2.json on success. Each boot retains commands,
exit codes, unfiltered syscall traces, serial output and a read-only filesystem
check. The install directory includes both captures and the guest TLS chain.
Use the following details for manual investigation.

`python3 tests/alpine/wire/build.py "$arch" --offline` builds /wire with
the authenticated target musl sysroot. Install target/alpine/$arch/wire
as /wire (0755) in a fresh test layer. Use 10.0.2.3 for DNS and stock
Alpine HTTPS repositories. Keep cdn.alpinelinux.org out of /etc/hosts.

Create `link = Link(directory)` from wire.link in a fresh run directory.
Use `link.args` in place of the network arguments on the single guest
QEMU command. Set `pass_fds=link.fds` on Popen. Call `link.start()` after
spawn and `link.finish()` after QEMU exits. Socket pairs carry Ethernet
frames between virtio-net and the same QEMU process's user network.
Only outbound SYNs to TCP port 443 are subject to loss. All from port
48001 and the first from another port are discarded. No DNS reply or
application content is synthesized. The harness requires an online host.

Run these commands in order and check each exit status in the guest.

```sh
route del default gw 10.0.2.2
/wire unreachable
route add default gw 10.0.2.2
/wire timeout
apk update
apk add openssl
date -u
openssl version
openssl s_client -connect cdn.alpinelinux.org:443 -servername cdn.alpinelinux.org -verify_hostname cdn.alpinelinux.org -verify_return_error -showcerts </dev/null
```

Call `wire.observe.observe(directory)` after shutdown, or run
`python3 tests/alpine/wire/observe.py "$directory"` on a glibc host with
libpcap. It correlates both pcap files and loss.jsonl by TCP source port,
destination and sequence number. It requires ARP for the gateway, matching
DNS A replies, no SYN for port 48000, repeated lost SYNs for 48001, and
a recovered handshake with the Alpine hostname in a TLS ClientHello.
Times in microseconds come from QEMU captures. The relay uses host
monotonic nanoseconds. The two clocks have separate origins.

Use the console log for musl's errors 101 and 110, elapsed guest time,
apk results, wall clock and the verified peer certificate chain. Keep the
observed public IP for each TLS connection. Several GETs can reuse one
TLS connection and several connections can use the same address. HTTP
paths are encrypted. Packet byte totals include any retransmitted bytes.

The automated runner also calls apk verify on both freshly cached indexes.
It independently downloads the chosen APK with apk fetch, checks its signature
inside Glenda, and compares the signed executable against the installed file.
The guest hashes both indexes, the archive, the database and the installed ELF
before and after reboot. The runner extracts the three signed archives from
the stopped first disk into `artifacts/`. They remain available after the
writable layer is removed. The offline auditor checks these bytes against
the hashes, architecture, version, executable mode and contents.

The full matrix runs `tests/alpine/audit.py` with `--authenticate`. This
additional step uses the locally cached signed Mini release and the pinned
host apk-tools package. It checks the baseline executable inventory and
verifies all three live downloads using Mini's keyring. Host apk must also
select the exact downloaded OpenSSL archive using only the two saved indexes
and local package bytes. Neither network access nor a second VM is needed.
Without this flag the auditor only checks consistency of the recorded guest
signature results and content. The raw report must remain private.

The syn.jsonl log and commands.jsonl use the same host monotonic clock. The
runner matches each observed TLS connection to a single command interval
and checks the tuple and sequence against the guest capture.
