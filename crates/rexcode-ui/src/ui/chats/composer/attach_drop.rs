//! Local files dropped on the composer, attached as the links `@` completion
//! writes. Only existing files inside the project are taken. Their metadata is
//! looked at, and they are never opened.

use crownui::ext::{Key, NamedKey};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crownui::prelude::*;
use rexcode_protocol::ConversationId;

use crate::ui::App;
use crate::ui::chats::chips;
use crate::ui::chats::file_mentions::{self, Completion};
use crate::ui::theme::tone;
use crate::ui::theme::typography::sized;

const URI_LIST: &str = "text/uri-list";
/// A longer list is refused whole.
const MAX_BYTES: usize = 64 * 1024;
/// Entries looked at in one drop, which bounds the file system calls.
const MAX_ENTRIES: usize = 32;

/// Why a dropped entry was left out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Skip {
    NotLocal,
    Missing,
    Outside,
    NotFile,
    BadName,
    NoRoom,
    TooMany,
}

impl Skip {
    const ALL: [(Self, &'static str); 7] = [
        (Self::NotLocal, "not a local file"),
        (Self::Missing, "not found"),
        (Self::Outside, "outside the project"),
        (Self::NotFile, "not a regular file"),
        (Self::BadName, "unsupported name"),
        (Self::NoRoom, "no room in the draft or inside code"),
        (Self::TooMany, "over the limit for one drop"),
    ];
}

/// The local path a `file:` URI names. Escapes are decoded once, strictly.
fn local_path(uri: &str) -> Result<PathBuf, Skip> {
    let rest = uri
        .get(..7)
        .filter(|scheme| scheme.eq_ignore_ascii_case("file://"))
        .map(|_| &uri[7..])
        .ok_or(Skip::NotLocal)?;
    let slash = rest.find('/').ok_or(Skip::NotLocal)?;
    let (host, path) = rest.split_at(slash);
    if !(host.is_empty() || host.eq_ignore_ascii_case("localhost")) {
        return Err(Skip::NotLocal);
    }
    // A literal `?` or `#` in a name is always escaped.
    if path.contains(['?', '#']) {
        return Err(Skip::BadName);
    }
    let mut decoded = Vec::with_capacity(path.len());
    let mut bytes = path.bytes();
    let hex = |byte: Option<u8>| byte.and_then(|byte| char::from(byte).to_digit(16));
    while let Some(mut byte) = bytes.next() {
        if byte == b'%' {
            let (Some(high), Some(low)) = (hex(bytes.next()), hex(bytes.next())) else {
                return Err(Skip::BadName);
            };
            byte = u8::try_from(high * 16 + low).map_err(|_| Skip::BadName)?;
        }
        decoded.push(byte);
    }
    let decoded = String::from_utf8(decoded).map_err(|_| Skip::BadName)?;
    if decoded.chars().any(char::is_control) {
        return Err(Skip::BadName);
    }
    Ok(PathBuf::from(decoded))
}

/// The project-relative path of the file at `path`. Links are resolved first,
/// so that none leads out of the project. `root` must be canonical.
fn inside(root: &Path, path: &Path) -> Result<String, Skip> {
    let path = path.canonicalize().map_err(|_| Skip::Missing)?;
    let relative = path.strip_prefix(root).map_err(|_| Skip::Outside)?;
    if !path.metadata().map_err(|_| Skip::Missing)?.is_file() {
        return Err(Skip::NotFile);
    }
    relative
        .to_str()
        .filter(|name| !name.chars().any(char::is_control))
        .map(str::to_owned)
        .ok_or(Skip::BadName)
}

/// The outcome of one drop.
#[derive(Debug, Default, PartialEq, Eq)]
struct Attachment {
    draft: String,
    added: usize,
    already: usize,
    skipped: Vec<Skip>,
}

/// `draft` with a link to each project file in the URI list `data`.
fn attach(draft: &str, root: &Path, data: &[u8]) -> Attachment {
    let mut result = Attachment {
        draft: draft.to_owned(),
        ..Attachment::default()
    };
    if data.len() > MAX_BYTES {
        result.skipped.push(Skip::TooMany);
        return result;
    }
    let Ok(list) = std::str::from_utf8(data) else {
        result.skipped.push(Skip::BadName);
        return result;
    };
    let Ok(root) = root.canonicalize() else {
        result.skipped.push(Skip::Missing);
        return result;
    };
    // Some sources end the list with a NUL.
    let entries = list
        .trim_end_matches('\0')
        .lines()
        .filter(|line| !line.is_empty() && !line.starts_with('#'));
    for (index, uri) in entries.enumerate() {
        if index >= MAX_ENTRIES {
            result.skipped.push(Skip::TooMany);
            continue;
        }
        let path = match local_path(uri).and_then(|path| inside(&root, &path)) {
            Ok(path) => path,
            Err(skip) => {
                result.skipped.push(skip);
                continue;
            }
        };
        if chips::attached(&result.draft).contains(&path) {
            result.already += 1;
            continue;
        }
        let space = if result.draft.is_empty() || result.draft.ends_with(char::is_whitespace) {
            ""
        } else {
            " "
        };
        let link = file_mentions::link(&path);
        let next = format!("{}{space}{link} ", result.draft);
        // A link inside code, or past what chips show, attaches nothing.
        if chips::attached(&next).contains(&path) {
            result.draft = next;
            result.added += 1;
        } else {
            result.skipped.push(Skip::NoRoom);
        }
    }
    result
}

/// What to tell the user about a drop.
fn summary(result: &Attachment) -> String {
    let files = |count: usize| if count == 1 { "file" } else { "files" };
    let mut parts = Vec::new();
    if result.added > 0 {
        parts.push(format!(
            "Attached {} {}.",
            result.added,
            files(result.added)
        ));
    }
    if result.already > 0 {
        parts.push(format!(
            "{} {} already attached.",
            result.already,
            files(result.already)
        ));
    }
    if !result.skipped.is_empty() {
        let mut skipped = format!("Skipped {}:", result.skipped.len());
        let mut separator = " ";
        for (reason, name) in Skip::ALL {
            if result.skipped.contains(&reason) {
                // Writing to a string cannot fail.
                let _ = write!(skipped, "{separator}{name}");
                separator = ", ";
            }
        }
        skipped.push('.');
        parts.push(skipped);
    }
    if parts.is_empty() {
        return "No files were dropped.".to_owned();
    }
    parts.join(" ")
}

/// A message, shown until the draft it was written about changes.
#[derive(Clone, PartialEq)]
struct Note {
    draft: String,
    message: String,
}

/// The drop state of one composer.
#[derive(Clone, Copy)]
pub(super) struct Dropping {
    over: Signal<bool>,
    seen: Signal<Instant>,
    busy: Signal<bool>,
    note: Signal<Option<Note>>,
}

impl Dropping {
    pub(super) fn new(cx: &mut Cx) -> Self {
        Self {
            over: cx.signal(false),
            seen: cx.signal(Instant::now()),
            busy: cx.signal(false),
            note: cx.signal(None),
        }
    }

