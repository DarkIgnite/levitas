//! Dialogs, the screens of data packs and `/dialog`, following the Minecraft Wiki (Dialog).
//! A client leaves the server over a dialog it cannot read, so everything is checked
//! before it is sent, and what is not known is left out.

use levitas_nbt::{Compound, Tag};
use levitas_registry::SyncedRegistry;

use crate::inventory::Stack;
use crate::snbt::full_id;
use crate::text::Text;

/// How deep dialogs may lead to dialogs written inside them.
const MAX_DEPTH: usize = 8;

/// The network ID of a dialog of the registry clients are sent.
pub fn id_of(name: &str) -> Option<i32> {
    SyncedRegistry::get("minecraft:dialog")?.id_of(name)
}

/// A dialog as clients read it. `None` if something in it is wrong.
pub fn checked(dialog: &Tag) -> Option<Tag> {
    dialog_of(dialog, 0).map(Tag::Compound)
}

/// A dialog named, or written out inside another.
fn reference(dialog: &Tag, depth: usize) -> Option<Tag> {
    match dialog {
        Tag::String(name) => {
            let name = full_id(name)?;
            id_of(&name).map(|_| Tag::String(name))
        }
        other => dialog_of(other, depth + 1).map(Tag::Compound),
    }
}

/// Copies fields that may be left out, checking those that are there.
struct Fields<'a> {
    from: &'a Compound,
    out: Compound,
}

impl Fields<'_> {
    /// `None` if the field is there and wrong.
    fn may(&mut self, key: &str, read: impl Fn(&Tag) -> Option<Tag>) -> Option<()> {
        if let Some(v) = self.from.get(key) {
            self.out.insert(key, read(v)?);
        }
        Some(())
    }

    fn must(&mut self, key: &str, read: impl Fn(&Tag) -> Option<Tag>) -> Option<()> {
        self.out.insert(key, read(self.from.get(key)?)?);
        Some(())
    }
}

fn fields<'a>(from: &'a Compound, kind: &str) -> Fields<'a> {
    Fields {
        from,
        out: Compound::new().with("type", format!("minecraft:{kind}")),
    }
}

fn text(tag: &Tag) -> Option<Tag> {
    Some(Text::from_tag(tag).ok()?.into_tag())
}

fn string(tag: &Tag) -> Option<Tag> {
    tag.as_str().map(Tag::from)
}

fn flag(tag: &Tag) -> Option<Tag> {
    match tag {
        Tag::Byte(v) => Some(Tag::from(*v != 0)),
        _ => None,
    }
}

fn number(tag: &Tag) -> Option<Tag> {
    let v = tag.as_f64()? as f32;
    v.is_finite().then_some(Tag::Float(v))
}

/// A whole number from `1` to `most`.
fn up_to(most: i64) -> impl Fn(&Tag) -> Option<Tag> {
    move |tag| {
        let v = tag.as_i64().filter(|v| (1..=most).contains(v))?;
        Some(Tag::Int(v as i32))
    }
}

/// A list that may have to have something in it; one thing alone will do if `single`.
fn list(
    tag: &Tag,
    empty: bool,
    single: bool,
    read: impl Fn(&Compound) -> Option<Compound>,
) -> Option<Tag> {
    let one = std::slice::from_ref(tag);
    let all = match tag {
        Tag::List(all) => all,
        Tag::Compound(_) if single => one,
        _ => return None,
    };
    if all.is_empty() && !empty {
        return None;
    }
    all.iter()
        .map(|t| read(t.as_compound()?).map(Tag::Compound))
        .collect::<Option<Vec<Tag>>>()
        .map(Tag::List)
}

fn kind_of(c: &Compound) -> Option<String> {
    let id = full_id(c.str("type")?)?;
    id.strip_prefix("minecraft:").map(str::to_owned)
}

fn dialog_of(tag: &Tag, depth: usize) -> Option<Compound> {
    if depth > MAX_DEPTH {
        return None;
    }
    let c = tag.as_compound()?;
    let kind = kind_of(c)?;
    let mut f = fields(c, &kind);
    let button = |t: &Tag| button(t.as_compound()?, depth).map(Tag::Compound);
    f.must("title", text)?;
    f.may("external_title", text)?;
    f.may("body", |t| list(t, true, true, body))?;
    f.may("inputs", |t| list(t, true, false, input))?;
    f.may("can_close_with_escape", flag)?;
    f.may("pause", flag)?;
    f.may("after_action", |t| {
        let known = ["close", "none", "wait_for_response"].contains(&t.as_str()?);
        known.then(|| t.clone())
    })?;
    // It would lock a game that is paused.
    if c.str("after_action") == Some("none") && c.get("pause").and_then(Tag::as_i64) != Some(0) {
        return None;
    }
    match kind.as_str() {
        "notice" => f.may("action", button)?,
        "confirmation" => {
            f.must("yes", button)?;
            f.must("no", button)?;
        }
        "multi_action" => {
            f.must("actions", |t| {
                list(t, false, false, |c| self::button(c, depth))
            })?;
            f.may("columns", up_to(i64::from(i32::MAX)))?;
            f.may("exit_action", button)?;
        }
        "server_links" | "dialog_list" => {
            if kind == "dialog_list" {
                f.must("dialogs", |t| dialogs(t, depth))?;
            }
            f.may("exit_action", button)?;
            f.may("columns", up_to(i64::from(i32::MAX)))?;
            f.may("button_width", up_to(1024))?;
        }
        _ => return None,
    }
    Some(f.out)
}

