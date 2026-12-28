//! Links to project files in assistant replies, listed below the reply. A click
//! shows the file in the Files view.
//!
//! Replies are untrusted. Only Markdown links that name a file inside the
//! configured project are listed. Nothing is fetched or launched, and reading
//! the file still goes through the Files view and its workspace checks.

use std::cell::OnceCell;
use std::collections::HashSet;
use std::path::PathBuf;
use std::rc::Rc;

use crownui::prelude::*;

use super::theme::tone;
use super::theme::typography::sized;
use super::{App, markdown, set};
use crate::Controller;
use crate::model::Screen;
use crate::present::Entry;

/// The most links listed for one reply.
const MAX_LINKS: usize = 32;
/// Longer link labels and destinations are not links.
const MAX_LABEL: usize = 512;
const MAX_TARGET: usize = 1024;
/// The most characters of a label that a button shows.
const SHOWN_LABEL: usize = 80;

/// The project directory as absolute links may spell it.
struct Roots {
    project: PathBuf,
    /// Resolved only if a reply has an absolute link.
    spellings: OnceCell<Vec<String>>,
}

impl Roots {
    fn new(project: impl Into<PathBuf>) -> Self {
        Self {
            project: project.into(),
            spellings: OnceCell::new(),
        }
    }

    /// `path` relative to the project, if it is inside.
    fn relative<'a>(&self, path: &'a str) -> Option<&'a str> {
        let spellings = self.spellings.get_or_init(|| {
            let canonical = self.project.canonicalize().ok();
            [Some(self.project.clone()), canonical]
                .into_iter()
                .flatten()
                .filter(|root| root.is_absolute())
                .filter_map(|root| root.into_os_string().into_string().ok())
                .collect()
        });
        spellings.iter().find_map(|root| {
            path.strip_prefix(root.trim_end_matches('/'))?
                .strip_prefix('/')
        })
    }
}

/// Where a link points, relative to the project.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Target {
    path: String,
    line: Option<u32>,
    /// The last line of a range longer than one line.
    end_line: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Link {
    /// What the button says. It always includes the real path.
    title: String,
    target: Target,
}

/// A positive decimal number.
fn number(text: &str) -> Option<u32> {
    if !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse().ok().filter(|&number| number > 0)
}

type Lines = (u32, Option<u32>);

fn range(first: u32, last: u32) -> Option<Lines> {
    (last >= first).then_some((first, (last > first).then_some(last)))
}

/// `L12`, `L12C5`, `L12-20` or `L12C1-L20C3`.
fn fragment_lines(text: &str) -> Option<Lines> {
    let position = |text: &str| {
        let text = text.strip_prefix('L').unwrap_or(text);
        match text.split_once('C') {
            Some((line, column)) => number(column).and(number(line)),
            None => number(text),
        }
    };
    match text.split_once('-') {
        Some((first, last)) => range(position(first)?, position(last)?),
        None => Some((position(text)?, None)),
    }
}

/// `12`, `12:5` or `12-20`.
fn suffix_lines(text: &str) -> Option<Lines> {
    if let Some((first, last)) = text.split_once('-') {
        range(number(first)?, number(last)?)
    } else if let Some((line, column)) = text.split_once(':') {
        number(column)?;
        Some((number(line)?, None))
    } else {
        Some((number(text)?, None))
    }
}

/// Decodes percent escapes once. Malformed ones are kept as written.
fn decode(text: &str) -> Option<String> {
    let hex = |byte: u8| char::from(byte).to_digit(16);
    let mut bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    while let Some((&first, mut rest)) = bytes.split_first() {
        let mut byte = first;
        if first == b'%'
            && let [high, low, after @ ..] = rest
            && let (Some(high), Some(low)) = (hex(*high), hex(*low))
        {
            byte = u8::try_from(high * 16 + low).ok()?;
            rest = after;
        }
        decoded.push(byte);
        bytes = rest;
    }
    String::from_utf8(decoded).ok()
}

