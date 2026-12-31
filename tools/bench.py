"""Measures a Minecraft server with bots: memory, processor time, tick times, chunks.

    python tools/bench.py --name levitas --dir <server folder> --port 25571 --out l.json \
        --ready "listening on" -- target/release/levitas.exe

Starts the server in its folder, lets bots join and fly (see crates/levitas-bench), asks
the server for its own tick times with `/tick query`, stops it, and writes the numbers as
JSON. `--generate` only flies the same ways once, so that the chunks are in the world. The
server must be in offline mode with creative as its game mode. Windows only: it reads the
memory and the processor time of the process from there. docs/BENCHMARKS.md says how the
published numbers were made.
"""
import argparse, ctypes, json, re, subprocess, sys, threading, time
from ctypes import wintypes
from pathlib import Path

BOTS = Path(__file__).resolve().parent.parent / "target/release/levitas-bench.exe"
HEIGHT = 130
MB = 1024 * 1024


class Counters(ctypes.Structure):
    _fields_ = [("cb", wintypes.DWORD), ("faults", wintypes.DWORD)] + [
        (n, ctypes.c_size_t)
        for n in ("peak_set", "set", "a", "b", "c", "d", "pagefile", "peak_pagefile", "private")
    ]


class Process:
    """A program with its output kept as lines."""

    def __init__(self, argv, cwd=None, log=None):
        self.p = subprocess.Popen(argv, cwd=cwd, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                  stderr=subprocess.STDOUT)
        self.lines, self.new, self.log = [], threading.Condition(), log
        threading.Thread(target=self.read, daemon=True).start()
        k = ctypes.WinDLL("kernel32", use_last_error=True)
        k.OpenProcess.restype = wintypes.HANDLE
        self.k, self.h = k, k.OpenProcess(0x1000 | 0x10, False, self.p.pid)

    def read(self):
        log = open(self.log, "wb") if self.log else None
        for raw in self.p.stdout:
            if log:
                log.write(raw); log.flush()
            line = re.sub(r"\x1b\[[0-9;]*m", "", raw.decode("utf-8", "replace")).rstrip()
            with self.new:
                self.lines.append(line); self.new.notify_all()
        with self.new:
            self.lines.append("(ended)"); self.new.notify_all()

    def send(self, line):
        self.p.stdin.write((line + "\n").encode()); self.p.stdin.flush()

    def wait(self, pattern, start, timeout):
        """The first match in the lines from `start` on."""
        end = time.monotonic() + timeout
        with self.new:
            at = start
            while True:
                while at < len(self.lines):
                    m = re.search(pattern, self.lines[at])
                    if m:
                        return m
                    if self.lines[at] == "(ended)":
                        sys.exit(f"ended while waiting for {pattern!r}: {self.lines[-6:]}")
                    at += 1
                left = end - time.monotonic()
                if left <= 0:
                    sys.exit(f"no {pattern!r} within {timeout} s; last: {self.lines[-5:]}")
                self.new.wait(left)

    def ask(self, line, pattern, timeout=150):
        start = len(self.lines)
        self.send(line)
        return self.wait(pattern, start, timeout)

    def memory(self):
        """Megabytes in memory, and megabytes that are the process's own."""
        c = Counters(); c.cb = ctypes.sizeof(c)
        f = ctypes.WinDLL("psapi").GetProcessMemoryInfo
        if not f(wintypes.HANDLE(self.h), ctypes.byref(c), c.cb):
            sys.exit("cannot read the memory of the server")
        return round(c.set / MB, 1), round(c.private / MB, 1)

    def cpu(self):
        """Seconds of processor time used so far, on all cores."""
        t = [wintypes.FILETIME() for _ in range(4)]
        self.k.GetProcessTimes(wintypes.HANDLE(self.h), *map(ctypes.byref, t))
        return sum((x.dwHighDateTime << 32 | x.dwLowDateTime) for x in t[2:]) / 1e7


