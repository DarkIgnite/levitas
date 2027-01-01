//! Who may join and who may do what: `ops.json`, `whitelist.json`, `banned-players.json`
//! and `banned-ips.json`, in vanilla's formats and in the server folder, so lists from
//! a vanilla, Paper or Leaf server carry over.
//!
//! Players are matched by name (ignoring case) or UUID. An operator has a permission
//! level, 1 to 4, which says what commands they may use (Minecraft Wiki, Permission
//! level); other players have level 0.

use levitas_world::hash::HashMap;
use std::fs;
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::{OnceLock, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};
use tracing::warn;

use crate::world::uuid_string;

const OPS: &str = "ops.json";
const WHITELIST: &str = "whitelist.json";
const BANS: &str = "banned-players.json";
const IP_BANS: &str = "banned-ips.json";
/// What a ban without a reason says.
pub const BANNED: &str = "Banned by an operator.";
/// The most players whose address is remembered.
const MAX_ADDRESSES: usize = 10_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// The player's name, or the address for a banned address.
    pub name: String,
    pub uuid: u128,
    /// An operator's permission level.
    pub level: u8,
    /// Whether an operator may join a full server.
    pub bypasses_limit: bool,
    /// Why a banned player was banned, by whom, when, and until when.
    pub reason: String,
    pub source: String,
    pub created: String,
    pub expires: String,
}

impl Entry {
    pub fn new(name: &str, uuid: u128) -> Entry {
        Entry {
            name: name.to_owned(),
            uuid,
            level: crate::config::get().op_permission_level,
            bypasses_limit: false,
            reason: String::new(),
            source: "Server".to_owned(),
            created: date(now()),
            expires: "forever".to_owned(),
        }
    }

    pub fn ban(name: &str, uuid: u128, reason: &str, source: &str) -> Entry {
        Entry {
            reason: reason.to_owned(),
            source: source.to_owned(),
            ..Entry::new(name, uuid)
        }
    }

    /// Whether a ban with an end is over.
    fn is_over(&self) -> bool {
        self.expires != "forever" && seconds(&self.expires).is_some_and(|t| t <= now())
    }
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// A date as the ban lists write it: `2026-12-31 23:59:59 +0000`.
fn date(t: i64) -> String {
    let (days, rest) = (t.div_euclid(86_400), t.rem_euclid(86_400));
    // Years that begin in March end with the leap day.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02} +0000",
        rest / 3600,
        rest / 60 % 60,
        rest % 60
    )
}

/// The other way round.
fn seconds(date: &str) -> Option<i64> {
    let n = |a: usize, b: usize| date.get(a..b)?.parse::<i64>().ok();
    let (year, month, day) = (n(0, 4)?, n(5, 7)?, n(8, 10)?);
    let time = n(11, 13)? * 3600 + n(14, 16)? * 60 + n(17, 19)?;
    let zone = date.get(20..25).map_or(Some(0), |z| {
        let v: i64 =
            z.get(1..3)?.parse::<i64>().ok()? * 3600 + z.get(3..5)?.parse::<i64>().ok()? * 60;
        Some(if z.starts_with('-') { -v } else { v })
    })?;
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some((era * 146_097 + doe - 719_468) * 86_400 + time - zone)
}

struct Lists {
    /// Until lists are loaded from a server folder (in tests), everyone may do
    /// everything.
    loaded: bool,
    dir: PathBuf,
    ops: Vec<Entry>,
    whitelist: Vec<Entry>,
    bans: Vec<Entry>,
    ip_bans: Vec<Entry>,
    whitelist_on: bool,
    /// Where players who are on, or were, connected from.
    addresses: HashMap<String, IpAddr>,
}

static LISTS: OnceLock<RwLock<Lists>> = OnceLock::new();

fn lists() -> &'static RwLock<Lists> {
    LISTS.get_or_init(|| {
        RwLock::new(Lists {
            loaded: false,
            dir: PathBuf::new(),
            ops: Vec::new(),
            whitelist: Vec::new(),
            bans: Vec::new(),
            ip_bans: Vec::new(),
            whitelist_on: false,
            addresses: HashMap::default(),
        })
    })
}

/// Reads one list. `None` if it is there but cannot be read.
fn read(file: &std::path::Path, key: &str) -> Option<Vec<Entry>> {
    let Ok(text) = fs::read_to_string(file) else {
        return Some(Vec::new());
    };
    let Ok(Value::Array(items)) = serde_json::from_str::<Value>(&text) else {
        warn!("{} is not a JSON list; ignoring it", file.display());
        return None;
    };
    let read = |v: &Value| {
        let text = |key: &str, other: &str| v[key].as_str().unwrap_or(other).to_owned();
        Some(Entry {
            name: v[key].as_str()?.to_owned(),
            uuid: v["uuid"]
                .as_str()
                .and_then(|u| u128::from_str_radix(&u.replace('-', ""), 16).ok())
                .unwrap_or(0),
            level: v["level"].as_u64().map_or(4, |l| l.min(4) as u8),
            bypasses_limit: v["bypassesPlayerLimit"].as_bool().unwrap_or(false),
            reason: text("reason", ""),
            source: text("source", "Server"),
            created: text("created", ""),
            expires: text("expires", "forever"),
        })
    };
    Some(items.iter().filter_map(read).collect())
}

