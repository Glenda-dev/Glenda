"""Replay the physical placement and transport evidence of a three-guest trial."""

from hashlib import sha256
import json
import re

from fabric import APP, NIC, MACHINES

ISAS = {name: machine for machine, name in MACHINES}
NODES = ("1", "2", "3")
ETHERNET = ("tx_packets", "rx_packets", "tx_bytes", "rx_bytes")
OPS = ("send", "recv", "write", "read")
LINUX = "linux/arch/x86/boot/bzImage"
KERNEL = re.compile(rb"^(\d+) ISA\(s\), kernel FatELF SHA-256 ([a-f0-9]{64})$", re.M)


def require(ok, message):
    if not ok:
        raise ValueError(message)


def digest(data):
    return sha256(data).hexdigest()


def valid_id(value, digits=64):
    return (isinstance(value, str) and len(value) == digits
            and re.fullmatch("[0-9a-f]+", value) and int(value, 16) > 0)


def check_inputs(build):
    require(set(build) == {"revision", "launcher", "init"}
            and (build["revision"] is None or valid_id(build["revision"], 40))
            and valid_id(build["launcher"]) and set(build["init"]) == set(ISAS)
            and all(valid_id(v) for v in build["init"].values())
            and len(set(build["init"].values())) == 4, "invalid build identities")
    return build


def counters(row, names):
    return (row.keys() == set(names)
            and all(type(n) is int and 0 <= n < 1 << 64 for n in row.values()))


def check_adapter(node, record, samples, serial, profile):
    """Match interface samples with RNIC serial output and check each QP."""
    off, size = record["offset"], record["bytes"]
    require(size == NIC and off >= 0 and off % NIC == 0, "invalid RNIC BAR range")
    require(f"RNIC {node} offset={off} bytes={size}".encode() in serial
            and f"link rxe{node}/1 state ACTIVE physical_state LINK_UP netdev nic{node}".encode() in serial
            and b"src " in serial and f"10.87.1.{node}".encode() in serial
            and b"Linux (none) " in serial, f"missing RXE or route on node {node}")
    stats = re.findall(rb"^STATS (\d+) (\w+) (\d+)\r?$", serial, re.M)
    lanes = {f"{peer}.{kind}" for peer in NODES if peer != node for kind in (0, 1)}
    expected = []
    prior = None
    for name, phase in samples:
        row = phase[node]
        eth = row["ethernet"]
        require(counters(eth, ETHERNET) and set(row["lanes"]) == lanes, "invalid NIC counters")
        expected.extend((node.encode(), key.encode(), str(eth[key]).encode()) for key in ETHERNET)
        for lane, values in row["lanes"].items():
            require(counters(values, OPS), "invalid QP counters")
            if not profile or name == "start":
                require(not any(values.values()), f"unexpected RC transfer on {node}/{lane}")
            elif name == "active":
                require(values["send"] and values["recv"], "missing RC SEND/RECV")
                if lane.endswith(".1"):
                    require(values["write"] and values["read"], "missing RDMA WRITE/READ")
        if prior:
            require(all(eth[k] >= prior["ethernet"][k] for k in ETHERNET),
                    f"interface counters regressed on node {node}")
            if name == "active":
                require(all(eth[k] > prior["ethernet"][k] for k in ETHERNET),
                        "no Ethernet traffic during RC vectors")
            require(all(row["lanes"][l][k] >= prior["lanes"][l][k] for l in lanes for k in OPS),
                    "QP counters regressed")
        prior = row
    require(stats == expected, f"interface counter log mismatch on node {node}")
    start = samples[0][1][node]["ethernet"]
    return dict(ethernet={k: prior["ethernet"][k] - start[k] for k in ETHERNET},
                cq={op: sum(v[op] for v in prior["lanes"].values()) for op in OPS})


def check_fabric(data, serials, profile, evacuated, private=False):
    """RXE may be present for shared windows in TLS mode. Its QPs must stay idle."""
    app = data["app"]
    require((app["participants"], app["size"]) == (([], 0) if private else ([1, 2], APP)),
            "application placement")
    nodes = data["nodes"]
    require(set(nodes) == set(NODES), "missing adapter")
    windows = {app["id"], *(n["id"] for n in nodes.values())}
    require(len(windows) == 4 and all(valid_id(value, 32) for value in windows),
            "aliased or invalid window identity")
    require(valid_id(data[LINUX]) and valid_id(data["initrd"])
            and data["host"]["system"] == "Linux", "missing RXE build identity")
    require(data.get("source_adapter_stopped", False) is evacuated, "source adapter lifetime")
    phases = ["start"] + (["active"] if profile else [])
    if evacuated:
        phases.append("before-stop")
    phases.append("final")
    require(set(data["phases"]) == set(phases), "missing transport sample")
    samples = [(name, data["phases"][name]) for name in phases]
    for name, phase in samples:
        live = NODES[1:] if evacuated and name == "final" else NODES
        require(set(phase) == set(live), f"wrong live adapters at {name}")
    totals = {n: check_adapter(n, nodes[n], [(k, phase) for k, phase in samples if n in phase],
                               serials[n], profile) for n in NODES}
    return dict(app=app["id"], linux=data[LINUX], initrd=data["initrd"], totals=totals)


