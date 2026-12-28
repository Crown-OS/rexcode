//! Email addresses in assistant replies are shown as stand-ins until a switch
//! below the reply reveals them.
//!
//! This keeps addresses out of sight, for screen shares and screenshots. It is
//! not redaction: the transcript itself is unchanged.

use std::collections::BTreeSet;

use crownui::prelude::*;

use super::theme::typography::sized;
use super::theme::{Look, tone};

/// The most switches one reply has. Later addresses stay hidden.
const MAX_SWITCHES: usize = 32;
const ALPHABET: &[u8] = b"abcdefghjkmnpqrstuvwxyz23456789";

/// A letter or digit of an alphabetic script. Chinese, Japanese and Korean text
/// is written against an address without spaces, so it is not part of one.
fn letter(character: char) -> bool {
    character.is_alphanumeric() && character < '\u{2E80}'
}

fn local(character: char) -> bool {
    letter(character) || matches!(character, '.' | '_' | '%' | '+' | '-')
}

fn domain(character: char) -> bool {
    letter(character) || matches!(character, '.' | '-')
}

/// The byte range of the address around the `@` at `at`, starting no earlier
/// than `from`.
fn address(text: &str, at: usize, from: usize) -> Option<(usize, usize)> {
    let start = text[..at].trim_end_matches(local).len().max(from);
    let after = &text[at + 1..];
    let run = after.len() - after.trim_start_matches(domain).len();
    let host = after[..run].trim_end_matches(['.', '-']);
    let (name, top) = host.rsplit_once('.')?;
    let valid = start < at
        && name.split('.').all(|label| !label.is_empty())
        && top.chars().nth(1).is_some()
        && top.chars().all(char::is_alphabetic);
    valid.then_some((start, at + 1 + host.len()))
}

/// Looks like an address, and is the same for it every time. It takes as many
/// bytes, so that offsets into the text stay valid, and keeps the separators.
fn stand_in(address: &str) -> String {
    // FNV-1a.
    let seed = address.bytes().fold(0x811c_9dc5_u32, |hash, byte| {
        (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193)
    });
    let mut out = String::with_capacity(address.len());
    for character in address.chars() {
        if matches!(character, '@' | '.' | '-' | '_' | '+') {
            out.push(character);
            continue;
        }
        for _ in 0..character.len_utf8() {
            let place = out.len() as u32;
            let mut mixed = seed.wrapping_add(place.wrapping_mul(0x9e37_79b9));
            mixed = (mixed ^ (mixed >> 16)).wrapping_mul(0x85eb_ca6b);
            mixed ^= mixed >> 13;
            out.push(char::from(ALPHABET[mixed as usize % ALPHABET.len()]));
        }
    }
    out
}

/// Replaces every address in `text` which is not `revealed`, and adds each
/// address met to `found`.
pub(super) fn hide(text: &mut String, revealed: &BTreeSet<String>, found: &mut Vec<String>) {
    let mut masked = String::new();
    // How much of `text` is in `masked`, and where the last address ended.
    let (mut copied, mut end) = (0, 0);
    for (at, _) in text.match_indices('@') {
        let Some((start, next)) = address(text, at, end) else {
            continue;
        };
        end = next;
        let value = &text[start..next];
        if found.len() < MAX_SWITCHES && !found.iter().any(|known| known == value) {
            found.push(value.to_owned());
        }
        if !revealed.contains(value) {
            masked.push_str(&text[copied..start]);
            masked.push_str(&stand_in(value));
            copied = next;
        }
    }
    if copied > 0 {
        masked.push_str(&text[copied..]);
        *text = masked;
    }
}

