//! Project PNGs that an assistant reply shows with `![alt](path)`, drawn under
//! the reply, and the gallery they open in.
//!
//! Replies are untrusted. URLs and home paths are never read. Every read and
//! decode happens off the UI thread, through the Files view's bounded PNG
//! loader, which stays inside the project and follows no links.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;
use std::time::Duration;

use crownui::ext::{Key, Kind, Listener, NamedKey, NodeId};
use crownui::prelude::*;
use rexcode_workspace::Workspace;

use super::super::files::picture::{self, Picture};
use super::super::theme::typography::sized;
use super::super::theme::{Look, tone};
use super::super::{file_links, private, set};
use crate::present::{Entry, EntryKey};

/// The most pictures drawn for one reply.
const MAX_PICTURES: usize = 8;
/// Pictures further into a reply than this are not drawn.
const MAX_SCANNED: usize = 128 * 1024;
const MAX_ALT: usize = 512;
const MAX_TARGET: usize = 1024;
/// The largest a picture is drawn in the transcript.
const THUMB_WIDTH: u32 = 660;
const THUMB_HEIGHT: u32 = 420;
/// Bounds of the thumbnails kept for one chat view.
const CACHED_ENTRIES: usize = 48;
const CACHED_BYTES: usize = 32 * 1024 * 1024;
/// The most files read and decoded at once, across the window.
const WORKERS: usize = 2;
const POLL: Duration = Duration::from_millis(15);

/// One picture a reply names.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Reference {
    /// Relative to the project, or an absolute path still to be checked.
    path: String,
    alt: String,
}

/// The local path a destination names. URLs, drives and home paths are not one.
fn local(destination: &str) -> Option<String> {
    let destination = match destination.strip_prefix("file://") {
        Some(path) if path.starts_with('/') => path,
        Some(_) => return None,
        None => destination,
    };
    if destination.starts_with(['~', '#', '?'])
        || destination.starts_with("//")
        || destination.contains(':')
    {
        return None;
    }
    let mut bytes = Vec::with_capacity(destination.len());
    let mut rest = destination.as_bytes();
    let hex = |byte: u8| char::from(byte).to_digit(16);
    while let Some((&first, mut after)) = rest.split_first() {
        let mut byte = first;
        if first == b'%'
            && let [high, low, tail @ ..] = after
            && let (Some(high), Some(low)) = (hex(*high), hex(*low))
        {
            byte = u8::try_from(high * 16 + low).ok()?;
            after = tail;
        }
        bytes.push(byte);
        rest = after;
    }
    let path = String::from_utf8(bytes).ok()?;
    let safe = !path.is_empty()
        && !path.starts_with(['~', '#', '?'])
        && !path.contains(':')
        && !path.starts_with("//")
        && !path.contains(|c: char| c == '\\' || c.is_control())
        && path.split('/').all(|part| part != "..");
    safe.then_some(path)
}