    /// The line saying what a drop will do, or what the last one did.
    pub(super) fn status(self, app: &App) -> impl View + use<> {
        let ui = app.ui;
        keyed(
            move |rt| {
                if self.over.get(rt) {
                    return "Drop project files to attach them".to_owned();
                }
                let note = self.note.get(rt);
                match note.as_ref() {
                    Some(note) if ui.draft.with(rt, |draft| *draft == note.draft) => {
                        note.message.clone()
                    }
                    _ => String::new(),
                }
            },
            move |cx, message: String| {
                if self.over.with_untracked(cx, |v| *v) {
                    self.expire(cx, Duration::from_secs(6));
                }
                if message.is_empty() {
                    return vstack(()).display_none().boxed();
                }
                text(message)
                    .text_size(sized(12.0))
                    .text_color(tone(ui.scheme, |p| p.muted))
                    .boxed()
            },
        )
        .flex_col()
        .items_stretch()
        .shrink(0.0)
    }

    // Only one timer per visible drag, cancelled with its view.
    fn expire(self, cx: &mut Cx, delay: Duration) {
        cx.spawn(
            async move { tokio::time::sleep(delay).await },
            move |cx, ()| {
                let age = self.seen.with_untracked(cx, Instant::elapsed);
                let left = Duration::from_secs(6).saturating_sub(age);
                if left.is_zero() {
                    self.over.set(cx, false);
                } else if self.over.with_untracked(cx, |v| *v) {
                    self.expire(cx, left);
                }
            },
        );
    }

