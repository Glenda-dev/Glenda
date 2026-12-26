import unittest

import cuts


class RecoveryTests(unittest.TestCase):
    def test_quota_joins_original_races_with_both_disks(self):
        start = 0x5600000000001000
        won = [start + 11, start + 12]
        previous = None
        for phase in ("held", "replay"):
            logs = {1: b"", 2: b"", 3: b""}

            def add(node, line):
                logs[node] += f"GLENDA:BUDGET {line}\r\n".encode()

            for case, winner in enumerate(won):
                if phase == "held":
                    add(1, f"race case={case} winner=9:{winner} refused={winner ^ 1} "
                           f"locked={str(bool(case)).lower()}")
                add(3, f"{phase} id=3 plan={case} winner=9:{winner} phase={2 + case * 2} "
                       "free=0 use=0 permit=denied")
            for i in range(3):
                key = f"share={i} op=9:{start + i}"
                add(1, f"{phase} id=1 {key} phase={8 if i == 2 else 2} "
                       f"free=25769803776 pending={0 if i == 2 else 8589934592}")
                add(2, f"{phase} id=2 {key} phase={5 if i else 0} "
                       f"free={42949672960 if i else 34359738368} pending=0")
            for i in range(2):
                add(1, f"{phase} id=1 plan={i} reserved=2 free=0 use=0")
            result = cuts.verify_budget(logs, 9, previous)
            self.assertEqual(result["winners"], won)
            self.assertEqual(result["total_bytes"], 64 << 30)
            for node, old, new in (
                (1, b"pending=8589934592", b"pending=0"),
                (1, b"op=9:", b"op=8:"),
                (2, b"42949672960", b"42949672961"),
                (3, str(won[0]).encode(), str(won[0] ^ 1).encode()),
                (3, b"permit=denied", b"permit=granted"),
            ):
                with self.subTest(node=node, field=old, phase=phase), self.assertRaises(ValueError):
                    cuts.verify_budget({**logs, node: logs[node].replace(old, new, 1)}, 9, previous)
            with self.assertRaises(ValueError):
                cuts.verify_budget({**logs, 2: logs[2] * 2}, 9, previous)
            with self.assertRaises(ValueError):
                cuts.verify_budget(logs, 10, previous)
            previous = result

    def test_receipts_are_not_interchangeable(self):
        for recovered in (False, True):
            phase = "replay" if recovered else "held"
            logs = {1: b"", 2: b"", 3: b""}
            for index in range(16):
                name, actor = cuts.BOUNDARIES[index//2]
                for node in logs if recovered else [actor]:
                    op = 0x5600000000000064 + index
                    row = f"GLENDA:CUTS {phase} id={node} point={name} persisted={str(index % 2 != 0).lower()} op=9:{op}"
                    if recovered:
                        state, gen = cuts.STATES[node][index]
                        row += f" phase={state} generation={gen} serving=false"
                    logs[node] += (row + "\r\n").encode()
            self.assertEqual(cuts.verify(logs, 9, recovered), 16)
            with self.assertRaises(ValueError):
                cuts.verify(logs, 10, recovered)
            for bad in (b"", logs[1] * 2, logs[1].replace(b"commit", b"receipt", 1),
                        logs[1].replace(b"persisted=false", b"persisted=true", 1)):
                with self.assertRaises(ValueError):
                    cuts.verify({**logs, 1: bad}, 9, recovered)
            if recovered:
                for bad in (logs[3].replace(b"generation=41", b"generation=42", 1),
                            logs[3].replace(b"serving=false", b"serving=true", 1)):
                    with self.assertRaises(ValueError):
                        cuts.verify({**logs, 3: bad}, 9, True)