/// The alt text, destination and length of an image starting `text`, which
/// follows its `![`.
fn image_at(text: &str) -> Option<(&str, &str, usize)> {
    let mut depth = 0_usize;
    let mut escaped = false;
    let end = text.bytes().take(MAX_ALT).position(|byte| {
        match byte {
            _ if escaped => escaped = false,
            b'\\' => escaped = true,
            b'[' => depth += 1,
            b']' if depth == 0 => return true,
            b']' => depth -= 1,
            _ => {}
        }
        false
    })?;
    let after = text[end + 1..].strip_prefix('(')?;
    let after = &after[..after.floor_char_boundary(MAX_TARGET + MAX_ALT)];
    let (target, mut at) = if let Some(angled) = after.strip_prefix('<') {
        let close = angled.find(['>', '\n'])?;
        angled[close..].starts_with('>').then_some(())?;
        (&angled[..close], close + 2)
    } else {
        let mut depth = 0_usize;
        let close = after.bytes().position(|byte| match byte {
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
        (&after[..close], close)
    };
    let mut tail = after[at..].trim_start();
    if let Some(quote @ ('"' | '\'')) = tail.chars().next() {
        let close = tail[1..].find(quote)?;
        tail = tail[close + 2..].trim_start();
    }
    tail = tail.strip_prefix(')')?;
    at = after.len() - tail.len();
    (target.len() <= MAX_TARGET).then_some((&text[..end], target, end + 2 + at))
}

/// The local pictures `source` shows outside code, in order, each path once.
fn references(source: &str, hide_emails: bool) -> Vec<Reference> {
    let mut found: Vec<Reference> = Vec::new();
    let source = &source[..source.floor_char_boundary(MAX_SCANNED)];
    if !source.contains("![") {
        return found;
    }
    let mut budget = 1024_usize;
    file_links::prose(source, |paragraph| {
        let bytes = paragraph.as_bytes();
        let run = |from: usize| bytes[from..].iter().take_while(|&&b| b == b'`').count();
        let mut at = 0;
        while at < bytes.len() {
            if matches!(bytes[at], b'!' | b'`') {
                if budget == 0 || found.len() == MAX_PICTURES {
                    return false;
                }
                budget -= 1;
            }
            match bytes[at] {
                b'\\' => at += 2,
                b'`' => {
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
                b'!' if bytes.get(at + 1) == Some(&b'[') => {
                    let Some((alt, target, used)) = image_at(&paragraph[at + 2..]) else {
                        at += 2;
                        continue;
                    };
                    at += 2 + used;
                    let Some(path) = local(target) else { continue };
                    if found.iter().any(|seen| seen.path == path) {
                        continue;
                    }
                    let mut alt: String = alt
                        .chars()
                        .filter(|&c| !matches!(c, '`' | '*' | '\\') && !c.is_control())
                        .take(80)
                        .collect();
                    if alt.trim().is_empty() {
                        alt = path.rsplit('/').next().unwrap_or(&path).to_owned();
                    }
                    if hide_emails {
                        private::hide(&mut alt, &Default::default(), &mut Vec::new());
                    }
                    found.push(Reference { path, alt });
                }
                _ => at += 1,
            }
        }
        true
    });
    found
}

/// Reads and decodes `path`, which must be inside the project at `root`.
/// Blocks, so only worker threads call it.
fn read(root: &Path, path: &str) -> Result<Picture, String> {
    let workspace = Workspace::open(root).map_err(|error| error.to_string())?;
    let relative = if path.starts_with('/') {
        let absolute = Path::new(path);
        absolute
            .strip_prefix(workspace.root_path())
            .or_else(|_| absolute.strip_prefix(root))
            .ok()
            .and_then(Path::to_str)
            .ok_or("the picture is outside the project")?
    } else {
        path
    };
    if !picture::is_picture(relative) {
        return Err("only PNG pictures can be shown".into());
    }
    picture::load(&workspace, relative)
}

/// Box-filters `full` down to the size it is drawn at, weighting color by
/// alpha. Smaller pictures keep their own size.
fn thumbnail(full: Picture) -> Picture {
    let scale = (f64::from(THUMB_WIDTH) / f64::from(full.width))
        .min(f64::from(THUMB_HEIGHT) / f64::from(full.height));
    if scale >= 1.0 {
        return full;
    }
    let fit = |side: u32| ((f64::from(side) * scale).round() as u32).max(1);
    let (width, height) = (fit(full.width), fit(full.height));
    let span = |at: u32, from: u32, to: u32| {
        let edge = |at: u32| (u64::from(at) * u64::from(from) / u64::from(to)) as usize;
        edge(at)..edge(at + 1).max(edge(at) + 1)
    };
    let mut rgba = Vec::with_capacity(width as usize * height as usize * 4);
    for y in 0..height {
        for x in 0..width {
            let mut sum = [0_u64; 4];
            let mut count = 0;
            for row in span(y, full.height, height) {
                let columns = span(x, full.width, width);
                let start = row * full.width as usize;
                let pixels = &full.rgba[(start + columns.start) * 4..(start + columns.end) * 4];
                for pixel in pixels.as_chunks::<4>().0 {
                    let alpha = u64::from(pixel[3]);
                    for channel in 0..3 {
                        sum[channel] += u64::from(pixel[channel]) * alpha;
                    }
                    sum[3] += alpha;
                    count += 1;
                }
            }
            for channel in &sum[..3] {
                rgba.push(channel.checked_div(sum[3]).unwrap_or(0) as u8);
            }
            rgba.push((sum[3] / count) as u8);
        }
    }
    Picture {
        width,
        height,
        rgba,
    }
}

type Loaded = Result<Arc<Picture>, String>;

#[derive(Clone, PartialEq, Eq)]
struct CacheKey {
    entry: EntryKey,
    root: PathBuf,
    path: String,
}

/// Recently read thumbnails and failures, bounded in number and size.
#[derive(Default)]
struct Cache {
    /// Least recently used first.
    held: VecDeque<(CacheKey, Loaded)>,
    bytes: usize,
}

fn weight(loaded: &Loaded) -> usize {
    loaded.as_ref().map_or(0, |picture| picture.rgba.len())
}

impl Cache {
    fn get(&mut self, key: &CacheKey) -> Option<Loaded> {
        let at = self.held.iter().position(|(held, _)| held == key)?;
        let entry = self.held.remove(at)?;
        let loaded = entry.1.clone();
        self.held.push_back(entry);
        Some(loaded)
    }

    fn put(&mut self, key: CacheKey, loaded: Loaded) {
        if self.get(&key).is_some() {
            return;
        }
        self.bytes += weight(&loaded);
        self.held.push_back((key, loaded));
        while self.held.len() > CACHED_ENTRIES || self.bytes > CACHED_BYTES {
            let Some((_, dropped)) = self.held.pop_front() else {
                break;
            };
            self.bytes -= weight(&dropped);
        }
    }
}

/// Runs `work` on a worker thread and hands `done` its result, unless the
/// calling scope is disposed first. Waits while every worker is busy.
fn background<T: Send + 'static>(
    cx: &mut Cx,
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
    done: impl FnOnce(&mut Cx, Result<T, String>) + 'static,
) {
    static ACTIVE: AtomicUsize = AtomicUsize::new(0);
    struct Permit;
    impl Drop for Permit {
        fn drop(&mut self) {
            ACTIVE.fetch_sub(1, Ordering::Relaxed);
        }
    }
    let free = ACTIVE
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
            (n < WORKERS).then_some(n + 1)
        })
        .is_ok();
    if !free {
        cx.spawn(async { tokio::time::sleep(POLL).await }, move |cx, ()| {
            background(cx, work, done);
        });
        return;
    }
    let permit = Permit;
    let (sender, receiver) = mpsc::channel();
    // If the thread cannot start, the dropped sender reports it.
    let _ = thread::Builder::new()
        .name("reply-pictures".into())
        .spawn(move || {
            let value = work();
            drop(permit);
            let _ = sender.send(value);
        });
    poll(cx, receiver, done);
}

