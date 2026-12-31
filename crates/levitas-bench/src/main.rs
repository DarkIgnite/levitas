//! Bots that join a server in offline mode, fly about and count what they are sent.
//!
//! `levitas-bench <address>` reads orders from its input, one per line, and answers each
//! with one line on its output (`tools/bench.py` drives it):
//!
//! - `join <n>`: have bots join until there are `n`; `ok` once all of them are in the game
//! - `fly <on|off>`: fly 150 blocks out and back at 10 blocks per second, or hover
//! - `do <bot> <command>`: that bot runs a command
//! - `load <bot> <x> <y> <z>`: that bot teleports itself (it must be an operator); the
//!   answer is how many milliseconds went by until it had every chunk within 7 chunks
//! - `stats`: bots in the game, chunks, packets and bytes received so far by all of them
//! - `show <on|off>`: print the chat and the boss bars that the first bot is sent
//! - `quit`

use std::collections::HashSet;
use std::io::Read;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::Arc;
use std::time::{Duration, Instant};

use levitas_protocol::{Reader, Writer, GAME_VERSION, PROTOCOL_VERSION};
use levitas_registry::packet::{configuration, login, play};
use tokio::io::{AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot};

type Failure = Box<dyn std::error::Error + Send + Sync>;

/// Chunks this near to where a bot was teleported must come for `load` to be over. The
/// corners of the square of the view distance are not sent by every server.
const NEAR: i32 = 7;

#[derive(Default)]
struct Shared {
    flying: AtomicBool,
    show: AtomicBool,
    alive: AtomicU64,
    chunks: AtomicU64,
    packets: AtomicU64,
    bytes: AtomicU64,
}

enum Order {
    Run(String),
    Load([f64; 3], oneshot::Sender<Duration>),
}

/// One end of a connection, with its compression.
struct Input {
    from: BufReader<OwnedReadHalf>,
    compressed: bool,
}

impl Input {
    async fn varint(&mut self) -> Result<i32, Failure> {
        let mut value = 0;
        for i in 0..5 {
            let byte = self.from.read_u8().await?;
            value |= i32::from(byte & 0x7f) << (7 * i);
            if byte & 0x80 == 0 {
                return Ok(value);
            }
        }
        Err("a VarInt that is too long".into())
    }

    /// The next packet, and how long it was on the wire. Of long packets only the start
    /// is unpacked: unpacking whole chunks for many bots would slow the server under test.
    async fn packet(&mut self) -> Result<(Vec<u8>, usize), Failure> {
        const START: u64 = 4096;
        let length = usize::try_from(self.varint().await?)?;
        let mut frame = vec![0; length];
        self.from.read_exact(&mut frame).await?;
        if !self.compressed {
            return Ok((frame, length));
        }
        let mut r = Reader::new(&frame);
        let unpacked = r.varint()?;
        let rest = &frame[length - r.remaining()..];
        if unpacked == 0 {
            return Ok((rest.to_vec(), length));
        }
        let mut packet = Vec::new();
        flate2::read::ZlibDecoder::new(rest)
            .take(START)
            .read_to_end(&mut packet)?;
        Ok((packet, length))
    }
}

struct Output {
    to: OwnedWriteHalf,
    compressed: bool,
}

impl Output {
    async fn send(&mut self, packet: Writer) -> Result<(), Failure> {
        let body = packet.into_bytes();
        // Nothing a bot sends is long enough to have to be compressed.
        let extra = usize::from(self.compressed);
        let mut frame = Vec::with_capacity(body.len() + 6);
        levitas_protocol::varint::write(&mut frame, i32::try_from(body.len() + extra)?);
        if self.compressed {
            frame.push(0);
        }
        frame.extend_from_slice(&body);
        self.to.write_all(&frame).await?;
        Ok(())
    }
}

struct Bot {
    index: usize,
    shared: Arc<Shared>,
    out: Output,
    at: [f64; 3],
    /// Where it was put, which it flies out from.
    home: [f64; 3],
    homeward: bool,
    /// Ticks since it stands still.
    still: u32,
    /// Whether the server has said where it stands; a client says nothing before that.
    placed: bool,
    /// The teleport it waits for: where to, since when, and whom to tell.
    load: Option<([f64; 3], Instant, oneshot::Sender<Duration>)>,
    got: HashSet<(i32, i32)>,
}

