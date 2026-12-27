"""Capture bounded serial reads on one host clock, without guest clock arithmetic."""
from hashlib import sha256
import threading
import time

from evidence import require


class SerialClock:
    """The receive timestamps include UART, buffering and host scheduling delays."""

    def __init__(self, pipe, path):
        self.samples = []
        self.failure = None
        self.worker = threading.Thread(target=self.copy, args=(pipe, path))
        self.worker.start()

    def copy(self, pipe, path):
        try:
            with pipe, path.open("wb", buffering=0) as log:
                while data := pipe.readline(65536):
                    received = time.monotonic_ns()
                    if log.write(data) != len(data):
                        raise OSError("incomplete serial record")
                    self.samples.append([log.tell(), received])
        except BaseException as err:
            self.failure = err

    def finish(self, path):
        self.worker.join()
        if self.failure:
            raise self.failure
        return dict(samples=self.samples, sha256=sha256(path.read_bytes()).hexdigest())


def events(data, clock, markers):
    require(clock["sha256"] == sha256(data).hexdigest(), "serial recording changed")
    offset = last = 0
    result = {}
    for end, stamp in clock["samples"]:
        require(type(end) is int and type(stamp) is int and stamp >= last and stamp > 0
                and offset < end <= min(len(data), offset + 65536), "invalid serial clock")
        row = data[offset:end]
        require(b"\n" not in row[:-1] and (row.endswith(b"\n") or end == len(data)
                                          or len(row) == 65536), "shifted serial row")
        for name, marker in markers.items():
            if marker in row:
                require(name not in result and row.count(marker) == 1, f"repeated {name}")
                result[name] = stamp
        offset, last = end, stamp
    require(offset == len(data) and result.keys() == markers.keys(), "incomplete serial timing")
    return result