/// The dialogs of a `dialog_list`: a tag, one, or a list of them.
fn dialogs(tag: &Tag, depth: usize) -> Option<Tag> {
    match tag {
        Tag::String(s) if s.starts_with('#') => {
            let name = full_id(&s[1..])?;
            let tags = levitas_registry::TagRegistry::get("minecraft:dialog")?;
            let known = tags.tags.iter().any(|(n, _)| *n == name);
            known.then(|| Tag::String(format!("#{name}")))
        }
        Tag::List(all) => all
            .iter()
            .map(|d| reference(d, depth))
            .collect::<Option<Vec<Tag>>>()
            .map(Tag::List),
        one => reference(one, depth),
    }
}

fn button(c: &Compound, depth: usize) -> Option<Compound> {
    let mut f = Fields {
        from: c,
        out: Compound::new(),
    };
    f.must("label", text)?;
    f.may("tooltip", text)?;
    f.may("width", up_to(1024))?;
    f.may("action", |t| {
        action(t.as_compound()?, depth).map(Tag::Compound)
    })?;
    Some(f.out)
}

fn action(c: &Compound, depth: usize) -> Option<Compound> {
    let kind = kind_of(c)?;
    let mut f = fields(c, &kind);
    match kind.as_str() {
        "dynamic/run_command" => f.must("template", |t| {
            let fine = crate::world::is_macro(t.as_str()?);
            fine.then(|| t.clone())
        })?,
        "dynamic/custom" => {
            f.must("id", |t| full_id(t.as_str()?).map(Tag::String))?;
            f.may("additions", |t| t.as_compound().map(|_| t.clone()))?;
        }
        "show_dialog" => f.must("dialog", |t| reference(t, depth))?,
        // The others are those of texts, with the kind under another key.
        _ => {
            let mut event = c.clone();
            event.remove("type");
            event.insert("action", kind);
            let mut event = crate::text::click_event(&event)?;
            event.remove("action");
            for (key, value) in event.iter() {
                f.out.insert(key, value.clone());
            }
        }
    }
    Some(f.out)
}

fn message(tag: &Tag) -> Option<Tag> {
    match tag.as_compound().filter(|c| c.get("contents").is_some()) {
        Some(c) => {
            let mut f = Fields {
                from: c,
                out: Compound::new(),
            };
            f.must("contents", text)?;
            f.may("width", up_to(1024))?;
            Some(Tag::Compound(f.out))
        }
        None => text(tag),
    }
}

fn body(c: &Compound) -> Option<Compound> {
    let kind = kind_of(c)?;
    let mut f = fields(c, &kind);
    match kind.as_str() {
        "plain_message" => {
            f.must("contents", text)?;
            f.may("width", up_to(1024))?;
        }
        "item" => {
            f.must("item", |t| {
                let stack = Stack::from_nbt(t.as_compound()?);
                (!stack.is_empty()).then(|| Tag::Compound(stack.to_nbt()))
            })?;
            f.may("description", message)?;
            f.may("show_decoration", flag)?;
            f.may("show_tooltip", flag)?;
            f.may("width", up_to(256))?;
            f.may("height", up_to(256))?;
        }
        _ => return None,
    }
    Some(f.out)
}