impl Bot {
    async fn play(
        mut self,
        mut input: Input,
        mut orders: mpsc::Receiver<Order>,
        mut joined: Option<oneshot::Sender<()>>,
    ) -> Result<(), Failure> {
        // Reading a packet cannot be cut off halfway, so it has a task of its own.
        let (tx, mut packets) = mpsc::channel(256);
        tokio::spawn(async move {
            loop {
                let packet = input.packet().await;
                let failed = packet.is_err();
                if tx.send(packet).await.is_err() || failed {
                    return;
                }
            }
        });
        let mut ticks = tokio::time::interval(Duration::from_millis(50));
        loop {
            tokio::select! {
                packet = packets.recv() => {
                    let (packet, length) = packet.ok_or("the connection ended")??;
                    self.shared.packets.fetch_add(1, Relaxed);
                    self.shared.bytes.fetch_add(length as u64, Relaxed);
                    if self.receive(&packet).await? {
                        if let Some(joined) = joined.take() {
                            let _ = joined.send(());
                        }
                    }
                }
                order = orders.recv() => match order.ok_or("no more orders")? {
                    Order::Run(command) => {
                        self.out
                            .send(Writer::packet(play::serverbound::CHAT_COMMAND).string(&command))
                            .await?;
                    }
                    Order::Load(to, done) => {
                        let [x, y, z] = to;
                        self.got.clear();
                        self.load = Some((to, Instant::now(), done));
                        self.out
                            .send(
                                Writer::packet(play::serverbound::CHAT_COMMAND)
                                    .string(&format!("tp @s {x} {y} {z}")),
                            )
                            .await?;
                    }
                },
                _ = ticks.tick() => self.tick().await?,
            }
        }
    }

    async fn tick(&mut self) -> Result<(), Failure> {
        if !self.placed {
            return Ok(());
        }
        if self.shared.flying.load(Relaxed) && self.load.is_none() {
            // Half a block per tick from where it is, which may be where the server put it
            // back to: away from home, each bot its own way, and home again.
            let away = [self.at[0] - self.home[0], self.at[2] - self.home[2]];
            let far = away[0].hypot(away[1]);
            if far >= 150.0 {
                self.homeward = true;
            } else if far < 1.0 {
                self.homeward = false;
            }
            let way = if self.homeward {
                [-away[0] / far, -away[1] / far]
            } else {
                let angle = self.index as f64 * 2.4;
                [angle.cos(), angle.sin()]
            };
            self.at[0] += way[0] * 0.5;
            self.at[2] += way[1] * 0.5;
            self.out.send(self.position()).await?;
        } else {
            // A client that stands still says where it is once a second.
            if self.still.is_multiple_of(20) {
                self.out.send(self.position()).await?;
            }
            self.still += 1;
        }
        self.out
            .send(Writer::packet(play::serverbound::CLIENT_TICK_END))
            .await
    }

    fn position(&self) -> Writer {
        Writer::packet(play::serverbound::MOVE_PLAYER_POS_ROT)
            .f64(self.at[0])
            .f64(self.at[1])
            .f64(self.at[2])
            .f32(0.0)
            .f32(0.0)
            .u8(0)
    }

    /// Handles a packet; true if it was the one that puts the bot into the world.
    async fn receive(&mut self, packet: &[u8]) -> Result<bool, Failure> {
        use play::{clientbound as c, serverbound as s};
        let mut r = Reader::new(packet);
        match r.varint()? {
            c::KEEP_ALIVE => {
                let id = r.i64()?;
                self.out.send(Writer::packet(s::KEEP_ALIVE).i64(id)).await?;
            }
            c::PING => {
                let id = r.i32()?;
                self.out.send(Writer::packet(s::PONG).i32(id)).await?;
            }
            c::CHUNK_BATCH_FINISHED => {
                // The most a client ever asks for, so that only the server sets the pace.
                self.out
                    .send(Writer::packet(s::CHUNK_BATCH_RECEIVED).f32(64.0))
                    .await?;
            }
            c::LEVEL_CHUNK_WITH_LIGHT => {
                self.shared.chunks.fetch_add(1, Relaxed);
                if self.load.is_some() {
                    self.got.insert((r.i32()?, r.i32()?));
                    self.check_load();
                }
            }
            c::PLAYER_POSITION => {
                let id = r.varint()?;
                let to = [r.f64()?, r.f64()?, r.f64()?];
                for _ in 0..3 {
                    r.f64()?;
                }
                r.f32()?;
                r.f32()?;
                let relative = r.i32()?;
                for (axis, to) in to.into_iter().enumerate() {
                    let base = if relative & (1 << axis) != 0 {
                        self.at[axis]
                    } else {
                        0.0
                    };
                    self.at[axis] = base + to;
                }
                // Since 26.3 a client says where the teleport put it.
                let accept = Writer::packet(s::ACCEPT_TELEPORTATION)
                    .varint(id)
                    .f64(self.at[0])
                    .f64(self.at[1])
                    .f64(self.at[2])
                    .f32(0.0)
                    .f32(0.0);
                self.out.send(accept).await?;
                // Its next tick says where it is: a second position in one tick gets it kicked.
                self.still = 0;
                // A correction on the way is not a new home.
                let first = !std::mem::replace(&mut self.placed, true);
                let moved = (0..3).any(|i| (self.at[i] - self.home[i]).abs() > 160.0);
                if first || moved || !self.shared.flying.load(Relaxed) {
                    self.home = self.at;
                }
                // Loaded, and flying, which a player in creative may.
                self.out.send(Writer::packet(s::PLAYER_LOADED)).await?;
                self.out
                    .send(Writer::packet(s::PLAYER_ABILITIES).u8(2))
                    .await?;
                return Ok(true);
            }
            c::START_CONFIGURATION => return Err("sent back to configuration".into()),
            c::DISCONNECT => return Err(format!("kicked: {}", text(packet, &r)).into()),
            c::SYSTEM_CHAT if self.showing() => {
                println!("chat {}", text(packet, &r));
            }
            c::BOSS_EVENT if self.showing() => {
                r.uuid()?;
                match r.varint()? {
                    0 => println!("bar add {}", bar_with_title(packet, &r)?),
                    1 => println!("bar remove"),
                    2 => println!("bar progress {}", r.f32()?),
                    3 => println!("bar title {}", text(packet, &r)),
                    4 => println!("bar style colour {} notches {}", r.varint()?, r.varint()?),
                    _ => println!("bar flags {}", r.u8()?),
                }
            }
            _ => {}
        }
        Ok(false)
    }