def order(bots, line, timeout=150):
    answer = bots.ask(line, r"^= (.*)", timeout).group(1)
    if answer.startswith("error"):
        sys.exit(f"{line}: {answer}")
    return answer


def ticks(server):
    """Average, P50, P95 and P99 of the last 100 ticks, in milliseconds."""
    start = len(server.lines)
    server.send("tick query")
    average = server.wait(r"Average time per tick: ([\d.]+)", start, 20).group(1)
    p = server.wait(r"P50: ([\d.]+)ms,? P95: ([\d.]+)ms,? P99: ([\d.]+)ms", start, 20)
    return [float(average), *map(float, p.groups())]


def watch(server, bots, seconds):
    cpu, stats, t0 = server.cpu(), order(bots, "stats").split(), time.monotonic()
    samples = []
    while time.monotonic() - t0 < seconds:
        time.sleep(5)
        samples.append(ticks(server))
    took = time.monotonic() - t0
    now = order(bots, "stats").split()
    set_, private = server.memory()
    mean = lambda i: round(sum(s[i] for s in samples) / len(samples), 2)
    return {
        "in_game": int(now[0]), "mspt": mean(0), "p50": mean(1), "p95": mean(2),
        "p99_worst": max(s[3] for s in samples), "ram_mb": set_, "private_mb": private,
        "cores": round((server.cpu() - cpu) / took, 3),
        "chunks_per_s": round((int(now[1]) - int(stats[1])) / took, 1),
        "mb_per_s": round((int(now[3]) - int(stats[3])) / MB / took, 2),
    }


def main():
    a = argparse.ArgumentParser()
    for n in ("--name", "--dir", "--ready", "--out"):
        a.add_argument(n, required=True)
    a.add_argument("--port", type=int, required=True)
    a.add_argument("--bots", default="10,25,50")
    a.add_argument("--seconds", type=int, default=25)
    a.add_argument("--generate", action="store_true")
    a.add_argument("command", nargs="+")
    a = a.parse_args()
    levels = [int(n) for n in a.bots.split(",")]

    t0 = time.monotonic()
    server = Process(a.command, cwd=a.dir, log=str(Path(a.out).with_suffix(".log")))
    bots = None
    try:
        server.wait(a.ready, 0, 180)
        result = {"name": a.name, "start_s": round(time.monotonic() - t0, 2)}
        bots = Process([str(BOTS), f"127.0.0.1:{a.port}"])
        for c in ("time set midnight", "gamerule advance_time false",
                  "gamerule advance_weather false", "weather clear"):
            server.send(c)
        time.sleep(10)
        result["0"] = watch(server, bots, 10)
        print(a.name, 0, result["0"], flush=True)
        for n in levels:
            before = int(order(bots, "stats").split()[0])
            order(bots, "fly off")
            order(bots, f"join {n}")
            for i in range(before, n):
                server.send(f"tp Bot{i} {(i % 8 - 4) * 320 + 8} {HEIGHT} {(i // 8 - 3) * 320 + 8}")
            time.sleep(2)
            order(bots, "fly on")
            time.sleep(40 if a.generate else 15)
            result[str(n)] = watch(server, bots, a.seconds)
            print(a.name, n, result[str(n)], flush=True)
        server.send("op Bot0")
        order(bots, "fly off")
        time.sleep(5)
        for kind, x0 in (("saved", 6000), ("new", -12000 if a.generate else -6000)):
            took = [float(order(bots, f"load 0 {x0 + i * 500} {HEIGHT} 8")) for i in range(6)]
            result[f"load_{kind}_ms"] = took
            print(a.name, kind, took, flush=True)
        Path(a.out).write_text(json.dumps(result, indent=1))
    finally:
        if bots:
            bots.p.kill()
        t0 = time.monotonic()
        try:
            server.send("stop"); server.p.wait(90)
            print("stopped in", round(time.monotonic() - t0, 1), "s, code", server.p.returncode)
        except Exception as e:
            print("had to kill the server:", e); server.p.kill()


main()