/// The project file a link destination names, if it names one safely.
fn resolve(destination: &str, roots: &Roots) -> Option<Target> {
    let mut rest = destination;
    let mut lines = None;
    // A `#` followed by a `/` is part of a directory name.
    if let Some((before, fragment)) = rest.rsplit_once('#')
        && !fragment.contains('/')
    {
        rest = before;
        let numbered = fragment
            .strip_prefix('L')
            .is_some_and(|after| after.starts_with(|c: char| c.is_ascii_digit()));
        if numbered {
            lines = Some(fragment_lines(fragment)?);
        }
    }
    if let Some(local) = rest.strip_prefix("file://") {
        if !local.starts_with('/') {
            return None;
        }
        rest = local;
    }
    // Anything but a line number after a colon is a URL scheme or a drive.
    if let Some((before, suffix)) = rest.split_once(':') {
        let suffix = suffix_lines(suffix)?;
        rest = before;
        lines = lines.or(Some(suffix));
    }
    if rest.starts_with(['~', '?']) || rest.starts_with("//") {
        return None;
    }
    let decoded = decode(rest)?;
    if decoded.contains(|c: char| c == '\\' || c.is_control()) {
        return None;
    }
    let path = if decoded.starts_with('/') {
        roots.relative(&decoded)?
    } else {
        &decoded
    };
    if path.split('/').any(|part| matches!(part, "" | "." | "..")) {
        return None;
    }
    let name = path.rsplit('/').next()?;
    // Only names with an extension, or dot files, look like files.
    if name.rsplit_once('.')?.1.is_empty() {
        return None;
    }
    Some(Target {
        path: path.to_owned(),
        line: lines.map(|(line, _)| line),
        end_line: lines.and_then(|(_, end)| end),
    })
}

/// The index of the `]` closing a label that starts `text`.
fn label_end(text: &str) -> Option<usize> {
    let mut depth = 0_usize;
    let mut escaped = false;
    for (at, byte) in text.bytes().enumerate().take(MAX_LABEL) {
        match byte {
            _ if escaped => escaped = false,
            b'\\' => escaped = true,
            b'[' => depth += 1,
            b']' if depth == 0 => return Some(at),
            b']' => depth -= 1,
            _ => {}
        }
    }
    None
}

/// The destination of a link, from the text after its `(`, and how many bytes
/// the link takes up to and including its `)`.
fn destination(text: &str) -> Option<(&str, usize)> {
    // Limit work before looking for a closing delimiter, including the
    // optional title. Many unmatched openers must not rescan the whole reply.
    let text = &text[..text.floor_char_boundary(MAX_TARGET + MAX_LABEL + 6)];
    let (target, end) = if let Some(angled) = text.strip_prefix('<') {
        let end = angled.find(['>', '\n'])?;
        angled[end..].starts_with('>').then_some(())?;
        (&angled[..end], end + 2)
    } else {
        let mut depth = 0_usize;
        let end = text.bytes().position(|byte| match byte {
            b'(' => {
                depth += 1;
                false
            }
            b')' if depth == 0 => true,
            b')' => {
                depth -= 1;
                false
            }
            byte => byte.is_ascii_whitespace(),
        })?;
        (&text[..end], end)
    };
    if target.len() > MAX_TARGET {
        return None;
    }
    let mut after = text[end..].trim_start();
    // An optional quoted title.
    if let Some(quote @ ('"' | '\'')) = after.chars().next() {
        let close = after[1..].find(quote)?;
        after = after[close + 2..].trim_start();
    }
    let after = after.strip_prefix(')')?;
    Some((target, text.len() - after.len()))
}

/// Calls `found` with the label and destination of each link in one paragraph.
/// Code spans and images are not links.
pub(super) fn scan<'a>(
    text: &'a str,
    budget: &mut usize,
    found: &mut impl FnMut(&'a str, &'a str) -> bool,
) -> bool {
    let bytes = text.as_bytes();
    let mut at = 0;
    while at < bytes.len() {
        if matches!(bytes[at], b'[' | b'`') {
            if *budget == 0 {
                return false;
            }
            *budget -= 1;
        }
        match bytes[at] {
            b'\\' => at += 2,
            b'`' => {
                let run = |from: usize| bytes[from..].iter().take_while(|&&b| b == b'`').count();
                let length = run(at);
                let mut close = at + length;
                at = close;
                while let Some(next) = bytes[close..].iter().position(|&b| b == b'`') {
                    close += next;
                    let other = run(close);
                    close += other;
                    if other == length {
                        at = close;
                        break;
                    }
                }
            }
            b'[' => {
                let image = at > 0 && bytes[at - 1] == b'!';
                let link = label_end(&text[at + 1..]).and_then(|end| {
                    let label = &text[at + 1..at + 1 + end];
                    let after = text[at + end + 2..].strip_prefix('(')?;
                    let (target, used) = destination(after)?;
                    Some((label, target, end + 3 + used))
                });
                match link {
                    Some((label, target, used)) => {
                        if !image && !found(label, target) {
                            return false;
                        }
                        at += used;
                    }
                    None => at += 1,
                }
            }
            _ => at += 1,
        }
    }
    true
}