    fn showing(&self) -> bool {
        self.index == 0 && self.shared.show.load(Relaxed)
    }

    fn check_load(&mut self) {
        let Some((to, since, _)) = &self.load else {
            return;
        };
        let middle = |v: f64| (v / 16.0).floor() as i32;
        let (x, z) = (middle(to[0]), middle(to[2]));
        let missing = (-NEAR..=NEAR)
            .flat_map(|dx| (-NEAR..=NEAR).map(move |dz| (dx, dz)))
            .filter(|(dx, dz)| dx * dx + dz * dz <= NEAR * NEAR)
            .any(|(dx, dz)| !self.got.contains(&(x + dx, z + dz)));
        if !missing {
            let took = since.elapsed();
            if let Some((_, _, done)) = self.load.take() {
                let _ = done.send(took);
            }
        }
    }
}

/// The text component at the reader's place, as it was sent.
fn text(packet: &[u8], r: &Reader) -> String {
    let rest = &packet[packet.len() - r.remaining()..];
    match levitas_nbt::from_network_prefix(rest) {
        Ok((tag, _)) => format!("{tag:?}"),
        Err(e) => format!("(not readable: {e:?})"),
    }
}

fn bar_with_title(packet: &[u8], r: &Reader) -> Result<String, Failure> {
    let rest = &packet[packet.len() - r.remaining()..];
    let (title, used) =
        levitas_nbt::from_network_prefix(rest).map_err(|e| format!("a bar's title: {e:?}"))?;
    let mut r = Reader::new(&rest[used..]);
    Ok(format!(
        "progress {} colour {} notches {} flags {} title {title:?}",
        r.f32()?,
        r.varint()?,
        r.varint()?,
        r.u8()?
    ))
}

/// Logs in and goes through the configuration, up to the game itself.
async fn connect(address: &str, index: usize) -> Result<(Input, Output), Failure> {
    let stream = TcpStream::connect(address).await?;
    stream.set_nodelay(true)?;
    let (from, to) = stream.into_split();
    let mut input = Input {
        from: BufReader::with_capacity(64 * 1024, from),
        compressed: false,
    };
    let mut out = Output {
        to,
        compressed: false,
    };
    out.send(
        Writer::packet(0)
            .varint(PROTOCOL_VERSION)
            .string("localhost")
            .u16(25565)
            .varint(2),
    )
    .await?;
    out.send(
        Writer::packet(login::serverbound::HELLO)
            .string(&format!("Bot{index}"))
            .uuid(index as u128 + 1),
    )
    .await?;
    loop {
        let (packet, _) = input.packet().await?;
        let mut r = Reader::new(&packet);
        match r.varint()? {
            login::clientbound::LOGIN_COMPRESSION => {
                input.compressed = true;
                out.compressed = true;
            }
            login::clientbound::LOGIN_FINISHED => break,
            login::clientbound::LOGIN_DISCONNECT => {
                return Err(format!("refused: {:?}", r.string(262_144)).into())
            }
            other => return Err(format!("login packet {other}: is it in offline mode?").into()),
        }
    }
    use configuration::{clientbound as c, serverbound as s};
    out.send(Writer::packet(login::serverbound::LOGIN_ACKNOWLEDGED))
        .await?;
    out.send(
        Writer::packet(s::CLIENT_INFORMATION)
            .string("en_us")
            .u8(32) // sees as far as the server lets it
            .varint(0)
            .bool(true)
            .u8(0x7f)
            .varint(1)
            .bool(false)
            .bool(true)
            .varint(0),
    )
    .await?;
    loop {
        let (packet, _) = input.packet().await?;
        let mut r = Reader::new(&packet);
        match r.varint()? {
            c::SELECT_KNOWN_PACKS => {
                out.send(
                    Writer::packet(s::SELECT_KNOWN_PACKS)
                        .varint(1)
                        .string("minecraft")
                        .string("core")
                        .string(GAME_VERSION),
                )
                .await?;
            }
            c::KEEP_ALIVE => {
                let id = r.i64()?;
                out.send(Writer::packet(s::KEEP_ALIVE).i64(id)).await?;
            }
            c::PING => {
                let id = r.i32()?;
                out.send(Writer::packet(s::PONG).i32(id)).await?;
            }
            c::DISCONNECT => return Err(format!("kicked: {}", text(&packet, &r)).into()),
            c::FINISH_CONFIGURATION => break,
            _ => {}
        }
    }
    out.send(Writer::packet(s::FINISH_CONFIGURATION)).await?;
    Ok((input, out))
}