fn poll<T: 'static>(
    cx: &mut Cx,
    receiver: Receiver<Result<T, String>>,
    done: impl FnOnce(&mut Cx, Result<T, String>) + 'static,
) {
    cx.spawn(
        async { tokio::time::sleep(POLL).await },
        move |cx, ()| match receiver.try_recv() {
            Ok(value) => done(cx, value),
            Err(TryRecvError::Empty) => poll(cx, receiver, done),
            Err(TryRecvError::Disconnected) => {
                done(cx, Err("the picture could not be read".into()));
            }
        },
    );
}

/// The pictures of one reply that are open in the lightbox.
#[derive(Clone, PartialEq, Eq)]
struct Gallery {
    root: PathBuf,
    items: Rc<[Reference]>,
    at: usize,
}

type Root = Rc<dyn Fn() -> Option<PathBuf>>;

/// The pictures of one shown transcript.
#[derive(Clone)]
pub(super) struct Pictures {
    scheme: Signal<Look>,
    /// The project directory. It must not touch the file system.
    root: Root,
    cache: Rc<RefCell<Cache>>,
    open: Signal<Option<Gallery>>,
}

impl Pictures {
    pub(super) fn new(
        cx: &mut Cx,
        scheme: Signal<Look>,
        root: impl Fn() -> Option<PathBuf> + 'static,
    ) -> Self {
        Self {
            scheme,
            root: Rc::new(root),
            cache: Rc::default(),
            open: cx.signal(None),
        }
    }

