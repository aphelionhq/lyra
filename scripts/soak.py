#!/usr/bin/env python3
"""Sample CPU and memory of a running Lyra and its WebKit processes (macOS).

Usage: scripts/soak.py [minutes]
CPU is the share of one core used since the previous sample. Memory is the physical footprint.
"""
import ctypes
import re
import subprocess
import sys
import time

MINUTES = int(sys.argv[1]) if len(sys.argv) > 1 else 40
libc = ctypes.CDLL(None)


def run(*args):
    return subprocess.run(args, capture_output=True, text=True).stdout


def seconds(text):
    total = 0.0
    for part in text.replace("-", ":").split(":"):
        total = total * 60 + float(part)
    return total


def owner(pid):
    """The app macOS holds responsible. Started from a terminal, that is the terminal for Lyra and its WebKit helpers."""
    return libc.responsibility_get_pid_responsible_for_pid(pid)


def sample(root):
    result = {}
    for line in run("ps", "-Axo", "pid=,time=,comm=").splitlines():
        pid, cpu, command = line.split(None, 2)
        pid_number = int(pid)
        webkit = "com.apple.WebKit." in command and pid_number > root and owner(pid_number) == owner(root)
        if pid_number == root or webkit:
            name = "Lyra" if pid_number == root else command.rsplit(".", 1)[-1]
            match = re.search(r"phys_footprint: ([\d.]+) (KB|MB|GB)", run("footprint", "-p", pid, "-f", "formatted"))
            memory = float(match[1]) * {"KB": 1 / 1024, "MB": 1, "GB": 1024}[match[2]] if match else 0
            result[pid] = (name, seconds(cpu), memory)
    return result


root = int(run("pgrep", "-xi", "lyra").split()[0])
before, started = sample(root), time.time()
print("minute  total_MB  total_CPU%  per process: MB/CPU%", flush=True)
for minute in range(1, MINUTES + 1):
    time.sleep(max(0, started + minute * 60 - time.time()))
    now = sample(root)
    rows = [(name, memory, (cpu - before.get(pid, (0, cpu))[1]) / 0.6) for pid, (name, cpu, memory) in now.items()]
    detail = "  ".join(f"{name} {memory:.0f}/{cpu:.1f}" for name, memory, cpu in sorted(rows))
    print(f"{minute:6}  {sum(r[1] for r in rows):8.0f}  {sum(r[2] for r in rows):10.1f}  {detail}", flush=True)
    before = now