/// Reads the lists from `dir`; `whitelist_on` is `white-list` from server.properties.
pub fn load(dir: PathBuf, whitelist_on: bool) {
    let mut l = lists().write().expect("access lists");
    l.ops = read(&dir.join(OPS), "name").unwrap_or_default();
    l.whitelist = read(&dir.join(WHITELIST), "name").unwrap_or_default();
    l.bans = read(&dir.join(BANS), "name").unwrap_or_default();
    l.ip_bans = read(&dir.join(IP_BANS), "ip").unwrap_or_default();
    l.whitelist_on = whitelist_on;
    l.dir = dir;
    l.loaded = true;
}

/// Reads the whitelist again, as `/whitelist reload` does.
pub fn reload_whitelist() {
    let mut l = lists().write().expect("access lists");
    if l.loaded {
        if let Some(list) = read(&l.dir.join(WHITELIST), "name") {
            l.whitelist = list;
        }
    }
}

fn matches(e: &Entry, name: &str, uuid: u128) -> bool {
    e.name.eq_ignore_ascii_case(name) || (uuid != 0 && e.uuid == uuid)
}

/// Whether there are any operators at all.
pub fn has_ops() -> bool {
    let l = lists().read().expect("access lists");
    !l.ops.is_empty()
}

/// What a player may do: 0 for nothing special, up to 4 for everything.
pub fn level_of(name: &str, uuid: u128) -> u8 {
    let l = lists().read().expect("access lists");
    if !l.loaded {
        return 4;
    }
    let op = l.ops.iter().find(|e| matches(e, name, uuid));
    op.map_or(0, |e| e.level)
}

/// Whether a player may join though the server is full.
pub fn may_overfill(name: &str, uuid: u128) -> bool {
    let l = lists().read().expect("access lists");
    let op = l.ops.iter().find(|e| matches(e, name, uuid));
    op.is_some_and(|e| e.bypasses_limit)
}

/// Remembers where a player connects from.
pub fn came_from(name: &str, address: IpAddr) {
    let mut l = lists().write().expect("access lists");
    if l.addresses.len() >= MAX_ADDRESSES {
        l.addresses.clear();
    }
    l.addresses
        .insert(name.to_ascii_lowercase(), address.to_canonical());
}

/// Where the player of this name connected from last.
pub fn address_of(name: &str) -> Option<IpAddr> {
    let l = lists().read().expect("access lists");
    l.addresses.get(&name.to_ascii_lowercase()).copied()
}

/// Why nobody may join from an address, if so.
pub fn address_refusal(address: IpAddr) -> Option<String> {
    let l = lists().read().expect("access lists");
    let address = address.to_canonical().to_string();
    let ban = l
        .ip_bans
        .iter()
        .find(|e| e.name == address && !e.is_over())?;
    Some(refused("Your IP address is banned from this server.", ban))
}

fn refused(line: &str, ban: &Entry) -> String {
    let reason = if ban.reason.is_empty() {
        BANNED
    } else {
        &ban.reason
    };
    let mut out = format!("{line}\nReason: {reason}");
    if ban.expires != "forever" {
        out.push_str(&format!("\nYour ban will be removed on {}", ban.expires));
    }
    out
}

/// Why a player may not join, if they may not.
pub fn refusal(name: &str, uuid: u128) -> Option<String> {
    let l = lists().read().expect("access lists");
    let ban = l
        .bans
        .iter()
        .find(|e| matches(e, name, uuid) && !e.is_over());
    if let Some(ban) = ban {
        return Some(refused("You are banned from this server.", ban));
    }
    let listed = l.whitelist.iter().any(|e| matches(e, name, uuid))
        || l.ops.iter().any(|e| matches(e, name, uuid));
    if l.whitelist_on && !listed {
        return Some("You are not white-listed on this server!".to_owned());
    }
    None
}

/// The lists that can be changed by command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum List {
    Ops,
    Whitelist,
    Bans,
    /// Banned addresses.
    Ips,
}

/// Adds a player to a list. Returns whether they were not on it yet.
pub fn add(list: List, entry: Entry) -> bool {
    let mut l = lists().write().expect("access lists");
    let entries = entries(&mut l, list);
    entries.retain(|e| !e.is_over());
    if entries.iter().any(|e| matches(e, &entry.name, entry.uuid)) {
        return false;
    }
    entries.push(entry);
    save(&l, list);
    true
}

