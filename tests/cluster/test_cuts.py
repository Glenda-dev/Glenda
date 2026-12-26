import unittest

import cuts


class RecoveryTests(unittest.TestCase):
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