    /// Makes `target` take files dropped on it for the chat `id`.
    pub(super) fn listen<K: crownui::ext::Kind>(
        self,
        target: Element<K>,
        app: App,
        id: ConversationId,
        completion: Completion,
    ) -> Element<K> {
        target
            .on_drag_over(move |cx, event| {
                // Only a copy is asked for: the source keeps its files.
                if event.offers(URI_LIST) && event.source_actions.contains(DndAction::Copy) {
                    event.accept(URI_LIST);
                    self.seen.set(cx, Instant::now());
                    if self.over.with_untracked(cx, |over| !*over) {
                        self.over.set(cx, true);
                    }
                }
            })
            .on_pointer_move(move |cx, _| {
                if self.over.with_untracked(cx, |v| *v) {
                    self.over.set(cx, false);
                }
            })
            .on_key_down(move |cx, event| {
                if event.key == Key::Named(NamedKey::Escape) && self.over.with_untracked(cx, |v| *v)
                {
                    self.over.set(cx, false);
                    event.prevent_default();
                    event.stop_propagation();
                }
            })
            .on_drag_leave(move |cx, _| self.over.set(cx, false))
            .on_drop(move |cx, event| {
                self.over.set(cx, false);
                if event.mime_type != URI_LIST {
                    return;
                }
                event.stop_propagation();
                self.take(cx, &app, id, completion, &event.data);
            })
    }