/// Has one more bot join, and waits until it stands in the world.
async fn join(
    address: &str,
    index: usize,
    shared: &Arc<Shared>,
) -> Result<mpsc::Sender<Order>, Failure> {
    let (input, out) = connect(address, index).await?;
    let (orders, rx) = mpsc::channel(16);
    let (joined, wait) = oneshot::channel();
    let bot = Bot {
        index,
        shared: shared.clone(),
        out,
        at: [0.0; 3],
        home: [0.0; 3],
        homeward: false,
        still: 0,
        placed: false,
        load: None,
        got: HashSet::new(),
    };
    let shared = shared.clone();
    shared.alive.fetch_add(1, Relaxed);
    tokio::spawn(async move {
        if let Err(e) = bot.play(input, rx, Some(joined)).await {
            eprintln!("bot {index} left: {e}");
        }
        shared.alive.fetch_sub(1, Relaxed);
    });
    wait.await?;
    Ok(orders)
}

async fn obey(
    line: &str,
    address: &str,
    shared: &Arc<Shared>,
    bots: &mut Vec<mpsc::Sender<Order>>,
) -> Result<String, Failure> {
    let words: Vec<&str> = line.split_whitespace().collect();
    match words[..] {
        ["join", wanted] => {
            let wanted: usize = wanted.parse()?;
            while bots.len() < wanted {
                bots.push(join(address, bots.len(), shared).await?);
            }
        }
        ["fly", on] => shared.flying.store(on == "on", Relaxed),
        ["show", on] => shared.show.store(on == "on", Relaxed),
        ["do", bot, ..] => {
            let command = line.splitn(3, ' ').nth(2).ok_or("no command")?;
            let bot = bots.get(bot.parse::<usize>()?).ok_or("no such bot")?;
            bot.send(Order::Run(command.to_owned())).await?;
        }
        ["load", bot, x, y, z] => {
            let bot = bots.get(bot.parse::<usize>()?).ok_or("no such bot")?;
            let (done, wait) = oneshot::channel();
            let to = [x.parse()?, y.parse()?, z.parse()?];
            bot.send(Order::Load(to, done)).await?;
            let took = tokio::time::timeout(Duration::from_secs(120), wait).await??;
            return Ok(format!("{:.1}", took.as_secs_f64() * 1000.0));
        }
        ["stats"] => {
            let v = |n: &AtomicU64| n.load(Relaxed);
            return Ok(format!(
                "{} {} {} {}",
                v(&shared.alive),
                v(&shared.chunks),
                v(&shared.packets),
                v(&shared.bytes)
            ));
        }
        _ => return Err("not an order".into()),
    }
    Ok("ok".to_owned())
}

#[tokio::main(worker_threads = 2)]
async fn main() -> Result<(), Failure> {
    let address = std::env::args().nth(1).ok_or("which address?")?;
    let shared = Arc::new(Shared::default());
    let mut bots = Vec::new();
    let (tx, mut lines) = mpsc::channel(16);
    std::thread::spawn(move || {
        for line in std::io::stdin().lines().map_while(Result::ok) {
            if tx.blocking_send(line).is_err() {
                break;
            }
        }
    });
    while let Some(line) = lines.recv().await {
        if line.trim() == "quit" {
            break;
        }
        match obey(line.trim(), &address, &shared, &mut bots).await {
            Ok(answer) => println!("= {answer}"),
            Err(e) => println!("= error {e}"),
        }
    }
    Ok(())
}
