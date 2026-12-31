//! Running commands, wherever they lead.
//!
//! Each dimension is a world of its own, run by its own task, and none ever waits for
//! another. A command may still go through several of them: its targets are looked up here
//! and there, `/execute` moves it from one to the next. So a command is a [`Run`], written
//! as an `async` function that asks for one thing after another to be done
//! ([`Cx::at`]). What it asks for is a closure the world of that dimension carries out. If
//! that is not the world the run is in, the run is sent there, and goes on from there; the
//! world it left has nothing more to do with it.
//!
//! Commands follow players on the move ([`Cx::on`]): whoever is on their way into a
//! dimension is waited for, and whoever left is looked for where they went.

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

use super::dimension::Dimension;
use super::orders::{ReplyTo, Source};
use super::selectors::{Found, Selector};
use super::{admin, Event, World};
use crate::snbt::{Fail, Parsed};
use crate::text::Text;

/// How often a command follows a player from one dimension to the next.
const MAX_HOPS: u8 = 5;
/// Ticks a command waits for a player to appear.
const PATIENCE: u32 = 200;

type Job = Box<dyn FnOnce(&mut World) + Send>;

/// What a run asks for next.
enum Ask {
    /// To be done here, or in this dimension.
    Do(Option<Dimension>, Job),
    /// To go on in the next tick.
    Wait,
}

type Slot = Arc<Mutex<Option<Ask>>>;

/// A command on its way.
pub struct Run {
    future: Pin<Box<dyn Future<Output = ()> + Send>>,
    slot: Slot,
    next: Option<Ask>,
}

/// Pending once: the world does what was asked for in between.
struct Asked(bool);

impl Future for Asked {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, _: &mut Context) -> Poll<()> {
        if std::mem::replace(&mut self.0, true) {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    }
}

/// How much one command may do, `/execute` and functions included.
pub struct Budget {
    commands: AtomicI64,
    pub forks: usize,
    /// How deep functions within conditions are.
    pub depth: AtomicI64,
}

/// What a command has at hand while it runs.
#[derive(Clone)]
pub struct Cx {
    slot: Slot,
    pub budget: Arc<Budget>,
    /// What was said, for tests.
    #[cfg(test)]
    pub heard: Arc<Mutex<String>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Cx {
    async fn ask(&self, ask: Ask) {
        *lock(&self.slot) = Some(ask);
        Asked(false).await;
    }

    async fn run<T: Send + 'static>(
        &self,
        dimension: Option<Dimension>,
        f: impl FnOnce(&mut World) -> T + Send + 'static,
    ) -> Option<T> {
        let out = Arc::new(Mutex::new(None));
        let into = out.clone();
        let job: Job = Box::new(move |w| {
            let made = f(w);
            *lock(&into) = Some(made);
        });
        self.ask(Ask::Do(dimension, job)).await;
        let made = lock(&out).take();
        made
    }