/// Calls `paragraph` with each run of lines outside code fences.
pub(super) fn prose<'a>(source: &'a str, mut paragraph: impl FnMut(&'a str) -> bool) {
    let mut fence = None;
    let (mut start, mut at) = (0, 0);
    for line in source.split_inclusive('\n') {
        let end = at + line.len();
        let bare = line.trim_end_matches(['\n', '\r']);
        let outside = if let Some(open) = fence {
            if markdown::closes(bare, open) {
                fence = None;
            }
            false
        } else if let Some((open, _)) = markdown::opening(bare) {
            fence = Some(open);
            false
        } else {
            !bare.trim().is_empty()
        };
        if !outside {
            if !paragraph(&source[start..at]) {
                return;
            }
            start = end;
        }
        at = end;
    }
    paragraph(&source[start..]);
}

fn title(label: &str, target: &Target) -> String {
    let mut place = target.path.clone();
    if let Some(line) = target.line {
        place.push_str(&format!(":{line}"));
    }
    if let Some(end) = target.end_line {
        place.push_str(&format!("-{end}"));
    }
    let label: String = label
        .chars()
        .filter(|&c| !matches!(c, '`' | '*' | '\\') && !c.is_control())
        .take(SHOWN_LABEL)
        .collect();
    match label.trim() {
        "" => place,
        label if label == target.path => place,
        label => format!("{label} · {place}"),
    }
}

/// The project files a reply links to, in order, each place once.
fn links(source: &str, roots: &Roots, hide_emails: bool) -> Vec<Link> {
    let mut links = Vec::new();
    // Only automatic navigation is bounded. The reply is shown in full.
    let source = &source[..source.floor_char_boundary(128 * 1024)];
    let mut budget = 1024;
    if !source.contains("](") {
        return links;
    }
    let mut seen = HashSet::new();
    prose(source, |paragraph| {
        scan(paragraph, &mut budget, &mut |label, destination| {
            let Some(target) = resolve(destination, roots) else {
                return true;
            };
            if !seen.insert(target.clone()) {
                return true;
            }
            let mut title = title(label, &target);
            if hide_emails {
                super::private::hide(&mut title, &Default::default(), &mut Vec::new());
            }
            links.push(Link { title, target });
            links.len() < MAX_LINKS
        })
    });
    links
}

/// Shows `path` in the Files view without discarding edits.
pub(super) fn open(controller: &mut Controller, path: &str) {
    // First, as this starts the files thread.
    controller.show(Screen::Files);
    let files = controller.files_mut();
    let parent = path.rsplit_once('/').map_or("", |(parent, _)| parent);
    if files.directory() != parent {
        files.enter(parent);
    }
    if files.path() == Some(path) && files.dirty() {
        // Already in the editor. Reading it again would ask to discard.
        files.keep();
    } else {
        files.select(path);
    }
}