    /// The pictures of the reply `key`, or nothing if it shows none.
    pub(super) fn reply(
        &self,
        cx: &mut Cx,
        key: EntryKey,
        item: Signal<Entry>,
    ) -> impl View + use<> {
        let scheme = self.scheme;
        let shown = cx.signal(Vec::new());
        cx.effect(move |rt| {
            let hide = scheme.with(rt, |look| look.hide_emails);
            let found = item.with(rt, |entry| references(&entry.text, hide));
            set(rt, shown, found);
        });
        let room = cx.signal(Size::ZERO);
        let pictures = self.clone();
        let tray = for_each(
            shown,
            |reference: &Reference| reference.path.clone(),
            move |cx, reference| {
                let reference = reference.with_untracked(cx, Reference::clone);
                pictures.one(cx, key, reference, shown, room)
            },
        )
        .flex_row()
        .flex_wrap()
        .items_start()
        .gap(4.0)
        .min_w(0.0);
        Observed {
            view: tray,
            size: room,
        }
    }

    /// Opens `path` among the pictures of its reply that have not failed.
    fn show(&self, cx: &mut Cx, key: EntryKey, references: &[Reference], path: &str) {
        let Some(root) = (self.root)() else { return };
        let items: Rc<[Reference]> = {
            let mut cache = self.cache.borrow_mut();
            references
                .iter()
                .filter(|reference| {
                    let key = CacheKey {
                        entry: key,
                        root: root.clone(),
                        path: reference.path.clone(),
                    };
                    !matches!(cache.get(&key), Some(Err(_)))
                })
                .cloned()
                .collect()
        };
        if let Some(at) = items.iter().position(|reference| reference.path == path) {
            self.open.set(cx, Some(Gallery { root, items, at }));
        }
    }

    fn one(
        &self,
        cx: &mut Cx,
        entry: EntryKey,
        reference: Reference,
        shown: Signal<Vec<Reference>>,
        room: Signal<Size>,
    ) -> impl View + use<> {
        let state: Signal<Option<Loaded>> = cx.signal(None);
        if let Some(root) = (self.root)() {
            let key = CacheKey {
                entry,
                root: root.clone(),
                path: reference.path.clone(),
            };
            let cached = self.cache.borrow_mut().get(&key);
            if let Some(loaded) = cached {
                state.set(cx, Some(loaded));
            } else {
                let cache = Rc::clone(&self.cache);
                let path = reference.path.clone();
                background(
                    cx,
                    move || read(&root, &path).map(|full| Arc::new(thumbnail(full))),
                    move |cx, loaded| {
                        cache.borrow_mut().put(key, loaded.clone());
                        state.set(cx, Some(loaded));
                    },
                );
            }
        }
        let pictures = self.clone();
        let scheme = self.scheme;
        keyed(
            move |rt| state.get(rt),
            move |_, loaded| {
                let alt = reference.alt.clone();
                let quiet = |line: String| {
                    text(line)
                        .text_size(sized(12.0))
                        .text_color(tone(scheme, |p| p.muted))
                        .boxed()
                };
                let drawn = match loaded {
                    None => return quiet(format!("Loading {alt}…")),
                    Some(Err(_)) => return quiet(format!("{alt} couldn't be shown")),
                    Some(Ok(picture)) => picture,
                };
                let (width, height) = (drawn.width as f32, drawn.height as f32);
                let scale = move |rt: &mut Runtime| {
                    let room = room.get(rt).width;
                    if room > 0.0 {
                        (room / width).min(1.0)
                    } else {
                        1.0
                    }
                };
                let content = image(drawn.width, drawn.height, drawn.rgba.clone())
                    .w(bind(move |rt| width * scale(rt)))
                    .h(bind(move |rt| height * scale(rt)))
                    .shrink(0.0);
                let pictures = pictures.clone();
                let path = reference.path.clone();
                Element::new(Thumbnail { content })
                    .label(format!("Open {alt}"))
                    .on_click(move |cx, _| {
                        let all = shown.with_untracked(cx, Clone::clone);
                        pictures.show(cx, entry, &all, &path);
                    })
                    .shrink(0.0)
                    .boxed()
            },
        )
    }