    /// Has the world of a dimension do something.
    pub async fn at<T: Send + 'static>(
        &self,
        dimension: Dimension,
        f: impl FnOnce(&mut World) -> T + Send + 'static,
    ) -> Parsed<T> {
        self.run(Some(dimension), f).await.ok_or_else(|| {
            Fail::new(
                "commands.levitas.unreachable",
                "Cannot reach %s",
                vec![dimension.name().into()],
            )
        })
    }

    /// Has the world the run happens to be in do something.
    pub async fn here<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut World) -> T + Send + 'static,
    ) -> T {
        self.run(None, f).await.expect("done by whoever runs it")
    }

    /// Goes on in the next tick.
    pub async fn tick(&self) {
        self.ask(Ask::Wait).await;
    }

    /// Finds the dimension an entity is in by now, waiting for players on their way.
    pub async fn follow(&self, id: i32, dimension: Dimension) -> Option<Dimension> {
        let mut at = dimension;
        let (mut hops, mut ticks) = (0, 0);
        loop {
            let there = self.at(at, move |w| {
                if w.entity(id).is_some() {
                    Place::Here
                } else if w.is_expected(id) {
                    Place::Coming
                } else {
                    w.tab.place_of(id).map_or(Place::Gone, Place::Elsewhere)
                }
            });
            match there.await.ok()? {
                Place::Here => return Some(at),
                Place::Elsewhere(other) if other != at && hops < MAX_HOPS => {
                    hops += 1;
                    at = other;
                }
                Place::Coming if ticks < PATIENCE => {
                    ticks += 1;
                    self.tick().await;
                }
                _ => return None,
            }
        }
    }

    /// Does something with an entity in the world it is in. `None` if it is gone.
    pub async fn on<T: Send + 'static>(
        &self,
        who: &Found,
        f: impl FnOnce(&mut World, i32) -> T + Send + 'static,
    ) -> Option<T> {
        let id = who.id;
        let at = self.follow(id, who.dimension).await?;
        // Nothing comes in between: the run is in that world already.
        self.at(at, move |w| f(w, id)).await.ok()
    }

    /// Everyone a selector picks, wherever they are; nobody is fine too.
    pub async fn select(&self, src: &Source, selector: &Selector) -> Parsed<Vec<Found>> {
        let selector = Arc::new(selector.clone());
        let mut found = Vec::new();
        let dimensions = {
            let (src, selector) = (src.clone(), selector.clone());
            self.here(move |w| w.dimensions_for(&src, &selector)).await
        };
        for d in dimensions {
            let (src, selector) = (src.clone(), selector.clone());
            // A dimension that does not run has nobody to find.
            if let Ok(some) = self.at(d, move |w| w.find(&src, &selector)).await {
                found.extend(some?);
            }
        }
        let src = src.clone();
        let mut picked = self.here(move |w| w.pick(&src, &selector, found)).await;
        for f in picked.iter_mut().filter(|f| f.coming) {
            // Where they are is known once they have appeared.
            let now = self.on(f, |w, id| w.entity(id).map(|seen| Found::of(w, &seen)));
            if let Some(now) = now.await.flatten() {
                *f = now;
            }
        }
        Ok(picked)
    }

    /// Counts a command against the budget. `false` if there is none left.
    pub fn spend(&self) -> bool {
        self.budget.commands.fetch_sub(1, Ordering::Relaxed) > 0
    }

    pub fn is_spent(&self) -> bool {
        self.budget.commands.load(Ordering::Relaxed) <= 0
    }

    /// Tells whoever runs a command what came of it, and the other operators.
    pub async fn say(&self, src: &Source, text: Text) {
        self.tell(src, text, true).await;
    }

    /// Tells only whoever runs the command.
    pub async fn whisper(&self, src: &Source, text: Text) {
        self.tell(src, text, false).await;
    }

    /// Tells whoever runs the command something that is no feedback, like their own words:
    /// the game rule does not hide it.
    pub async fn talk(&self, src: &Source, text: Text) {
        if src.silent {
            return;
        }
        #[cfg(test)]
        self.note(&text);
        let reply = src.reply.clone();
        self.here(move |w| w.tell(&reply, &text)).await;
    }

    async fn tell(&self, src: &Source, text: Text, everyone: bool) {
        if src.silent {
            return;
        }
        #[cfg(test)]
        self.note(&text);
        let src = src.clone();
        self.here(move |w| w.feedback(&src, &text, everyone)).await;
    }

    #[cfg(test)]
    pub fn note(&self, text: &Text) {
        let mut heard = lock(&self.heard);
        if !heard.is_empty() {
            heard.push('\n');
        }
        heard.push_str(&text.plain());
    }

    /// Tells whoever runs a command what is wrong.
    pub async fn complain(&self, src: &Source, line: &str, fail: Fail) {
        if src.silent {
            return;
        }
        let mut told = vec![fail.text.with("color", "red")];
        if let Some(at) = fail.at {
            told.push(where_it_is(line, at));
        }
        for text in told {
            #[cfg(test)]
            self.note(&text);
            let reply = src.reply.clone();
            self.here(move |w| w.tell(&reply, &text)).await;
        }
    }
}

enum Place {
    Here,
    Coming,
    Elsewhere(Dimension),
    Gone,
}