/// One switch for each address of a reply. A switch is named by the stand-in,
/// never by the address.
pub(super) fn switches(
    addresses: Signal<Vec<String>>,
    revealed: Signal<BTreeSet<String>>,
    scheme: Signal<Look>,
) -> impl View {
    for_each(addresses, String::clone, move |cx, item| {
        let address = item.with_untracked(cx, String::clone);
        let name = stand_in(&address);
        let shown = {
            let address = address.clone();
            move |rt: &mut Runtime| revealed.with(rt, |revealed| revealed.contains(&address))
        };
        let checked = shown.clone();
        let label = bind(move |rt| {
            let verb = if shown(rt) { "Hide" } else { "Show" };
            format!("{verb} email {name}")
        });
        let switch = button(label)
            .role(Role::Switch)
            .text_size(sized(11.0))
            .bg(tone(scheme, |p| p.raised))
            .on_click(move |cx, _| {
                revealed.update(cx, |revealed| {
                    if !revealed.remove(&address) {
                        revealed.insert(address.clone());
                    }
                });
            });
        super::markdown::mounted(switch, move |cx, node| cx.bind_checked(node, checked)).pt(6.0)
    })
    .flex_row()
    .flex_wrap()
    .gap(6.0)
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU128;

    use ::semantics::{Role, SemanticId, UiAction};
    use crownui::ext::Ui;
    use rexcode_protocol::MessageId;

    use super::*;
    use crate::present::{Entry, EntryKey, Speaker};
    use crate::ui::theme::preferences::TextWeight;

    fn hidden(text: &str) -> (String, Vec<String>) {
        let mut text = text.to_owned();
        let mut found = Vec::new();
        hide(&mut text, &BTreeSet::new(), &mut found);
        (text, found)
    }

    #[test]
    fn stand_ins_are_stable_as_long_and_keep_separators() {
        for address in ["ines_duarte+zeron@north-wind.io", "josé@exämple.de"] {
            let other = stand_in(address);
            assert_eq!(other, stand_in(address));
            assert_ne!(other, address);
            assert_eq!(other.len(), address.len());
            for (at, mark) in address.match_indices(['@', '.', '-', '_', '+']) {
                assert_eq!(&other[at..at + 1], mark);
            }
        }
    }

    #[test]
    fn finds_addresses_within_punctuation_and_other_scripts() {
        let (text, found) =
            hidden("**mara@halcyon.dev**, <theo.l@halcyon.dev>. 宛先a@b.coです a@b.co.");
        assert_eq!(found, ["mara@halcyon.dev", "theo.l@halcyon.dev", "a@b.co"]);
        assert!(found.iter().all(|address| !text.contains(address.as_str())));
        assert!(text.starts_with("**") && text.contains("宛先") && text.ends_with('.'));
        for plain in [
            "@scope/pkg",
            "a@b",
            "pkg@1.2.3",
            "a@.com",
            "x @ y.com",
            "@@",
        ] {
            assert_eq!(hidden(plain), (plain.to_owned(), Vec::new()));
        }
    }

    #[test]
    fn switches_are_bounded_but_every_address_is_hidden() {
        let source: String = (0..40).map(|n| format!("u{n}@host.dev ")).collect();
        let (text, found) = hidden(&source);
        assert_eq!(found.len(), MAX_SWITCHES);
        assert!(!text.contains("@host.dev u") && !text.contains("u39@host.dev"));
        assert_eq!(text.len(), source.len());
    }

    /// Every name and value on screen, and the switch named `name`.
    fn read(ui: &mut Ui, name: &str) -> (String, Option<SemanticId>) {
        // Without frames, a resize is what marks the semantic tree stale.
        for size in [800.0, 801.0] {
            ui.set_viewport(Size::new(size, size));
        }
        let tree = ui.semantic_tree();
        let mut switch = None;
        let mut stack: Vec<SemanticId> = tree.root().into_iter().collect();
        while let Some(id) = stack.pop() {
            if let Some(node) = tree.get(id) {
                if node.role == Role::Switch && node.name.as_deref() == Some(name) {
                    switch = Some(id);
                }
                stack.extend(node.children.iter().copied());
            }
        }
        (tree.to_string(), switch)
    }

    #[test]
    fn a_switch_reveals_one_address_and_hides_it_again() -> anyhow::Result<()> {
        const FIRST: &str = "mara@halcyon.dev";
        const SECOND: &str = "theo@halcyon.dev";
        let source = format!("# {FIRST}\n\n|Who|\n|---|\n|{SECOND}|\n\n```\n{FIRST}\n```");
        let mut ui = Ui::new(component(move |cx| {
            let item = cx.signal(Entry {
                key: EntryKey::Message(MessageId::new(NonZeroU128::MIN)),
                speaker: Speaker::Assistant,
                text: source,
                unsent: None,
            });
            let scheme = cx.signal(Look {
                hide_emails: true,
                scheme: ColorScheme::Light,
                accent: None,
                weight: TextWeight::default(),
            });
            super::super::markdown::reply(cx, item, scheme, std::rc::Rc::new(|_, _, _| {}))
        }));
        let show = format!("Show email {}", stand_in(FIRST));
        let hide = format!("Hide email {}", stand_in(FIRST));

        let (tree, switch) = read(&mut ui, &show);
        assert!(!tree.contains(FIRST) && !tree.contains(SECOND), "{tree}");
        assert!(tree.contains(&stand_in(SECOND)), "{tree}");

        ui.perform(
            switch.ok_or_else(|| anyhow::anyhow!("no switch"))?,
            &UiAction::Click,
        )?;
        let (tree, switch) = read(&mut ui, &hide);
        assert!(tree.contains(FIRST) && !tree.contains(SECOND), "{tree}");

        ui.perform(
            switch.ok_or_else(|| anyhow::anyhow!("no switch"))?,
            &UiAction::Click,
        )?;
        let (tree, _) = read(&mut ui, &show);
        assert!(!tree.contains(FIRST), "{tree}");
        Ok(())
    }
}