    /// Covers its parent while a picture is open.
    pub(super) fn lightbox(&self) -> impl View + use<> {
        let open = self.open;
        let scheme = self.scheme;
        show(
            bind(move |rt| open.with(rt, Option::is_some)),
            move || lightbox(scheme, open),
            || vstack(()).display_none(),
        )
        .absolute()
        .inset(0.0)
        .flex_col()
        .items_stretch()
        .hidden(bind(move |rt| open.with(rt, Option::is_none)))
    }
}

/// A button showing a picture.
struct Thumbnail<C> {
    content: C,
}

impl<C: ViewSeq> Kind for Thumbnail<C> {
    const NAME: &'static str = "reply_picture";

    fn mount(self, cx: &mut Cx, node: NodeId) {
        cx.set_role(node, Role::Button);
        cx.set_children(node, self.content);
    }
}

/// Copies the laid out size of `view` into `size`.
struct Observed<V> {
    view: V,
    size: Signal<Size>,
}

impl<V: View> View for Observed<V> {
    fn build(self, cx: &mut Cx) -> NodeId {
        let node = self.view.build(cx);
        let observed = cx.observe_size(node);
        let size = self.size;
        cx.effect(move |rt| {
            let now = observed.get(rt);
            set(rt, size, now);
        });
        node
    }
}

/// Moves `step` pictures along, stopping at either end.
fn go(cx: &mut Cx, open: Signal<Option<Gallery>>, step: isize) {
    let Some(mut gallery) = open.with_untracked(cx, Clone::clone) else {
        return;
    };
    let at = gallery.at.saturating_add_signed(step);
    if at < gallery.items.len() && at != gallery.at {
        gallery.at = at;
        open.set(cx, Some(gallery));
    }
}

/// The modal layer. It outlives moving through the gallery, so that focus
/// returns to the picture that opened it.
struct Overlay<C> {
    content: C,
    open: Signal<Option<Gallery>>,
}

impl<C: ViewSeq> Kind for Overlay<C> {
    const NAME: &'static str = "reply_picture_lightbox";

    fn mount(self, cx: &mut Cx, node: NodeId) {
        let Self { content, open } = self;
        cx.set_role(node, Role::Dialog);
        cx.set_modal(node);
        cx.add_listener(
            node,
            Listener::KeyDown(Box::new(move |cx, event| {
                match event.key {
                    Key::Named(NamedKey::Escape) => open.set(cx, None),
                    Key::Named(NamedKey::ArrowLeft) => go(cx, open, -1),
                    Key::Named(NamedKey::ArrowRight) => go(cx, open, 1),
                    _ => return,
                }
                event.prevent_default();
            })),
        );
        cx.set_children(node, content);
        cx.request_focus(node);
    }
}

