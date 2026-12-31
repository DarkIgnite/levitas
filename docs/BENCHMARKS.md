# Benchmarks

Levitas against [Leaf](https://github.com/Winds-Studio/Leaf), measured on 2026-12-31 and
2027-01-01 with the same bots, the same world and the same settings.

## Results

| | Players | Leaf | Levitas |
|---|---|---|---|
| **Memory** (working set) | 0 | 865 MB | **47 MB** |
| | 10 | 2,059 MB | **211 MB** |
| | 25 | 3,065 MB | **426 MB** |
| | 50 | 4,942 MB | **867 MB** |
| **Time per tick**, average | 0 | 0.45 ms | **0.0 ms** |
| | 10 | 22.2 ms | **7.2 ms** |
| | 25 | 56.7 ms | **33.0 ms** |
| | 50 | 130.5 ms | 131.8 ms |
| **Time per tick**, P95 | 10 | 25.4 ms | **9.4 ms** |
| | 25 | 62.4 ms | **43.0 ms** |
| | 50 | **148 ms** | 179 ms |
| **Processor cores** in use | 0 | 0.10 | **0.01** |
| | 10 | 1.02 | **0.54** |
| | 25 | 1.93 | **1.70** |
| | 50 | **2.29** | 2.59 |
| **Chunks sent** a second | 10 | 147 | 133 |
| | 25 | 340 | 333 |
| | 50 | 652 | 668 |
| **Start**, until players can join | | 10.4 s | **0.4 s** |
| **Stop**, with saving | | 16.9 s | **7.7 s** |
| **An area arrives**, saved (median of 6) | | **0.9 s** | 1.1 s |
| **An area arrives**, new terrain (median of 6) | | **2.7 s** | 4.3 s |
| the slowest of the 6 | | **3.3 s** | 13.3 s |

A server keeps its 20 ticks a second as long as a tick takes under 50 ms.

What this says:

- Levitas needs a sixth to a tenth of the memory, and less the fewer players there are.
- Up to 25 players flying apart it keeps 20 ticks a second, where Leaf no longer does.
- With 50 it does **not**: both servers are down to 7 or 8 ticks a second, and Levitas is no
  faster than Leaf. A world runs on one thread, and the largest part of its work is mobs.
  That is what parallel ticking is meant for.
- Making new terrain is slower than Leaf's, most of all the first time after a start.

## How it was measured

- One machine: Intel i5-12400F (6 cores, 12 threads), 32 GB of memory, Windows 11. Server
  and bots share it, and nothing else ran.
- Leaf 26.3-51 (`4bc9de2`) with its default settings on Java 25 with `-Xmx8G`. Levitas as of
  the commit that added this page.
- The same `server.properties` for both: view and simulation distance 8, creative, offline
  mode, no pause when empty.
- The world was made by Leaf (seed `levitas`). Levitas ran on a copy that it had opened and
  saved before, since Leaf leaves the light out of its chunks and working it out costs
  Levitas about 2 ms a chunk the first time. Each run started from a fresh copy.
- The bots (`crates/levitas-bench`) join, are spread over the world, and all fly on through
  terrain that was generated before. That is much heavier than players who build or farm in
  one place: every one of them has their own chunks and mobs, and new ones all the time.
- Tick times come from the server's own `/tick query`, memory and processor time from
  Windows. Loading is the time until a bot has all chunks around it after a teleport.

## What to keep in mind

- Leaf's numbers are of a single run. Levitas's are of the last of three, which were within
  a few milliseconds of each other up to 25 players.
- Java takes the memory it is given: with a smaller heap Leaf would use less, and collect
  garbage more often.
- What counts as part of a tick is up to each server. Levitas counts all the work of a world
  that came since the last tick; Leaf may do some of its own between ticks.
- Leaf does more in places, as Levitas has no plugins to serve.
- No player played: this is about load, not about how the game feels.

## Doing it again

```sh
cargo build --release --workspace
python tools/bench.py --name levitas --dir <server folder> --port 25571 --out levitas.json \
    --ready "listening on" -- <full path>/target/release/levitas.exe
```

`tools/bench.py` works on Windows only. Its head tells what the server folder needs.
