# Benchmarks

Levitas against [Leaf](https://github.com/Winds-Studio/Leaf), measured on 2026-12-31 and
2027-01-01 with the same bots, the same world and the same settings.

## Results

| | Players | Leaf | Levitas |
|---|---|---|---|
| **Memory** (working set) | 0 | 865 MB | **27 MB** |
| | 10 | 2,059 MB | **195 MB** |
| | 25 | 3,065 MB | **395 MB** |
| | 50 | 4,942 MB | **770 MB** |
| **Time per tick**, average | 0 | 0.45 ms | **0.0 ms** |
| | 10 | 22.2 ms | **3.2 ms** |
| | 25 | 56.7 ms | **13.1 ms** |
| | 50 | 130.5 ms | **31.8 ms** |
| **Time per tick**, P95 | 10 | 25.4 ms | **4.7 ms** |
| | 25 | 62.4 ms | **18.2 ms** |
| | 50 | 148 ms | **37.8 ms** |
| **Processor cores** in use | 0 | 0.10 | **0.00** |
| | 10 | 1.02 | **0.25** |
| | 25 | 1.93 | **0.86** |
| | 50 | 2.29 | **2.16** |
| **Chunks sent** a second | 10 | 147 | 133 |
| | 25 | 340 | 334 |
| | 50 | 652 | 672 |
| **Start**, until players can join | | 10.4 s | **0.3 s** |
| **Stop**, with saving | | 16.9 s | **2.5 s** |
| **An area arrives**, saved (median of 6) | | 0.9 s | **0.3 s** |
| **An area arrives**, new terrain (median of 6) | | 2.7 s | 2.8 s |
| the slowest of the 6 | | **3.3 s** | 4.4 s |

A server keeps its 20 ticks a second as long as a tick takes under 50 ms.

What this says:

- Levitas keeps 20 ticks a second with 50 players who all fly apart, with room to spare.
  Leaf no longer does with 25, and is down to 7 or 8 with 50. So the processor time at 50
  is for two and a half times as many ticks.
- It needs a sixth to a tenth of the memory, and less the fewer players there are.
- New terrain comes about as fast as Leaf's. The first time after a start is slower, as the
  places of all strongholds are worked out then.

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

## What made the difference

The first runs had 132 ms a tick with 50 players, and 2.59 cores. Since then, without
changing what happens in the game:

- Regions of a world that are far apart tick side by side (`world/regions.rs`).
- Within a region, the blocks that tick randomly are looked up on several threads.
- Mobs, items and blocks are found by where they are, in tables, not by going through all.
- Chunks and packets are packed with a third of the work, once for all who get them.
- Areas of new terrain share the chunks around their border, which each of them made for
  itself before. The nearest to a player comes first, and those that everybody left behind
  are not made.

A test ticks a world whole, in parts one after another, and in parts side by side, and
compares all packets and the world itself (`world/steady_tests.rs`, `world/regions.rs`).

## What to keep in mind

- Leaf's numbers are of a single run. So are Levitas's, after the
  work on parallel ticking; a run an hour before, which differed in how new terrain is
  queued only, had 40 ms a tick and 1.97 cores with 50 players. Take a quarter off or on.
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