fn lightbox(scheme: Signal<Look>, open: Signal<Option<Gallery>>) -> impl View {
    component(move |cx| {
        let copied = cx.signal(false);
        let current = move |rt: &mut Runtime| {
            open.with(rt, |gallery| {
                let gallery = gallery.as_ref()?;
                let item = gallery.items.get(gallery.at)?;
                Some((gallery.root.clone(), item.clone()))
            })
        };
        let place = move |rt: &mut Runtime| {
            open.with(rt, |g| g.as_ref().map_or((0, 0), |g| (g.at, g.items.len())))
        };
        let tool = move |label: &'static str| button(label).bg(tone(scheme, |p| p.raised));
        let bar = hstack((
            text(bind(move |rt| {
                current(rt).map_or_else(String::new, |(_, item)| item.alt)
            }))
            .font_semibold()
            .truncate()
            .flex_1()
            .min_w(0.0),
            text(bind(move |rt| {
                let (at, count) = place(rt);
                format!("{} of {count}", at + 1)
            })),
            tool("Previous")
                .disabled(bind(move |rt| place(rt).0 == 0))
                .on_click(move |cx, _| go(cx, open, -1)),
            tool("Next")
                .disabled(bind(move |rt| {
                    let (at, count) = place(rt);
                    at + 1 >= count
                }))
                .on_click(move |cx, _| go(cx, open, 1)),
            button(bind(move |rt| {
                if copied.get(rt) {
                    "Copied".to_owned()
                } else {
                    "Copy path".to_owned()
                }
            }))
            .bg(tone(scheme, |p| p.raised))
            .on_click(move |cx, _| {
                let Some(gallery) = open.with_untracked(cx, Clone::clone) else {
                    return;
                };
                if let Some(item) = gallery.items.get(gallery.at) {
                    // An absolute path replaces the root.
                    let path = gallery.root.join(&item.path);
                    cx.copy_to_clipboard(path.to_string_lossy().into_owned());
                    copied.set(cx, true);
                }
            }),
            tool("Close").on_click(move |cx, _| open.set(cx, None)),
        ))
        .items_center()
        .gap(8.0);
        let body = keyed(current, move |cx, current| {
            copied.set(cx, false);
            match current {
                Some((root, item)) => full(cx, scheme, root, item).boxed(),
                None => vstack(()).boxed(),
            }
        })
        .flex_col()
        .items_stretch()
        .flex_1()
        .min_h(0.0);
        Element::new(Overlay {
            content: (bar, body),
            open,
        })
        .label("Image viewer")
        .focusable(true)
        .flex_col()
        .items_stretch()
        .flex_1()
        .gap(8.0)
        .p(16.0)
        .bg(tone(scheme, |p| p.window))
    })
}