/// The end of the line up to an error, as vanilla shows it: `...set 1 2<--[HERE]`.
fn where_it_is(line: &str, at: usize) -> Text {
    const SHOWN: usize = 10;
    let at = (0..=at.min(line.len()))
        .rev()
        .find(|&i| line.is_char_boundary(i))
        .unwrap_or(0);
    let (before, rest) = line.split_at(at);
    let skip = before.chars().count().saturating_sub(SHOWN);
    let mut near: String = before.chars().skip(skip).collect();
    if skip > 0 {
        near.insert_str(0, "...");
    }
    let mut parts = vec![Text::from(near)];
    if !rest.is_empty() {
        parts.push(
            Text::from(rest)
                .with("color", "red")
                .with("underlined", true),
        );
    }
    parts.push(
        Text::tr("command.context.here", "<--[HERE]", Vec::new())
            .with("color", "red")
            .with("italic", true),
    );
    Text::joined(parts).with("color", "gray").with(
        "click_event",
        levitas_nbt::Compound::new()
            .with("action", "suggest_command")
            .with("command", format!("/{line}")),
    )
}

impl World {
    /// Starts a command. `f` makes it, given what it has at hand.
    pub(super) fn start<F>(&mut self, f: impl FnOnce(Cx) -> F) -> Cx
    where
        F: Future<Output = ()> + Send + 'static,
    {
        let rule = |name: &str| crate::rules::int(name).max(1);
        let cx = Cx {
            slot: Slot::default(),
            budget: Arc::new(Budget {
                commands: i64::from(rule("max_command_sequence_length")).into(),
                forks: rule("max_command_forks") as usize,
                depth: 0.into(),
            }),
            #[cfg(test)]
            heard: Arc::default(),
        };
        let run = Run {
            future: Box::pin(f(cx.clone())),
            slot: cx.slot.clone(),
            next: None,
        };
        self.carry_on(Box::new(run));
        cx
    }

    /// Goes on with a command until it ends, waits, or leads into another dimension.
    pub(super) fn carry_on(&mut self, mut run: Box<Run>) {
        loop {
            match run.next.take() {
                Some(Ask::Do(Some(to), job)) if to != self.dimension => {
                    if self.links.contains_key(&to) {
                        run.next = Some(Ask::Do(Some(to), job));
                        self.post(to, Event::CommandRun(run));
                        return;
                    }
                    // The run finds that nobody did it.
                }
                Some(Ask::Do(_, job)) => job(self),
                Some(Ask::Wait) | None => {}
            }
            let mut context = Context::from_waker(Waker::noop());
            if run.future.as_mut().poll(&mut context).is_ready() {
                return;
            }
            let ask = lock(&run.slot).take();
            match ask {
                Some(Ask::Wait) => {
                    self.hold_event(Event::CommandRun(run));
                    return;
                }
                Some(ask) => run.next = Some(ask),
                None => return, // it waits for something no world does
            }
        }
    }

    /// Tells what came of a command: whoever ran it if the game rule says so, the other
    /// operators, and the log.
    pub(super) fn feedback(&mut self, src: &Source, text: &Text, everyone: bool) {
        let is_player = matches!(src.reply, ReplyTo::Player { .. });
        let shown = crate::rules::bool("send_command_feedback");
        if shown || !is_player {
            self.tell(&src.reply, text);
        }
        if !everyone {
            return;
        }
        let by = Text::tr(
            "chat.type.admin",
            "[%s: %s]",
            vec![src.shown.clone(), text.clone()],
        )
        .with("color", "gray")
        .with("italic", true);
        if shown {
            for p in self.tab.present() {
                let oneself = matches!(&src.reply, ReplyTo::Player { name, .. } if *name == p.name);
                if !oneself && admin::level_of(&p.name, p.uuid) >= 1 {
                    self.send_anywhere(&p.name, super::chat(&by));
                }
            }
        }
        if is_player && crate::rules::bool("log_admin_commands") {
            tracing::info!("{}", by.plain());
        }
    }
}

/// Set while something is under way that must not be started twice.
#[derive(Clone, Default)]
pub struct Busy(Arc<AtomicBool>);

impl Busy {
    /// `false` if it is busy already.
    pub fn begin(&self) -> bool {
        !self.0.swap(true, Ordering::AcqRel)
    }

    pub fn end(&self) {
        self.0.store(false, Ordering::Release);
    }
}
