# Serial Alpine base fixture

Starting with an authenticated Mini source directory under
`target/alpine/$arch/source`, run
`python3 tools/alpine/prepare_base.py "$arch"` on an x86-64 Arch build host.
The host needs its distro keyring, bsdtar, fakeroot, e2fsprogs, GNU tar,
OpenSSL and the tools required by the Mini verifier. The signed Arch
apk-tools archive and the signed Alpine packages are cached by digest.
Use `--offline` with a populated cache. The original signed index and
packages matter because the v3.25 mirror is rolling. A changed index
fails the lock check. The builder refuses to overwrite an existing layer.

The native apk client authenticates the locked v3.25 main index and APKs
against the Mini keyring. It installs alpine-base into the extracted root
with network, install scripts and commit hooks disabled. The host never
executes a target program. The installed database and package scripts
remain on the disk. The builder retains package bytes, verification logs,
package versions, configuration hashes and an initial volume digest under
`target/alpine/$arch/system`. The 256 MiB ext4 volume contains one filesystem
beginning at offset zero. Password salts, passwords, timestamps and volume
UUIDs vary across preparations.

The configured serial console runs the packaged getty on ttyS0 at 115200
with login authentication. Glenda has no graphical virtual terminals.
The stock securetty must already authorize ttyS0. Independent random
credentials for root and glenda (uid and gid 1000) are stored in the
private mode-0600 credentials.json. Keep this file out of transcripts.
The home directory for glenda has mode 0700. The fstab root is /dev/vda.

The following links select unchanged Alpine scripts.

| Runlevel | Services |
| --- | --- |
| sysinit | osclock, devfs, procfs, sysfs |
| boot | fsck, root, localmount, hostname, bootmisc, syslog |
| default | crond |
| shutdown | killprocs, mount-ro |

Glenda supplies the wall clock and virtual devices directly. Linux hardware
discovery, hotplug and kernel module loading are outside this profile.
The builder saves the original /etc/modules as modules.original and clears
the requests for af_packet and ipv6. It leaves the modules script intact.
The packaged modules service starts through OpenRC dependencies and its
started state is checked at login.

Run `python3 tests/guestbase/test_prepare.py` to rebuild in temporary
directories and verify metadata, service links and file contents against
the packages. Boot, login and service lifecycle require separate guest runs.

Hardware omissions follow the guest device profile.

| Omitted service | Reason |
| --- | --- |
| hwdrivers | Firmware supplies a fixed virtio device set. Driver selection happens before Linux userspace. |
| mdev | The guest device service owns /dev. There is no Linux uevent stream. |
| hwclock | The kernel already samples the hardware RTC and exports realtime to the persona. |
| networking | The network service supplies the configured IPv4 link, address and route when the network service starts. |
| swap | The single ext4 layer has no swap device. |
| savecache | The test fixture uses its writable persistent root directly. |

The default fixture tests cover ARM64 and RV64. To include AMD64 in a
host-only run, select all three cached inputs explicitly.

```sh
export GLENDA_TEST_ARCHES="riscv64 aarch64 x86_64"
python3 -B tests/alpine/test_host.py
python3 -B tests/guestbase/test_prepare.py
```

An explicit matrix requires the cached host apk. Missing requested
fixtures fail the run. Neither command boots a guest.