/// Takes a player off a list. Returns whether they were on it.
pub fn remove(list: List, name: &str) -> bool {
    let mut l = lists().write().expect("access lists");
    let entries = entries(&mut l, list);
    let before = entries.len();
    entries.retain(|e| !e.name.eq_ignore_ascii_case(name));
    let removed = entries.len() != before;
    if removed {
        save(&l, list);
    }
    removed
}

/// Everyone on a list.
pub fn all(list: List) -> Vec<Entry> {
    let mut l = lists().write().expect("access lists");
    entries(&mut l, list).clone()
}

pub fn names(list: List) -> Vec<String> {
    all(list).into_iter().map(|e| e.name).collect()
}

/// Turns the whitelist on or off. Returns whether that changed anything.
pub fn set_whitelist(on: bool) -> bool {
    let mut l = lists().write().expect("access lists");
    std::mem::replace(&mut l.whitelist_on, on) != on
}

fn entries(l: &mut Lists, list: List) -> &mut Vec<Entry> {
    match list {
        List::Ops => &mut l.ops,
        List::Whitelist => &mut l.whitelist,
        List::Bans => &mut l.bans,
        List::Ips => &mut l.ip_bans,
    }
}

fn save(l: &Lists, list: List) {
    if l.dir.as_os_str().is_empty() {
        return; // not loaded from a folder (tests)
    }
    let (file, entries) = match list {
        List::Ops => (OPS, &l.ops),
        List::Whitelist => (WHITELIST, &l.whitelist),
        List::Bans => (BANS, &l.bans),
        List::Ips => (IP_BANS, &l.ip_bans),
    };
    let json: Vec<Value> = entries
        .iter()
        .map(|e| {
            let uuid = uuid_string(e.uuid);
            match list {
                List::Ops => json!({
                    "uuid": uuid, "name": e.name, "level": e.level,
                    "bypassesPlayerLimit": e.bypasses_limit
                }),
                List::Whitelist => json!({ "uuid": uuid, "name": e.name }),
                List::Bans => json!({
                    "uuid": uuid, "name": e.name, "created": e.created, "source": e.source,
                    "expires": e.expires, "reason": e.reason
                }),
                List::Ips => json!({
                    "ip": e.name, "created": e.created, "source": e.source,
                    "expires": e.expires, "reason": e.reason
                }),
            }
        })
        .collect();
    let text = serde_json::to_string_pretty(&json).unwrap_or_default();
    if let Err(e) = fs::write(l.dir.join(file), text) {
        warn!("could not save {file}: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ops_bans_and_the_whitelist_decide_who_joins() {
        assert!(add(List::Ops, Entry::new("Alice", 1)));
        assert!(
            !add(List::Ops, Entry::new("alice", 0)),
            "already an operator"
        );
        assert!(add(
            List::Bans,
            Entry::ban("Mallory", 3, "griefing", "Alice")
        ));
        assert!(refusal("Mallory", 3).unwrap().contains("griefing"));
        set_whitelist(true);
        assert!(refusal("Bob", 2).is_some());
        assert!(refusal("Alice", 1).is_none(), "operators are always let in");
        add(List::Whitelist, Entry::new("Bob", 2));
        assert!(refusal("Bob", 2).is_none());
        set_whitelist(false);
        assert!(remove(List::Bans, "mallory"));
        assert!(refusal("Mallory", 3).is_none());
        remove(List::Ops, "Alice");
        remove(List::Whitelist, "Bob");
    }

    #[test]
    fn dates_are_written_and_read_as_in_the_ban_lists() {
        assert_eq!(date(0), "1970-01-01 00:00:00 +0000");
        assert_eq!(date(1_709_210_096), "2024-02-29 12:34:56 +0000");
        assert_eq!(seconds("2024-02-29 12:34:56 +0000"), Some(1_709_210_096));
        assert_eq!(seconds("2024-02-29 13:34:56 +0100"), Some(1_709_210_096));
        assert_eq!(seconds("whenever"), None);
        for t in (0..4_000_000_000).step_by(86_399 * 7) {
            assert_eq!(seconds(&date(t)), Some(t));
        }
    }

    #[test]
    fn banned_addresses_are_turned_away_until_the_ban_ends() {
        let at: IpAddr = "10.9.8.7".parse().unwrap();
        assert!(address_refusal(at).is_none());
        assert!(add(List::Ips, Entry::ban("10.9.8.7", 0, "", "Server")));
        assert!(address_refusal(at).unwrap().contains(BANNED));
        // The same address as an IPv6 socket reports it.
        assert!(address_refusal("::ffff:10.9.8.7".parse().unwrap()).is_some());
        assert!(remove(List::Ips, "10.9.8.7"));
        let mut old = Entry::ban("10.9.8.7", 0, "", "Server");
        old.expires = "2020-01-01 00:00:00 +0000".to_owned();
        assert!(add(List::Ips, old));
        assert!(address_refusal(at).is_none());
        remove(List::Ips, "10.9.8.7");
        came_from("Visitor", at);
        assert_eq!(address_of("visitor"), Some(at));
    }
}