    fn take(self, cx: &mut Cx, app: &App, id: ConversationId, completion: Completion, data: &[u8]) {
        let draft = app.ui.draft.with_untracked(cx, String::clone);
        let root = app.controller.try_borrow().ok().and_then(|controller| {
            let controller = controller.as_ref()?;
            (controller.model().selected() == Some(id))
                .then(|| controller.files().root().to_owned())
        });
        let sending = app.ui.chrome.with_untracked(cx, |c| c.sending);
        let Some(root) = root.filter(|_| {
            !sending && !self.busy.with_untracked(cx, |v| *v) && data.len() <= MAX_BYTES
        }) else {
            self.note.set(
                cx,
                Some(Note {
                    draft,
                    message: if data.len() > MAX_BYTES {
                        "File list exceeds 64 KiB."
                    } else {
                        "Files cannot be attached right now."
                    }
                    .into(),
                }),
            );
            return;
        };
        // Local paths may traverse slow mounts. Keep the event loop responsive
        // and never commit a stale edit over a newer draft or another chat.
        let bytes = data.to_owned();
        let app = app.clone();
        self.busy.set(cx, true);
        self.note.set(
            cx,
            Some(Note {
                draft: draft.clone(),
                message: "Checking project files…".into(),
            }),
        );
        cx.spawn(
            async move {
                tokio::task::spawn_blocking(move || {
                    let result = attach(&draft, &root, &bytes);
                    (root, draft, result)
                })
                .await
            },
            move |cx, result| {
                self.busy.set(cx, false);
                let current = app.ui.draft.with_untracked(cx, String::clone);
                let Ok((root, draft, result)) = result else {
                    self.note.set(
                        cx,
                        Some(Note {
                            draft: current,
                            message: "Could not check the dropped files.".into(),
                        }),
                    );
                    return;
                };
                if !app.controller.try_borrow().ok().is_some_and(|c| {
                    c.as_ref().is_some_and(|c| {
                        c.model().selected() == Some(id) && c.files().root() == root
                    })
                }) {
                    return;
                }
                if current != draft || app.ui.chrome.with_untracked(cx, |c| c.sending) {
                    self.note.set(
                        cx,
                        Some(Note {
                            draft: current,
                            message: "Draft changed. Drop the files again.".into(),
                        }),
                    );
                    return;
                }
                let message = summary(&result);
                let next = result.draft;
                self.note.set(
                    cx,
                    Some(Note {
                        draft: next.clone(),
                        message,
                    }),
                );
                if next != draft {
                    app.act(cx, |controller| controller.set_draft(next));
                    completion.generation.update(cx, |g| *g = g.wrapping_add(1));
                }
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn uri(path: &Path) -> String {
        format!("file://{}", path.display())
    }

    #[test]
    fn only_strict_local_file_uris_name_paths() {
        for uri in ["file:///a%20b/%C3%A9", "FILE://localhost/a%20b/%C3%A9"] {
            assert_eq!(local_path(uri), Ok(PathBuf::from("/a b/é")), "{uri}");
        }
        for uri in ["https://x.dev/a", "file://host/a", "file:/a", "/a", "é"] {
            assert_eq!(local_path(uri), Err(Skip::NotLocal), "{uri}");
        }
        for uri in [
            "file:///a%",
            "file:///a%2",
            "file:///a%zz",
            "file:///a%00",
            "file:///a%0A",
            "file:///%FF",
            "file:///a#b",
            "file:///a?b",
        ] {
            assert_eq!(local_path(uri), Err(Skip::BadName), "{uri}");
        }
    }

    #[test]
    fn existing_project_files_are_linked_once_and_others_skipped() -> std::io::Result<()> {
        let outside = tempfile::NamedTempFile::new()?;
        let project = tempfile::tempdir()?;
        let root = project.path().canonicalize()?;
        std::fs::create_dir(root.join("docs"))?;
        std::fs::write(root.join("docs/a b.md"), "")?;
        let file = uri(&root.join("docs")) + "/a%20b.md";
        let list = format!(
            "# comment\r\n{file}\r\n{file}\r\n{}\r\n{}\r\n{}\r\nhttps://x.dev/a\r\n",
            uri(outside.path()),
            uri(&root.join("docs")),
            uri(&root.join("gone")),
        );
        let result = attach("see", &root, list.as_bytes());
        assert_eq!(result.draft, "see [@a b.md](docs/a%20b.md) ");
        assert_eq!((result.added, result.already), (1, 1));
        assert_eq!(
            result.skipped,
            [Skip::Outside, Skip::NotFile, Skip::Missing, Skip::NotLocal]
        );
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn a_link_out_of_the_project_is_refused() -> std::io::Result<()> {
        let outside = tempfile::NamedTempFile::new()?;
        let project = tempfile::tempdir()?;
        let link = project.path().join("escape");
        std::os::unix::fs::symlink(outside.path(), &link)?;
        let result = attach("", project.path(), uri(&link).as_bytes());
        assert_eq!(result.skipped, [Skip::Outside]);
        assert_eq!(result.draft, "");
        Ok(())
    }

    #[test]
    fn code_fences_and_bounds_leave_the_draft_alone() -> std::io::Result<()> {
        let project = tempfile::tempdir()?;
        let root = project.path().canonicalize()?;
        std::fs::write(root.join("a.rs"), "")?;
        let file = uri(&root.join("a.rs"));
        let fenced = attach("```\ncode", &root, file.as_bytes());
        assert_eq!(fenced.draft, "```\ncode");
        assert_eq!(fenced.skipped, [Skip::NoRoom]);
        let many = format!("{file}\n").repeat(MAX_ENTRIES + 2);
        let many = attach("", &root, many.as_bytes());
        assert_eq!((many.added, many.already), (1, MAX_ENTRIES - 1));
        assert_eq!(many.skipped, [Skip::TooMany; 2]);
        let huge = attach("", &root, &vec![b'a'; MAX_BYTES + 1]);
        assert_eq!((huge.added, huge.skipped), (0, vec![Skip::TooMany]));
        Ok(())
    }

    #[test]
    fn the_summary_counts_and_names_each_reason_once() {
        let result = Attachment {
            added: 1,
            already: 2,
            skipped: vec![Skip::Outside, Skip::Missing, Skip::Outside],
            ..Attachment::default()
        };
        assert_eq!(
            summary(&result),
            "Attached 1 file. 2 files already attached. \
             Skipped 3: not found, outside the project."
        );
        assert_eq!(summary(&Attachment::default()), "No files were dropped.");
    }
}