/// The whole picture, shrunk to fit. It is read afresh and dropped on leaving.
fn full(cx: &mut Cx, scheme: Signal<Look>, root: PathBuf, item: Reference) -> impl View + use<> {
    let state: Signal<Option<Loaded>> = cx.signal(None);
    let path = item.path;
    background(
        cx,
        move || read(&root, &path).map(Arc::new),
        move |cx, loaded| state.set(cx, Some(loaded)),
    );
    let room = cx.signal(Size::ZERO);
    let alt = item.alt;
    let view = keyed(
        move |rt| state.get(rt),
        move |_, loaded| {
            let drawn = match loaded {
                None => return text(format!("Loading {alt}…")).boxed(),
                Some(Err(error)) => {
                    return text(format!("{alt} couldn't be shown: {error}"))
                        .text_color(tone(scheme, |p| p.muted))
                        .boxed();
                }
                Some(Ok(picture)) => picture,
            };
            let (width, height) = (drawn.width as f32, drawn.height as f32);
            let scale = move |rt: &mut Runtime| {
                let room = room.get(rt);
                if room.width > 0.0 && room.height > 0.0 {
                    (room.width / width).min(room.height / height).min(1.0)
                } else {
                    1.0
                }
            };
            image(drawn.width, drawn.height, drawn.rgba.clone())
                .role(Role::Image)
                .label(alt.clone())
                .w(bind(move |rt| width * scale(rt)))
                .h(bind(move |rt| height * scale(rt)))
                .shrink(0.0)
                .boxed()
        },
    )
    .flex_col()
    .items_center()
    .justify_center()
    .flex_1()
    .min_w(0.0)
    .min_h(0.0)
    .overflow_hidden();
    Observed { view, size: room }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::time::Instant;

    use ::view::{ClipboardRequest, TaskExecutor, TaskFuture, TaskId};
    use anyhow::{Context, ensure};
    use crownui::ext::{Keybind, Ui};
    use semantics::{SemanticId, UiAction};

    use super::*;
    use crate::present::Speaker;

    fn message() -> EntryKey {
        EntryKey::Message(rexcode_protocol::MessageId::new(std::num::NonZeroU128::MIN))
    }

    fn paths(source: &str) -> Vec<String> {
        references(source, false)
            .into_iter()
            .map(|reference| reference.path)
            .collect()
    }

    #[test]
    fn finds_local_images_outside_code() {
        let source = "a ![A](a.png) ![B](<b c.png> \"t\") ![](d%20e.png) ![again](a.png)\n\
                      [link](l.png) `![code](c.png)` \\![no](n.png)\n\
                      ```\n![fenced](f.png)\n```\n\
                      ![url](https://x.dev/a.png) ![home](~/a.png) ![up](../a.png) \
                      ![enc](%2E%2E/a.png) ![net](//host/a.png) ![abs](/work/a.png)";
        assert_eq!(
            paths(source),
            ["a.png", "b c.png", "d e.png", "/work/a.png"]
        );
        assert!(paths("![](%7E/name.png) ![](https%3A//host/file.png)").is_empty());
        assert_eq!(references("![](x/y.png)", false)[0].alt, "y.png");
        let many: String = (0..30).map(|n| format!("![p]({n}.png) ")).collect();
        assert_eq!(paths(&many).len(), MAX_PICTURES);
        assert!(paths(&"![x](".repeat(20_000)).is_empty());
    }

    fn png(width: u32, height: u32) -> anyhow::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        let mut encoder = png::Encoder::new(&mut bytes, width, height);
        encoder.set_color(png::ColorType::Grayscale);
        let data = vec![7; (width * height) as usize];
        encoder.write_header()?.write_image_data(&data)?;
        Ok(bytes)
    }

    #[test]
    fn reads_stay_inside_the_project() -> anyhow::Result<()> {
        let outside = tempfile::tempdir()?;
        let project = tempfile::tempdir()?;
        fs::write(outside.path().join("o.png"), png(1, 1)?)?;
        fs::write(project.path().join("i.png"), png(1, 1)?)?;
        std::os::unix::fs::symlink(outside.path(), project.path().join("linked"))?;
        let absolute = project.path().canonicalize()?.join("i.png");
        let inside = absolute.to_str().context("path")?;
        assert!(read(project.path(), "i.png").is_ok());
        assert!(read(project.path(), inside).is_ok());
        let secret = outside.path().join("o.png");
        for path in [secret.to_str().context("path")?, "linked/o.png", "x.gif"] {
            assert!(read(project.path(), path).is_err(), "read {path}");
        }
        Ok(())
    }

    #[test]
    fn thumbnails_fit_and_the_cache_is_bounded() {
        let picture = |width: u32, height: u32| Picture {
            width,
            height,
            rgba: [10, 20, 30, 255].repeat((width * height) as usize),
        };
        let small = thumbnail(picture(1320, 420));
        assert_eq!((small.width, small.height), (660, 210));
        assert_eq!(small.rgba[..4], [10, 20, 30, 255]);
        assert_eq!(thumbnail(picture(64, 64)).width, 64);

        let mut cache = Cache::default();
        let key = |n: usize| CacheKey {
            entry: message(),
            root: PathBuf::new(),
            path: n.to_string(),
        };
        for n in 0..CACHED_ENTRIES + 3 {
            cache.put(key(n), Err("no".into()));
        }
        assert_eq!(cache.held.len(), CACHED_ENTRIES);
        assert!(cache.get(&key(0)).is_none());
        for n in 100..140 {
            cache.put(key(n), Ok(Arc::new(picture(660, 420))));
        }
        assert!(cache.bytes <= CACHED_BYTES);
    }

    struct Tasks(mpsc::Sender<TaskId>);

    impl TaskExecutor for Tasks {
        fn spawn(&mut self, id: TaskId, _future: TaskFuture) {
            let _ = self.0.send(id);
        }

        fn cancel(&mut self, _id: TaskId) {}
    }

    fn find(ui: &mut Ui, role: Role, name: &str) -> Option<SemanticId> {
        for size in [900.0, 901.0] {
            ui.set_viewport(Size::new(size, size));
        }
        let tree = ui.semantic_tree();
        let mut stack: Vec<_> = tree.root().into_iter().collect();
        while let Some(id) = stack.pop() {
            let node = tree.get(id)?;
            if node.role == role && node.name.as_deref() == Some(name) {
                return Some(id);
            }
            stack.extend(node.children.iter().copied());
        }
        None
    }

    fn wait(
        ui: &mut Ui,
        tasks: &Receiver<TaskId>,
        role: Role,
        name: &str,
    ) -> anyhow::Result<SemanticId> {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(id) = find(ui, role, name) {
                return Ok(id);
            }
            ensure!(
                Instant::now() < deadline,
                "no {name}: {}",
                ui.semantic_tree()
            );
            thread::sleep(Duration::from_millis(2));
            for id in tasks.try_iter().collect::<Vec<_>>() {
                ui.complete_task(id, Box::new(()));
            }
        }
    }

    #[test]
    fn opens_moves_copies_and_closes_the_gallery() -> anyhow::Result<()> {
        let project = tempfile::tempdir()?;
        fs::write(project.path().join("a.png"), png(4, 4)?)?;
        fs::write(project.path().join("b.png"), png(8, 4)?)?;
        let root = project.path().to_owned();
        let mut ui = Ui::new(component(move |cx| {
            let scheme = cx.signal(Look {
                hide_emails: false,
                scheme: ColorScheme::Light,
                accent: None,
                weight: Default::default(),
            });
            let key = message();
            let item = cx.signal(Entry {
                key,
                speaker: Speaker::Assistant,
                text: "![One](a.png) ![Two](b.png) ![Gone](gone.png)".into(),
                unsent: None,
            });
            let pictures = Pictures::new(cx, scheme, move || Some(root.clone()));
            vstack((pictures.reply(cx, key, item), pictures.lightbox())).items_stretch()
        }));
        let (sender, tasks) = mpsc::channel();
        ui.set_task_executor(Box::new(Tasks(sender)));

        wait(&mut ui, &tasks, Role::Text, "Gone couldn't be shown")?;
        wait(&mut ui, &tasks, Role::Button, "Open Two")?;
        let one = wait(&mut ui, &tasks, Role::Button, "Open One")?;
        ui.perform(one, &UiAction::Click)?;
        wait(&mut ui, &tasks, Role::Text, "1 of 2")?;
        wait(&mut ui, &tasks, Role::Image, "One")?;
        let next = wait(&mut ui, &tasks, Role::Button, "Next")?;
        ui.perform(next, &UiAction::Click)?;
        wait(&mut ui, &tasks, Role::Image, "Two")?;

        ui.take_clipboard_requests();
        let copy = wait(&mut ui, &tasks, Role::Button, "Copy path")?;
        ui.perform(copy, &UiAction::Click)?;
        let expected = project.path().join("b.png");
        let requests = ui.take_clipboard_requests();
        assert!(
            matches!(requests.as_slice(), [ClipboardRequest::Copy(text)] if Path::new(text) == expected),
            "{requests:?}"
        );
        wait(&mut ui, &tasks, Role::Button, "Copied")?;
        let previous = wait(&mut ui, &tasks, Role::Button, "Previous")?;
        ui.perform(previous, &UiAction::Click)?;
        wait(&mut ui, &tasks, Role::Button, "Copy path")?;

        let dialog = wait(&mut ui, &tasks, Role::Dialog, "Image viewer")?;
        let keybind = Keybind {
            key: Key::Named(NamedKey::Escape),
            modifiers: crownui::ext::Modifiers::NONE,
        };
        ui.perform(dialog, &UiAction::PressKey { keybind })?;
        assert!(find(&mut ui, Role::Dialog, "Image viewer").is_none());
        Ok(())
    }
}
