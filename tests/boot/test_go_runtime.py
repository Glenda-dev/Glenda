"""Host-only checks for the versioned boot diagnostic transcript."""
import unittest

from go_runtime import (NOTIFY_EDGE, NOTIFY_WAKE, WATCH, WAKE, TICKETS, ENTRY, POLICY, EVENTS,
                        MARK, PINS, LOAD, MARKERS, SCAN, DECISION, KHANDLE, OWNER, SELECT, verify)

INDEX = "1" * 64
TIMING = " n=1000 ticks=1000 p50=1 p99=1 p999=1 max=1"


class DiagnosticTranscript(unittest.TestCase):
    @staticmethod
    def serial(events):
        lines = []
        scan = 0
        for event in events:
            if event in NOTIFY_EDGE:
                oid = (1073742053, 1073742053, 1073742069)[NOTIFY_EDGE.index(event)]
                event = event.replace(" bits=", f" ticket=7 oid={oid} bits=")
            if event in NOTIFY_WAKE:
                args = ("principal=16398 blocked=6 ticket=7 armed=21000 until=24000 wake=24500 cutoff=30000 idle=21100 fired=24100",
                        "principal=16398 blocked=10 ticket=7 armed=25000 until=28000 wake=26000 cutoff=30000 idle=0 fired=0",
                        "principal=16399 blocked=6 ticket=7 armed=32000 until=38000 wake=33000 cutoff=40000 idle=0 fired=0")
                event = event.replace(" reason=", " " + args[NOTIFY_WAKE.index(event)] + " reason=")
                event += " ticks=1000 hz=1000000000"
            if event in WATCH:
                oid = (1073742021, 1073742021, 1073742037)[WATCH.index(event)]
                event = event.replace(" bits=", f" ticket=5 oid={oid} bits=")
            if event in WAKE:
                args = ("principal=16396 blocked=6 ticket=5 armed=1000 until=4000 wake=4500 cutoff=10000 idle=1100 fired=4100",
                        "principal=16396 blocked=10 ticket=5 armed=5000 until=8000 wake=6000 cutoff=10000 idle=0 fired=0",
                        "principal=16397 blocked=6 ticket=5 armed=12000 until=18000 wake=13000 cutoff=20000 idle=0 fired=0")
                event = event.replace(" reason=", " " + args[WAKE.index(event)] + " reason=")
                event += " ticks=1000 hz=1000000000"
            if event in TICKETS:
                event += (" slots=256 last=619 remove=no_resource consumed=256",
                          " id=1073741968 ticket=620 revoke=621 sole=busy bound=busy claim=denied wait=timeout",
                          " ticket=620 polls=2 finish=1 mixed=drained old=stale")[TICKETS.index(event)]
            if event in ENTRY:
                t = (ENTRY.index(event)+1)*10000000
                charged = 2000000 if event == ENTRY[1] else 1000
                event += (f" due={t} start={t+1} end={t+charged+2000} ready={t+charged+3000} expires={t+charged+4000}"
                          f" charged={charged} hz=1000000000 irq=1 denied=1 reject={t+300}"
                          f" next={t+500} retry={t+501}")
            if event in DECISION:
                event += " cursor=0 " + (
                    "tasks=16387,0 pages=1,0 task=16387 page=1",
                    "tasks=16394,16395 pages=2,3 task=16394 page=2",
                    "tasks=16388,16395 pages=0,3 task=16395 page=3",
                    "tasks=16388,0 pages=0,0 task=0 page=0",
                    "tasks=16388,0 pages=0,0 task=16388 page=0")[DECISION.index(event)]
            if event == SCAN:
                event = event.replace("scan", str(16394+scan))
                scan += 1
            if event == "GLENDA:GO_ID":
                event += " machine=183 index=" + INDEX
            if event.startswith("GLENDA:NATIVE_SLICE "):
                if event.endswith(("principal=16396 seq=9", "principal=16398 seq=9")):
                    event += " run_ns=1000 wall_ns=1250"
                elif event == POLICY[1] and ENTRY[1] in events:
                    event += " run_ns=2000000 wall_ns=3000000"
                else:
                    event += " run_ns=1000 wall_ns=3000"
            if event.startswith("GLENDA:GO_METRIC "):
                event += TIMING
            if event.startswith("GLENDA:GO_RETIRE "):
                event += " tables=65536 scrubbed=3276800"
            lines.append(event)
        return ("Glenda boot cpus=1\r\n" + "\r\n".join(lines) + "\r\n").encode()

    def test_sleep_result_and_reactivation(self):
        serial = self.serial(MARKERS)
        for before, after in [
            (b"ticket=7 oid=1073742053", b"ticket=5 oid=1073742053"),
            (b"oid=1073742069", b"oid=1073742053"),
            (b"status=-12 matched=0", b"status=0 matched=0"),
            (b"seq=2 status=0 matched=4", b"seq=2 status=0 matched=2"),
            (b"matched=4 observed=2", b"matched=4 observed=1"),
            (b"status=-6 matched=0", b"status=-6 matched=4"),
            (b"bits=0 seq=2 pins=0", b"bits=0 seq=2 pins=1"),
            (b"wake=26000 cutoff=30000", b"wake=26000 cutoff=30001"),
            (b"wake=26000 cutoff=30000", b"wake=28000 cutoff=30000"),
            (b"fired=24100", b"fired=23999"),
            (b"reason=signal", b"reason=complete"),
            (b"signalled=1", b"signalled=2"),
            (b"16398 seq=13 run_ns=1000 wall_ns=3000", b"16398 seq=13 run_ns=1000 wall_ns=4001"),
        ]:
            self.assertIn(before, serial)
            with self.subTest(before=before), self.assertRaises(RuntimeError):
                verify(serial.replace(before, after, 1), "aarch64", INDEX)

    def test_complete(self):
        metrics = verify(self.serial(MARKERS), "aarch64", INDEX)
        self.assertEqual([m["kind"] for m in metrics], ["immediate", "suspend", "repark", "wave", "gc"] * 2)

    def test_native_khandle_follows_owner_retirement(self):
        i = MARKERS.index(KHANDLE)
        self.assertEqual(MARKERS[i-1], OWNER[1])
        self.assertEqual(MARKERS[:i] + MARKERS[i+1:], EVENTS[20])
        for misplaced in (MARKERS[:i-1] + (KHANDLE, OWNER[1]) + MARKERS[i+1:],
                          MARKERS[:i] + (KHANDLE,) + MARKERS[i:],
                          MARKERS[:i] + MARKERS[i+1:i+2] + (KHANDLE,) + MARKERS[i+2:]):
            with self.assertRaises(RuntimeError):
                verify(self.serial(misplaced), "riscv64", INDEX)
        for field in KHANDLE.split()[1:]:
            replacement = field.split("=")[0] + "=0"
            changed = KHANDLE.replace(field, replacement)
            with self.subTest(field=field), self.assertRaises(RuntimeError):
                verify(self.serial(MARKERS[:i] + (changed,) + MARKERS[i+1:]), "x86_64", INDEX)

    def test_wait_load_and_rate(self):
        added = LOAD + ("GLENDA:GO_METRIC repark", "GLENDA:GO_METRIC wave")
        self.assertEqual(tuple(line for line in EVENTS[20] if line not in added), EVENTS[19])
        self.assertEqual(len(LOAD), 4)
        serial = self.serial(MARKERS)
        metrics = verify(serial, "aarch64", INDEX)
        for row in metrics:
            self.assertEqual(row["hz"], 10**9)
            if row["kind"] == "gc":
                self.assertNotIn("completions", row)
            else:
                width = 16 if row["kind"] == "wave" else 1
                self.assertEqual(row["completions"], 1000*width)
                self.assertEqual(row["completions_per_second"], width*10**9)
        old = verify(self.serial(EVENTS[19]), "aarch64", INDEX, version=19)
        self.assertEqual(len(old), 6)
        self.assertTrue(all("hz" not in row for row in old))

    def test_reject_changed_wait_load(self):
        for i, line in enumerate(LOAD):
            index = MARKERS.index(line)
            self.assertEqual(MARKERS[index-1], "GLENDA:GO_METRIC " + line.split()[1])
            for j in (index-1, index+1, MARKERS.index(LOAD[(i+2) % 4])):
                events = list(MARKERS)
                events[index], events[j] = events[j], events[index]
                with self.subTest(line=line, swap=j), self.assertRaises(RuntimeError):
                    verify(self.serial(events), "aarch64", INDEX)
            for field in line.split()[2:]:
                key, value = field.split("=")
                events = list(MARKERS)
                events[index] = line.replace(field, f"{key}={int(value)+1}")
                with self.subTest(line=line, field=field), self.assertRaises(RuntimeError):
                    verify(self.serial(events), "aarch64", INDEX)
        for kind in ("repark", "wave"):
            old = ("GLENDA:GO_METRIC " + kind + TIMING).encode()
            serial = self.serial(MARKERS)
            self.assertIn(old, serial)
            for wrong in (old.replace(b"ticks=1000", b"ticks=0"),
                          old.replace(b"p999=1", b"p999=2")):
                with self.assertRaises(RuntimeError):
                    verify(serial.replace(old, wrong, 1), "aarch64", INDEX)

    def test_native_deadlines(self):
        serial = self.serial(MARKERS)
        slices = []
        verify(serial, "aarch64", INDEX, slices=slices)
        self.assertEqual(len(slices), 38)
        self.assertEqual([(s["principal"], s["seq"]) for s in slices[-6:]],
                         [(p, seq) for seq in (29, 33, 37) for p in (16392, 16391)])
        self.assertEqual(slices[17]["principal"], slices[19]["principal"])
        for before, after in [(b"seq=9", b"seq=5"), (b"run_ns=1000", b"run_ns=0"),
                              (b"wall_ns=3000", b"wall_ns=999"),
                              (b"wall_ns=3000", b"wall_ns=2000000000"),
                              (b"run_ns=1000 wall_ns=3000", b"run_ns=64000000 wall_ns=65000000")]:
            with self.subTest(after=after), self.assertRaises(RuntimeError):
                verify(serial.replace(before, after, 1), "aarch64", INDEX)

    def test_reject_late_writes_repeated_wakes_and_budget_reset(self):
        serial = self.serial(MARKERS)
        for before, after in [(b"wait=6", b"wait=4"), (b"enqueue=0", b"enqueue=1"),
                              (b"claim=0", b"claim=1"), (b"resume=0", b"resume=1"),
                              (b"pins=0", b"pins=1"), (b"reuse=2", b"reuse=1"),
                              (b"seq=25", b"seq=21"), (b"result=59", b"result=53"),
                              (b"wall_ns=3000", b"wall_ns=180000000")]:
            self.assertIn(before, serial)
            with self.subTest(before=before), self.assertRaises(RuntimeError):
                verify(serial.replace(before, after), "aarch64", INDEX)

    def test_claim_before_abandon_and_discard_before_final_drain(self):
        serial = self.serial(MARKERS)
        for before, after in [
            (b"16392 seq=33", b"16391 seq=33"),
            (b"ABANDON wait=8", b"ABANDON wait=6"),
            (b"claim=1 roots=0", b"claim=0 roots=0"),
            (b"roots=0 resume=0", b"roots=1 resume=0"),
            (b"roots=0 resume=0", b"roots=0 resume=1"),
            (b"DISCARD wait=8", b"DISCARD wait=6"),
            (b"reply=1 collect=1", b"reply=2 collect=1"),
            (b"collect=1 stale=1", b"collect=0 stale=1"),
            (b"stale=1 resume=0", b"stale=0 resume=0"),
            (b"stale=1 resume=0", b"stale=1 resume=1"),
            (b"16391 seq=37", b"16391 seq=33"),
            (b"reply=3 collect=4", b"reply=2 collect=4"),
            (b"abandon=1 pins=0", b"abandon=0 pins=0"),
            (b"abandon=1 pins=0", b"abandon=1 pins=1"),
        ]:
            self.assertIn(before, serial)
            with self.subTest(before=before, after=after), self.assertRaises(RuntimeError):
                verify(serial.replace(before, after, 1), "aarch64", INDEX)
        for prefix in ("GLENDA:NATIVE_ABANDON", "GLENDA:NATIVE_DISCARD"):
            i = next(i for i, line in enumerate(MARKERS) if line.startswith(prefix))
            early = MARKERS[:i-1] + (MARKERS[i], MARKERS[i-1]) + MARKERS[i+1:]
            with self.subTest(prefix=prefix), self.assertRaises(RuntimeError):
                verify(self.serial(early), "aarch64", INDEX)

    def test_select_on_final_sender_permit(self):
        start = MARKERS.index("GLENDA:NATIVE_DISCARD wait=8 reply=1 collect=1 stale=1 resume=0") + 1
        end = MARKERS.index("GLENDA:NATIVE_SLICE principal=16391 seq=37")
        self.assertEqual(end - start, 6)
        self.assertEqual(tuple(line for line in EVENTS[17] if line not in SELECT), EVENTS[16])
        slices = []
        verify(self.serial(MARKERS), "aarch64", INDEX, slices=slices)
        self.assertEqual(len(slices), 38)
        for i in range(start, end+1):
            swapped = MARKERS[:i-1] + (MARKERS[i], MARKERS[i-1]) + MARKERS[i+1:]
            with self.subTest(position=i), self.assertRaises(RuntimeError):
                verify(self.serial(swapped), "aarch64", INDEX)
        for extra in ("GLENDA:NATIVE_SELECT wait=22 winner=send index=1 value=31 result=42",
                      "GLENDA:NATIVE_SLICE principal=16391 seq=41", "GLENDA:CHAIN_CALL"):
            with self.subTest(extra=extra), self.assertRaises(RuntimeError):
                verify(self.serial(MARKERS[:end] + (extra,) + MARKERS[end:]), "aarch64", INDEX)

    def test_select_winners_and_cleanup(self):
        serial = self.serial(MARKERS)
        for before, after in [
            (b"wait=12 winner=send", b"wait=10 winner=send"),
            (b"send index=1 value=31 result=42", b"send index=2 value=31 result=42"),
            (b"timer index=2 resume=0", b"timer index=2 resume=1"),
            (b"cancel index=3 resume=0", b"timer index=3 resume=0"),
            (b"buffer index=1 value=37", b"buffer index=1 value=31"),
            (b"closed index=1 value=0 result=11", b"closed index=1 value=0 result=0"),
            (b"registrations=20", b"registrations=19"), (b"wakes=5", b"wakes=6"),
            (b"resumed=3", b"resumed=4"), (b"retired=2", b"retired=1"),
            (b"roots=0 stale=denied", b"roots=1 stale=denied"),
            (b"roots=0 stale=denied", b"roots=0 stale=allowed"),
        ]:
            self.assertIn(before, serial)
            with self.subTest(before=before), self.assertRaises(RuntimeError):
                verify(serial.replace(before, after, 1), "aarch64", INDEX)

    def test_pause_policy_ordering_and_resources(self):
        serial = self.serial(MARKERS)
        for before, after in [(b"ordinary=0", b"ordinary=1"), (b"cache=0", b"cache=1"),
                              (b"task=16394", b"task=16395"), (b"page=3", b"page=2"),
                              (b"tasks=16388,16395", b"tasks=16394,16395"),
                              (b"task=0 page=0", b"task=16388 page=0"),
                              (b"principal=16394", b"principal=16395"),
                              (b"round=1 cursor=0", b"round=1 cursor=1"),
                              (b"scrubbed=3", b"scrubbed=2")]:
            self.assertIn(before, serial)
            with self.subTest(before=before), self.assertRaises(RuntimeError):
                verify(serial.replace(before, after, 1), "aarch64", INDEX)

    def test_reservation_calendar_and_settlement(self):
        serial = self.serial(MARKERS)
        for before, after in [(b"refs=1", b"refs=2"), (b"ns=2000000 period", b"ns=3000000 period"),
                              (b"start=10000001", b"start=9999999"),
                              (b"charged=1000", b"charged=900"),
                              (b"due=20000000", b"due=10000000"),
                              (b"retry=20000501", b"retry=20000499"),
                              (b"next=20000500", b"next=20000490"),
                              (b"denied=1", b"denied=15"),
                              (b"expires=10005000", b"expires=12005000"),
                              (b"hz=1000000000", b"hz=0"),
                              (b"live=0", b"live=1"), (b"irq=1", b"irq=0")]:
            self.assertIn(before, serial)
            with self.subTest(before=before), self.assertRaises(RuntimeError):
                verify(serial.replace(before, after), "aarch64", INDEX)

    def test_unreserve_tickets(self):
        serial = self.serial(MARKERS)
        for before, after in [(b"slots=256", b"slots=255"), (b"last=619", b"last=618"),
                              (b"last=619", b"last=18446744073709551615"),
                              (b"consumed=256", b"consumed=255"),
                              (b"revoke=621", b"revoke=620"), (b"sole=busy", b"sole=ok"),
                              (b"claim=denied", b"claim=ok"), (b"wait=timeout", b"wait=again"),
                              (b"ticket=620 polls=2", b"ticket=621 polls=2"),
                              (b"finish=1", b"finish=2"), (b"mixed=drained", b"mixed=pending")]:
            self.assertIn(before, serial)
            with self.subTest(before=before), self.assertRaises(RuntimeError):
                verify(serial.replace(before, after), "aarch64", INDEX)

    def test_future_ticket_wait(self):
        serial = self.serial(MARKERS)
        for before, after in [(b"fired=4100", b"fired=3999"), (b"idle=1100", b"idle=0"),
                              (b"seq=13 run_ns=1000 wall_ns=3000", b"seq=13 run_ns=1000 wall_ns=4001"),
                              (b"wall_ns=1250", b"wall_ns=1501"),
                              (b"blocked=10", b"blocked=6"), (b"wake=6000", b"wake=8000"),
                              (b"wake=13000", b"wake=18000"), (b"ticks=1000 hz", b"ticks=900 hz"),
                              (b"ticket=5 armed=5000", b"ticket=6 armed=5000"),
                              (b"wake=6000 cutoff=10000", b"wake=6000 cutoff=11000"),
                              (b"reason=revoked", b"reason=complete"), (b"resumed=2", b"resumed=3")]:
            self.assertIn(before, serial)
            with self.subTest(before=before), self.assertRaises(RuntimeError):
                verify(serial.replace(before, after), "aarch64", INDEX)

    def test_watch_binding_and_sequence(self):
        serial = self.serial(MARKERS)
        for before, after in [(b"ticket=5 oid=", b"ticket=7 oid="),
                              (b"oid=1073742021", b"oid=1073742037"),
                              (b"bits=4 seq=2", b"bits=2 seq=2"),
                              (b"bits=0 seq=1", b"bits=1 seq=2"),
                              (b"bits=0 seq=4", b"bits=0 seq=3"),
                              (b"WATCH_EXIT principal=16397", b"WATCH_EXIT principal=16396")]:
            self.assertIn(before, serial)
            with self.subTest(before=before), self.assertRaises(RuntimeError):
                verify(serial.replace(before, after, 1), "aarch64", INDEX)

    def test_legacy_is_explicit(self):
        for version, events in EVENTS.items():
            verify(self.serial(events), "aarch64", INDEX, version=version)
            for other in EVENTS:
                if version != other:
                    with self.assertRaises(RuntimeError):
                        verify(self.serial(events), "aarch64", INDEX, version=other)

    def test_parked_marking_per_generation(self):
        self.assertEqual(tuple(line for line in EVENTS[18] if line not in MARK), EVENTS[17])
        self.assertEqual(len(MARK), 16)
        for n, marker in enumerate(MARK, 1):
            i = MARKERS.index(marker)
            self.assertEqual(MARKERS[i-1], "GLENDA:GO_RESUSPEND roots=1")
            self.assertTrue(MARKERS[i+1].startswith("GLENDA:GO_TRANSFER "))
            for j in (i-1, i+1, MARKERS.index(MARK[n % 16])):
                events = list(MARKERS)
                events[i], events[j] = events[j], events[i]
                with self.subTest(generation=n, swap=j), self.assertRaises(RuntimeError):
                    verify(self.serial(events), "aarch64", INDEX)
        i = MARKERS.index(MARK[-1])
        for field in MARK[-1].split()[1:]:
            name, value = field.split("=")
            events = list(MARKERS)
            events[i] = events[i].replace(field, f"{name}={int(value)+1}")
            with self.subTest(field=field), self.assertRaises(RuntimeError):
                verify(self.serial(events), "aarch64", INDEX)

    def test_external_pins_per_generation(self):
        self.assertEqual(tuple(line for line in EVENTS[19] if line not in PINS), EVENTS[18])
        self.assertEqual(len(PINS), 16)
        for n, marker in enumerate(PINS, 1):
            i = MARKERS.index(marker)
            self.assertEqual(MARKERS[i-1], "GLENDA:GO_RETURN result=42 release=1")
            self.assertTrue(MARKERS[i+1].startswith("GLENDA:GO_GC "))
            for j in (i-1, i+1, MARKERS.index(PINS[n % 16])):
                events = list(MARKERS)
                events[i], events[j] = events[j], events[i]
                with self.subTest(generation=n, swap=j), self.assertRaises(RuntimeError):
                    verify(self.serial(events), "aarch64", INDEX)
        for marker in PINS[:2]:
            for field in marker.split()[1:]:
                name, value = field.split("=")
                wrong = ("callback" if value == "reader" else "reader") if name == "busy" else str(int(value)+1)
                events = list(MARKERS)
                events[MARKERS.index(marker)] = marker.replace(field, f"{name}={wrong}")
                with self.subTest(field=field), self.assertRaises(RuntimeError):
                    verify(self.serial(events), "aarch64", INDEX)

    def test_retirement_footprint(self):
        serial = self.serial(MARKERS)
        for before, after in [(b"tables=65536", b"tables=69632"),
                              (b"tables=65536", b"tables=65535"),
                              (b"scrubbed=3276800", b"scrubbed=0"),
                              (b"generation=16", b"generation=15")]:
            with self.assertRaises(RuntimeError):
                verify(serial.replace(before, after, 1), "aarch64", INDEX)

    def test_changed_identity_or_timing(self):
        serial = self.serial(MARKERS)
        for before, after in [(b"binding=1", b"binding=0"), (b"receive=3", b"receive=2"),
                              (b"collect=4", b"collect=3"), (b"result=53", b"result=42"),
                              (b"principal=16392", b"principal=16391"), (b"saved=1", b"saved=0"), (b"ticket=1", b"ticket=0"),
                              (b"resumed=1", b"resumed=0"), (b"drained=2", b"drained=1"),
                              (b"gc=2", b"gc=0"), (b"repark=1", b"repark=0"),
                              (b"threads=2", b"threads=1"), (b"progress=1", b"progress=0"),
                              (b"tls=2", b"tls=1"), (b"result=42", b"result=11"),
                              (b"tls=1", b"tls=0"), (b"drained=1", b"drained=0"),
                              (b"machine=183", b"machine=62"), (INDEX.encode(), b"2"*64),
                              (b"n=1000", b"n=999"), (b"ticks=1000", b"ticks=500"),
                              (b"p999=1", b"p999=2"), (b"p50=1", b"p50=0"),
                              (b"replies=1", b"replies=2"), (b"guards=3", b"guards=2"),
                              (b"shadow=2", b"shadow=1"), (b"resume=1", b"resume=0")]:
            with self.subTest(before=before), self.assertRaises(RuntimeError):
                verify(serial.replace(before, after, 1), "aarch64", INDEX)

    def test_incomplete_or_replayed(self):
        for i, event in enumerate(MARKERS):
            with self.subTest(event=event):
                with self.assertRaises(RuntimeError):
                    verify(self.serial(MARKERS[:i] + MARKERS[i+1:]), "aarch64", INDEX)
                with self.assertRaises(RuntimeError):
                    verify(self.serial(MARKERS + (event,)), "aarch64", INDEX)

    def test_bad_order_or_failure(self):
        for events in [MARKERS[::-1], MARKERS + ("GLENDA:FAIL late",),
                       MARKERS + ("GLENDA:CARRIER_TIMEOUT principal=16387",),
                       MARKERS + ("GLENDA:CARRIER_WINDOW now=100 end=99",),
                       MARKERS + ("GLENDA:CARRIER_CLOCK auth=1 first_end=2",),
                       MARKERS + ("GLENDA:CARRIER_INVARIANT line=1",),
                       MARKERS + ("GLENDA:MODULE execution",),
                       MARKERS + ("GLENDA:GO_RETURN result=41 release=1",)]:
            with self.assertRaises(RuntimeError):
                verify(self.serial(events), "aarch64", INDEX)


if __name__ == "__main__":
    unittest.main()