def check_build(raw, arch):
    builds = KERNEL.findall(raw)
    require(len(builds) == 1 and builds[0][0] == b"4"
            and f"/ release / {arch} from ".encode() in raw, "expected one release four-slice build")
    return builds[0][1].decode()


def check_member(raw, arch, node, member, profile, fabric, persona, private=False):
    require(isinstance(member["boot"], int) and member["boot"] > 0
            and str(member["leader"]) in NODES and member["term"] > 0
            and 0 < member["applied"] <= member["commit"] and member["version"] > 0
            and member["profile"] == profile, "invalid member state")
    details = " ".join(f"{k}={member[k]}" for k in
                       ("boot", "leader", "term", "commit", "applied", "version", "profile"))
    online = f"GLENDA:NODE online id={node} {details}".encode()
    vector = f"GLENDA:VECTORS verified node={node} profile={profile} count={4 + 8 * profile}".encode()
    require(online in raw and raw.count(vector) == 1, f"missing member/vector evidence on node {node}")
    require(b"Glenda UEFI: verified boot payloads" in raw
            and f"GLENDA:NATIVE machine={ISAS[arch]} GNA1=".encode() in raw,
            f"unexpected ISA or missing UEFI evidence on node {node}")
    if fabric:
        expected = f"GLENDA:FABRIC node={node} profile=2 RNIC={NIC} app={str(not private and node != '3').lower()} deferred"
        require(raw.count(expected.encode()) == 1, f"guest {node} window map mismatch")
    for peer in NODES:
        if peer == node:
            continue
        tag = f"member node={node} peer={peer} tls recovery=".encode()
        require(0 <= raw.find(tag + b"true") < raw.find(tag + b"false"),
                f"missing recovery and ordinary TLS on {node}/{peer}")
    fatal = (b"GLENDA:NODE failure", b"GLENDA:FAIL", b"native fault", b"fatal error:",
             b"Kernel panic", b"GLENDA:NATIVE EXIT")
    require(not any(x in raw for x in fatal) and (persona or b"linux-persona" not in raw),
            f"fatal or unexpected persona activity on node {node}")


def replay(folder, phase="fresh", evacuated=False, private=False):
    """Recheck boot and traffic for the selected phase without launching any guests."""
    files = {}

    def read(name):
        data = (folder / name).read_bytes()
        files[name] = digest(data)
        return data

    meta = json.loads(read("membership.json"))
    arch = meta["arch"]
    require(arch in ISAS and phase in ("fresh", "recovered"), "invalid platform or phase")
    members = meta["boots"][int(phase == "recovered")]
    require(set(members) == set(NODES) and len({m["boot"] for m in members.values()}) == 3
            and len({m["leader"] for m in members.values()}) == 1, "inconsistent membership")
    if phase == "recovered":
        require(all(members[n]["boot"] > meta["boots"][0][n]["boot"] for n in NODES),
                "stale boot after restart")
    profile = members["1"]["profile"]
    require(type(profile) is int and profile in (0, 1), "invalid transport profile")
    esp = meta["esp"][phase]
    require(set(esp) == set(NODES) and len(set(esp.values())) == 3
            and all(valid_id(v) for v in esp.values()), "invalid ESP identities")
    kernels = set()
    rxe = meta["rxe"].get(phase)
    for n in NODES:
        kernels.add(check_build(read(f"build-{phase}-{n}.log"), arch))
        persona = meta["workload"] in ("persona", "linux-nginx") and n != "3"
        check_member(read(f"{phase}-{n}.log"), arch, n, members[n], profile, bool(rxe), persona, private)
    require(len(kernels) == 1, "kernel differs between nodes")
    report = dict(arch=arch, profile=profile, kernel=kernels.pop(), qemu=meta["qemu"],
                  receipts=files, boots=[members[n]["boot"] for n in NODES])
    if rxe:
        serials = {n: read(f"rxe-{phase}/node{n}.log") for n in NODES}
        report["fabric"] = check_fabric(rxe, serials, profile, evacuated, private)
    else:
        require(not profile and meta["workload"] not in
                ("move", "move-claim", "move-queued", "nginx", "persona", "linux-nginx"),
                "missing isolated fabric")
    return report