/// The buttons for the files, then the web pages, an assistant reply links to.
pub(super) fn view(cx: &mut Cx, app: App, item: Signal<Entry>) -> impl View + use<> {
    let scheme = app.ui.scheme;
    let shown = cx.signal(Vec::new());
    let controller = Rc::clone(&app.controller);
    let mut roots = None;
    cx.effect(move |runtime| {
        let hide_emails = scheme.with(runtime, |look| look.hide_emails);
        if roots.is_none() {
            roots = controller.try_borrow().ok().and_then(|controller| {
                let files = controller.as_ref()?.files();
                Some(Roots::new(files.root()))
            });
        }
        let found = item.with(runtime, |entry| match &roots {
            Some(roots) => links(&entry.text, roots, hide_emails),
            None => Vec::new(),
        });
        set(runtime, shown, found);
    });
    let web = super::web_links::view(cx, scheme, item);
    let files = for_each(shown, Link::clone, move |cx, link| {
        let link = link.with_untracked(cx, Link::clone);
        let app = app.clone();
        let path = link.target.path;
        vstack(
            button(link.title)
                .role(Role::Link)
                .self_start()
                .text_size(sized(12.0))
                .bg(tone(scheme, |p| p.raised))
                .on_click(move |cx, _| app.act(cx, |controller| open(controller, &path))),
        )
        .items_stretch()
        .pt(4.0)
    })
    .flex_col()
    .items_stretch();
    vstack((files, web)).items_stretch()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(destination: &str) -> Option<(String, Option<u32>, Option<u32>)> {
        resolve(destination, &Roots::new("/work/comet"))
            .map(|target| (target.path, target.line, target.end_line))
    }

    #[test]
    fn resolves_project_paths_and_line_forms() {
        for (destination, path, line, end) in [
            ("src/lib.rs", "src/lib.rs", None, None),
            ("/work/comet/src/lib.rs:42:7", "src/lib.rs", Some(42), None),
            (
                "file:///work/comet/README.md#L12",
                "README.md",
                Some(12),
                None,
            ),
            ("src/lib.rs:10-12", "src/lib.rs", Some(10), Some(12)),
            ("src/lib.rs#L10C2-L14C1", "src/lib.rs", Some(10), Some(14)),
            ("src/lib.rs#L12C5", "src/lib.rs", Some(12), None),
            ("src/lib.rs:10-10", "src/lib.rs", Some(10), None),
            ("docs/readme.md#install", "docs/readme.md", None, None),
            ("docs/we#ird/file.md", "docs/we#ird/file.md", None, None),
            ("a%20b/it's%23.txt", "a b/it's#.txt", None, None),
            ("a%zz.md", "a%zz.md", None, None),
            ("docs/.env", "docs/.env", None, None),
        ] {
            assert_eq!(at(destination), Some((path.into(), line, end)));
        }
    }

    #[test]
    fn rejects_unsafe_outside_and_unfileshaped_destinations() {
        for destination in [
            "~/notes.md",
            "#section",
            "?query.md",
            "Makefile",
            "docs.v2/readme",
            "a:b/file.md",
            "C:/dir/file.md",
            "https://example.com/file.rs",
            "mailto:dev@example.com",
            "../secret.rs",
            "src/../../secret.rs",
            "%2E%2E/secret.md",
            "src/./lib.rs",
            "src//lib.rs",
            "a%5Cb.md",
            "a%00b.md",
            "//work/comet/a.rs",
            "%2Fetc/passwd.txt",
            "/work/comet-other/src/lib.rs",
            "file://localhost/work/comet/a.rs",
            "src/lib.rs:0",
            "src/lib.rs:12:0",
            "src/lib.rs:20-10",
            "src/lib.rs#L0",
            "src/lib.rs#L5-3",
        ] {
            assert_eq!(at(destination), None, "{destination}");
        }
    }

    #[test]
    fn lists_markdown_links_outside_code_once() {
        let source = "See [`the` parser](src/parse.rs \"title\"), [again](src/parse.rs)\n\
                      and [spaced](<a b.md>) but not ![image](i.png) or `[code](c.rs)`.\n\
                      ``` rust\n[fenced](f.rs)\n```\n\
                      [web](https://example.com/a.rs) [paren](a(1).rs) [open](d.rs";
        let found = links(source, &Roots::new("."), false);
        let titles: Vec<_> = found.iter().map(|link| link.title.as_str()).collect();
        assert_eq!(
            titles,
            [
                "the parser · src/parse.rs",
                "spaced · a b.md",
                "paren · a(1).rs"
            ]
        );
    }

    #[test]
    fn malformed_links_have_a_fixed_work_budget() {
        let source = "[x](".repeat(20_000);
        let mut budget = 8;
        assert!(!scan(&source, &mut budget, &mut |_, _| unreachable!()));
        assert_eq!(budget, 0);
        assert!(destination(&format!("a.rs{} )", " ".repeat(100_000))).is_none());
        let mut calls = 0;
        let mut budget = 100;
        assert!(!scan("[x](x.rs)[y](y.rs)", &mut budget, &mut |_, _| {
            calls += 1;
            false
        }));
        assert_eq!(calls, 1);
    }

    #[test]
    fn listing_is_bounded_and_hides_addresses() {
        let source: String = (0..50).map(|n| format!("[f](f{n}.rs) ")).collect();
        assert_eq!(links(&source, &Roots::new("."), false).len(), MAX_LINKS);
        let found = links("[mara@halcyon.dev](a.rs)", &Roots::new("."), true);
        assert!(!found[0].title.contains("mara@"));
    }
}