fn input(c: &Compound) -> Option<Compound> {
    let kind = kind_of(c)?;
    let mut f = fields(c, &kind);
    f.must("key", |t| {
        let key = t.as_str()?;
        let fine = !key.is_empty()
            && key
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '_');
        fine.then(|| t.clone())
    })?;
    f.must("label", text)?;
    match kind.as_str() {
        "text" => {
            f.may("width", up_to(1024))?;
            f.may("label_visible", flag)?;
            f.may("initial", string)?;
            f.may("max_length", up_to(i64::from(i32::MAX)))?;
            f.may("multiline", |t| {
                let mut f = Fields {
                    from: t.as_compound()?,
                    out: Compound::new(),
                };
                f.may("max_lines", up_to(i64::from(i32::MAX)))?;
                f.may("height", up_to(512))?;
                Some(Tag::Compound(f.out))
            })?;
            let most = c.int("max_length").unwrap_or(32) as usize;
            if c.str("initial")
                .is_some_and(|s| s.encode_utf16().count() > most)
            {
                return None;
            }
        }
        "boolean" => {
            f.may("initial", flag)?;
            f.may("on_true", string)?;
            f.may("on_false", string)?;
        }
        "single_option" => {
            f.may("label_visible", flag)?;
            f.may("width", up_to(1024))?;
            f.must("options", |t| {
                let mut chosen = 0;
                for o in t.as_list()? {
                    let first = o.as_compound().and_then(|o| o.get("initial"));
                    chosen += usize::from(first.is_some_and(|v| *v == Tag::Byte(1)));
                }
                if chosen > 1 {
                    return None;
                }
                list(t, false, false, |c| {
                    let mut f = Fields {
                        from: c,
                        out: Compound::new(),
                    };
                    f.must("id", string)?;
                    f.may("display", text)?;
                    f.may("initial", flag)?;
                    Some(f.out)
                })
            })?;
        }
        "number_range" => {
            f.may("label_format", string)?;
            f.may("width", up_to(1024))?;
            f.must("start", number)?;
            f.must("end", number)?;
            let (start, end) = (f.out.float("start")?, f.out.float("end")?);
            f.may("step", |t| {
                number(t).filter(|v| v.as_f64().is_some_and(|v| v > 0.0))
            })?;
            f.may("initial", |t| {
                let within = start.min(end)..=start.max(end);
                number(t).filter(|v| v.as_f64().is_some_and(|v| within.contains(&v)))
            })?;
        }
        _ => return None,
    }
    Some(f.out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(text: &str) -> Option<Tag> {
        checked(&crate::snbt::parse(text).unwrap())
    }

    #[test]
    fn dialogs_of_the_wiki_are_fine() {
        for fine in [
            r#"{type:"minecraft:notice",title:"Hello"}"#,
            r#"{type:"confirmation",title:"Give yourself diamond?",
                yes:{label:"Yes please","action":{"type":"run_command","command":"give @s diamond"}},
                no:{label:"Nope"}}"#,
            r#"{type:multi_action,title:{text:"a",color:red},columns:3,pause:false,after_action:none,
                body:{type:plain_message,contents:"b",width:100},
                inputs:[{type:text,key:a,label:"A",multiline:{max_lines:3}},
                        {type:boolean,key:b,label:"B",initial:true},
                        {type:single_option,key:c,label:"C",options:[{id:"x",initial:true},{id:"y"}]},
                        {type:number_range,key:d,label:"D",start:1,end:5,step:1,initial:2}],
                actions:[{label:"go",action:{type:"dynamic/run_command",template:"say $(a)"}},
                         {label:"send",action:{type:"dynamic/custom",id:"a:b",additions:{x:1}}},
                         {label:"more",action:{type:show_dialog,dialog:{type:notice,title:"in"}}}]}"#,
            r##"{type:dialog_list,title:"All",dialogs:"#quick_actions",button_width:200}"##,
            r#"{type:notice,title:"i",body:[{type:item,item:{id:"stone",count:3},description:"d"}]}"#,
            r#"{type:server_links,title:"Links",exit_action:{label:"x"}}"#,
        ] {
            assert!(check(fine).is_some(), "{fine}");
        }
        let c = check("{type:notice,title:a,nonsense:1}").unwrap();
        assert_eq!(
            c,
            crate::snbt::parse("{type:\"minecraft:notice\",title:a}").unwrap()
        );
    }

    #[test]
    fn dialogs_clients_cannot_read_are_refused() {
        for bad in [
            "{type:notice}",
            "{type:other,title:a}",
            "{title:a}",
            "{type:notice,title:a,after_action:none}",
            "{type:notice,title:a,action:{label:a,width:0}}",
            "{type:notice,title:a,action:{label:a,action:{type:open_file,path:a}}}",
            "{type:notice,title:a,action:{label:a,action:{type:show_dialog,dialog:\"a:b\"}}}",
            "{type:multi_action,title:a,actions:[]}",
            "{type:notice,title:a,inputs:[{type:text,key:\"a b\",label:a}]}",
            "{type:notice,title:a,inputs:[{type:text,key:a,label:a,initial:abc,max_length:2}]}",
            "{type:notice,title:a,inputs:[{type:number_range,key:a,label:a,start:1,end:2,initial:3}]}",
            "{type:notice,title:a,body:{type:item,item:{id:nope}}}",
            "{type:dialog_list,title:a,dialogs:\"#a:b\"}",
        ] {
            assert!(check(bad).is_none(), "{bad}");
        }
        let mut deep = "{type:notice,title:a}".to_owned();
        for _ in 0..20 {
            deep = format!("{{type:dialog_list,title:a,dialogs:[{deep}]}}");
        }
        assert!(check(&deep).is_none());
    }
}
