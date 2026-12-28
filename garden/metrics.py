"""Linux host telemetry for the latest heartbeat. Never used for authorization."""

import json
import math
import os
import shutil
from pathlib import Path


def cpu_times(proc):
    fields = (proc / "stat").read_text().splitlines()[0].split()
    times = list(map(int, fields[1:9]))  # guest time is already counted in user time
    return sum(times), sum(times[3:5])


class Sampler:
    def __init__(self, disk, proc=Path("/proc")):
        self.disk, self.proc = disk, proc
        self.previous = cpu_times(proc)

    def sample(self):
        current = cpu_times(self.proc)
        elapsed = current[0] - self.previous[0]
        idle = current[1] - self.previous[1]
        self.previous = current
        cpu = round(100 * (1 - idle / elapsed), 1) if elapsed else None
        if cpu is not None:
            cpu = min(100, max(0, cpu))
        mem = {key: int(kb) * 1024 for key, kb, *_ in
               (line.split() for line in (self.proc / "meminfo").read_text().splitlines())
               if key in {"MemTotal:", "MemAvailable:"}}
        disk = shutil.disk_usage(self.disk)
        return dict(cores=os.cpu_count(), cpu=cpu, ram=[mem["MemTotal:"] - mem["MemAvailable:"], mem["MemTotal:"]],
                    disk=[disk.used, disk.total], load=[round(v, 2) for v in os.getloadavg()])


def encode(sample):
    if sample is None:
        return None
    if not isinstance(sample, dict) or set(sample) != {"cpu", "cores", "ram", "disk", "load"}:
        raise ValueError("Invalid metric fields")

    def number(x, high):
        return type(x) in (float, int) and 0 <= x <= high and math.isfinite(x)

    if (type(sample["cores"]) is not int or not 1 <= sample["cores"] <= 65536
            or sample["cpu"] is not None and not number(sample["cpu"], 100)
            or not isinstance(sample["load"], list) or len(sample["load"]) != 3
            or not all(number(v, 10**8) for v in sample["load"])):
        raise ValueError("Invalid CPU metrics")
    for key in ("ram", "disk"):
        pair = sample[key]
        if (not isinstance(pair, list) or len(pair) != 2 or not all(type(v) is int for v in pair)
                or not 0 <= pair[0] <= pair[1] < 2**64 or pair[1] == 0):
            raise ValueError("Invalid resource counters")
    return json.dumps(sample, allow_nan=False)
