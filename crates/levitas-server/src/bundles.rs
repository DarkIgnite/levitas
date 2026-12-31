//! What is in bundles, after the Minecraft Wiki's "Bundle" page: up to a stack's worth of
//! items, of which one that stacks to 16 takes four times the room of one that stacks to
//! 64. A bundle in a bundle takes a sixteenth and what is in it, a hive with bees all of
//! it, and shulker boxes do not go in. The first item is the one put in last.
//!
//! The contents are the `minecraft:bundle_contents` component. Every set of contents is
//! kept for the life of the server (`item_extras.rs`), so once players have filled that
//! store nothing more goes into bundles.

use levitas_nbt::Tag;
use levitas_registry::item_has_tag;

use crate::inventory::Stack;

const CONTENTS: &str = "minecraft:bundle_contents";
/// How deep bundles may lie in bundles when their room is worked out.
const DEEPEST: u32 = 16;

/// Whether a stack is a bundle, full or empty.
pub fn is_bundle(stack: &Stack) -> bool {
    !stack.is_empty()
        && stack
            .info()
            .is_some_and(|i| item_has_tag(i.name, "minecraft:bundles"))
        && stack.has_component(CONTENTS)
}

/// What is in a bundle, the item put in last first.
pub fn contents(bundle: &Stack) -> Vec<Stack> {
    match bundle.component(CONTENTS) {
        Some(Tag::List(items)) => items
            .iter()
            .filter_map(Tag::as_compound)
            .map(Stack::from_nbt)
            .filter(|s| !s.is_empty())
            .collect(),
        _ => Vec::new(),
    }
}

fn with_contents(bundle: Stack, items: &[Stack]) -> Stack {
    let items: Vec<Tag> = items.iter().map(|s| Tag::Compound(s.to_nbt())).collect();
    // As it comes when it is empty, so that empty bundles are all alike.
    bundle.with_component(CONTENTS, Some(Tag::List(items)))
}

/// The part of a bundle one item of a stack takes up.
fn weight(stack: &Stack, deep: u32) -> f64 {
    if deep >= DEEPEST {
        return 1.0;
    }
    if is_bundle(stack) {
        return 1.0 / 16.0 + filled(&contents(stack), deep + 1);
    }
    let bees = |t: Tag| t.as_list().is_some_and(|l| !l.is_empty());
    if stack.component("minecraft:bees").is_some_and(bees) {
        return 1.0;
    }
    1.0 / f64::from(stack.max_stack().max(1))
}

fn filled(items: &[Stack], deep: u32) -> f64 {
    items
        .iter()
        .map(|s| weight(s, deep) * f64::from(s.count))
        .sum()
}

/// Puts as much of `stack` into `bundle` as fits. Returns how many items went in. Bundles
/// in a pile (a data pack may let them stack) hold the same things: neither this nor
/// [`take`] works on more than one, or the items would be there for each.
pub fn insert(bundle: &mut Stack, stack: &Stack) -> i32 {
    let boxed = |i: &levitas_registry::ItemInfo| item_has_tag(i.name, "minecraft:shulker_boxes");
    if bundle.count != 1
        || stack.is_empty()
        || stack.info().is_none_or(boxed)
        || !crate::item_extras::has_room()
    {
        return 0;
    }
    let mut items = contents(bundle);
    let room = 1.0 - filled(&items, 0);
    // A little over, for thirds and the like.
    let fit = ((room / weight(stack, 0) + 1e-6).floor().max(0.0) as i32).min(stack.count);
    if fit <= 0 {
        return 0;
    }
    let same = (stack.max_stack() > 1)
        .then(|| items.iter().position(|s| s.same_kind(stack)))
        .flatten();
    let there = same.map_or(0, |i| items.remove(i).count);
    items.insert(0, stack.with_count(there + fit));
    *bundle = with_contents(*bundle, &items);
    fit
}

/// Takes the item at `index` out of a bundle, or the last one put in.
pub fn take(bundle: &mut Stack, index: Option<usize>) -> Option<Stack> {
    let mut items = contents(bundle);
    if bundle.count != 1 || items.is_empty() {
        return None;
    }
    let index = index.filter(|&i| i < items.len()).unwrap_or(0);
    let taken = items.remove(index);
    *bundle = with_contents(*bundle, &items);
    Some(taken)
}

/// Puts what [`take`] took out, or the rest of it, back as the last thing put in. Unlike
/// [`insert`] this always works: it was in there before.
pub fn put_back(bundle: &mut Stack, stack: Stack) {
    if stack.is_empty() {
        return;
    }
    let mut items = contents(bundle);
    items.insert(0, stack);
    *bundle = with_contents(*bundle, &items);
}

#[cfg(test)]
mod tests {
    use super::*;
    use levitas_registry::ItemInfo;

    fn stack(name: &str, count: i32) -> Stack {
        Stack::new(
            ItemInfo::id_of(&format!("minecraft:{name}")).unwrap(),
            count,
        )
    }

    #[test]
    fn a_bundle_takes_a_stacks_worth() {
        let mut bundle = stack("bundle", 1);
        assert!(is_bundle(&bundle) && !is_bundle(&stack("stick", 1)));
        assert_eq!(insert(&mut bundle, &stack("stick", 32)), 32);
        assert_eq!(insert(&mut bundle, &stack("ender_pearl", 16)), 8);
        assert_eq!(insert(&mut bundle, &stack("stick", 1)), 0, "full");
        let inside: Vec<i32> = contents(&bundle).iter().map(|s| s.count).collect();
        assert_eq!(inside, [8, 32], "the last first");
        // More of the same joins it and comes to the front.
        assert_eq!(take(&mut bundle, None).unwrap().count, 8);
        assert_eq!(insert(&mut bundle, &stack("stone", 1)), 1);
        assert_eq!(insert(&mut bundle, &stack("stick", 64)), 31);
        let inside = contents(&bundle);
        assert_eq!((inside.len(), inside[0].count), (2, 63));
        assert_eq!(take(&mut bundle, Some(1)).unwrap(), stack("stone", 1));
        take(&mut bundle, None);
        assert!(take(&mut bundle, None).is_none());
        assert!(bundle.same_kind(&stack("bundle", 1)), "empty as new");
    }

    #[test]
    fn a_pile_of_bundles_neither_takes_nor_gives() {
        let mut full = stack("bundle", 1);
        insert(&mut full, &stack("diamond", 3));
        let mut pile = full.with_count(2);
        assert!(take(&mut pile, None).is_none());
        assert_eq!(insert(&mut pile, &stack("diamond", 1)), 0);
        assert_eq!(pile, full.with_count(2));
    }

    #[test]
    fn bundles_go_into_bundles_and_boxes_do_not() {
        let mut inner = stack("red_bundle", 1);
        insert(&mut inner, &stack("dirt", 32));
        let mut outer = stack("bundle", 1);
        assert_eq!(insert(&mut outer, &inner), 1);
        // Half of it and a sixteenth are taken.
        assert_eq!(insert(&mut outer, &stack("dirt", 64)), 28);
        assert_eq!(insert(&mut outer, &stack("shulker_box", 1)), 0);
        let mut sword = stack("bundle", 1);
        assert_eq!(insert(&mut sword, &stack("iron_sword", 1)), 1);
        assert_eq!(insert(&mut sword, &stack("dirt", 1)), 0);
        // It survives being saved.
        assert_eq!(Stack::from_nbt(&outer.to_nbt()), outer);
    }
}
