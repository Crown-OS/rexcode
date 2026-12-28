//! The image viewer and lightbox of the Files view, and the bounded, local-only
//! PNG loading behind them.
//!
//! [`load`] runs on the files thread. Nothing here follows links out of the
//! project or fetches anything.

use std::fmt;
use std::path::Path;
use std::sync::Arc;

use crownui::ext::{Key, Kind, Listener, NamedKey, NodeId};
use crownui::prelude::*;
use rexcode_workspace::{RelativePath, Workspace};

use super::super::App;
use super::super::theme::tone;

/// Largest width or height, a safe texture size.
const MAX_SIDE: u32 = 4096;
/// Largest area, which bounds the decoded pixels to about 36 MiB.
const MAX_PIXELS: u64 = 4096 * 2160;
/// Decoded straight-alpha RGBA8 pixels.
#[derive(PartialEq, Eq)]
pub(crate) struct Picture {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl fmt::Debug for Picture {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Picture({}×{})", self.width, self.height)
    }
}

/// Whether the Files view shows `path` as a picture instead of as text.
pub(crate) fn is_picture(path: &str) -> bool {
    Path::new(path)
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("png"))
}

/// Reads and decodes a project-relative PNG.
pub(crate) fn load(root: &Workspace, path: &str) -> Result<Picture, String> {
    decode(&read_bounded(root, path)?)
}

fn read_bounded(root: &Workspace, path: &str) -> Result<Vec<u8>, String> {
    RelativePath::parse(path)
        .and_then(|p| root.bytes(&p))
        .map_err(|e| e.to_string())
}

fn decode(bytes: &[u8]) -> Result<Picture, String> {
    use png::ColorType;
    if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Err("not a PNG".into());
    }
    let damaged = |_| "the PNG is damaged".to_owned();
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_limits(png::Limits {
        bytes: 48 * 1024 * 1024,
    });
    decoder.set_ignore_text_chunk(true);
    decoder.set_ignore_iccp_chunk(true);
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let (width, height) = decoder.read_header_info().map_err(damaged)?.size();
    let pixels = u64::from(width) * u64::from(height);
    if pixels == 0 || pixels > MAX_PIXELS || width > MAX_SIDE || height > MAX_SIDE {
        return Err("image dimensions exceed the display limit".into());
    }
    let mut reader = decoder.read_info().map_err(damaged)?;
    let mut rgba = vec![0; pixels as usize * 4];
    let frame = reader.next_frame(&mut rgba).map_err(damaged)?;
    if frame.width != width || frame.height != height || frame.bit_depth != png::BitDepth::Eight {
        return Err("unsupported image frame".into());
    }
    // Expand backwards in the output buffer without a second image allocation.
    if frame.color_type != ColorType::Rgba {
        let channels = frame.color_type.samples();
        for i in (0..pixels as usize).rev() {
            let j = i * channels;
            let first = rgba[j];
            let pixel = match frame.color_type {
                ColorType::Grayscale => [first, first, first, 255],
                ColorType::GrayscaleAlpha => [first, first, first, rgba[j + 1]],
                ColorType::Rgb => [first, rgba[j + 1], rgba[j + 2], 255],
                _ => return Err("unsupported pixel format".into()),
            };
            rgba[i * 4..i * 4 + 4].copy_from_slice(&pixel);
        }
    }
    Ok(Picture {
        width,
        height,
        rgba,
    })
}

fn fitted(width: u32, height: u32, room: Size) -> f32 {
    // Not yet laid out.
    if room.width <= 0.0 || room.height <= 0.0 {
        return 1.0;
    }
    (room.width / width as f32)
        .min(room.height / height as f32)
        .min(1.0)
}

fn shown(app: &App) -> Option<(Arc<Picture>, String)> {
    let controller = app.controller.try_borrow().ok()?;
    let files = controller.as_ref()?.files();
    Some((files.picture()?, files.path()?.to_owned()))
}

/// The picture in a viewport that fills its parent. Scrolls when larger.
fn canvas_of(picture: Arc<Picture>, name: String, actual: Signal<bool>) -> impl View {
    component(move |cx| {
        let room = cx.signal(Size::ZERO);
        let (width, height) = (picture.width, picture.height);
        let scale = move |rt: &mut Runtime| {
            if actual.get(rt) {
                1.0
            } else {
                fitted(width, height, room.get(rt))
            }
        };
        let image = image(width, height, picture.rgba.clone())
            .role(Role::Image)
            .label(name)
            .w(bind(move |rt| width as f32 * scale(rt)))
            .h(bind(move |rt| height as f32 * scale(rt)))
            .shrink(0.0);
        Observed {
            view: scroll_view(vstack(image).items_start().shrink(0.0))
                .flex_col()
                .items_start()
                .flex_1()
                .min_w(0.0)
                .min_h(0.0),
            size: room,
        }
    })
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
            super::super::set(rt, size, now);
        });
        node
    }
}

fn zoom_buttons(app: &App, actual: Signal<bool>) -> impl View + use<> {
    hstack((
        button("Fit")
            .bg(tone(app.ui.scheme, |p| p.raised))
            .disabled(bind(move |rt| !actual.get(rt)))
            .on_click(move |cx, _| actual.set(cx, false)),
        button("Actual size")
            .bg(tone(app.ui.scheme, |p| p.raised))
            .disabled(bind(move |rt| actual.get(rt)))
            .on_click(move |cx, _| actual.set(cx, true)),
    ))
    .gap(8.0)
    .shrink(0.0)
}

/// Shown where a text file would have its editor.
pub(super) fn viewer(app: App, lightbox: Signal<bool>) -> impl View {
    component(move |cx| {
        lightbox.set(cx, false);
        let actual = cx.signal(false);
        let Some((picture, name)) = shown(&app) else {
            return vstack(()).flex_1().boxed();
        };
        let size = format!("{} × {} pixels", picture.width, picture.height);
        let reload = super::tool(&app, "Reload", crate::files::Files::reload);
        vstack((
            hstack((
                zoom_buttons(&app, actual),
                button("Open lightbox")
                    .bg(tone(app.ui.scheme, |p| p.raised))
                    .on_click(move |cx, _| lightbox.set(cx, true)),
                reload,
                text(size)
                    .text_size(12.0)
                    .text_color(tone(app.ui.scheme, |p| p.muted))
                    .truncate()
                    .min_w(0.0),
            ))
            .items_center()
            .gap(8.0),
            canvas_of(picture, name, actual),
        ))
        .items_stretch()
        .gap(8.0)
        .flex_1()
        .min_h(0.0)
        .boxed()
    })
}

/// A modal layer over the Files view. CrownUI returns focus to the opener
/// when it goes.
struct Overlay<C> {
    content: C,
    open: Signal<bool>,
    actual: Signal<bool>,
}

impl<C: ViewSeq> Kind for Overlay<C> {
    const NAME: &'static str = "picture_lightbox";

    fn mount(self, cx: &mut Cx, node: NodeId) {
        let Self {
            content,
            open,
            actual,
        } = self;
        cx.set_role(node, Role::Dialog);
        cx.set_modal(node);
        cx.add_listener(
            node,
            Listener::KeyDown(Box::new(move |cx, event| {
                let control = event.modifiers.ctrl_key || event.modifiers.meta_key;
                match event.key {
                    Key::Named(NamedKey::Escape) => open.set(cx, false),
                    Key::Character('0') if control => actual.set(cx, false),
                    Key::Character('1') if control => actual.set(cx, true),
                    _ => return,
                }
                event.prevent_default();
            })),
        );
        cx.set_children(node, content);
        // So that its keys work at once.
        cx.request_focus(node);
    }
}

/// Covers the Files view while `open`.
pub(super) fn lightbox(app: App, open: Signal<bool>) -> impl View {
    show(
        open,
        move || {
            let app = app.clone();
            component(move |cx| {
                let actual = cx.signal(false);
                let Some((picture, name)) = shown(&app) else {
                    return vstack(()).boxed();
                };
                let close = button("Close")
                    .bg(tone(app.ui.scheme, |p| p.raised))
                    .on_click(move |cx, _| open.set(cx, false));
                let bar = hstack((
                    text(name.clone())
                        .font_semibold()
                        .truncate()
                        .flex_1()
                        .min_w(0.0),
                    zoom_buttons(&app, actual),
                    close,
                ))
                .items_center()
                .gap(8.0);
                Element::new(Overlay {
                    content: (bar, canvas_of(picture, name, actual)),
                    open,
                    actual,
                })
                .label("Image viewer")
                .focusable(true)
                .flex_col()
                .items_stretch()
                .gap(8.0)
                .p(16.0)
                .absolute()
                .inset(0.0)
                .bg(tone(app.ui.scheme, |p| p.window))
                .boxed()
            })
        },
        || vstack(()).display_none(),
    )
    .absolute()
    .inset(0.0)
    .flex_col()
    .items_stretch()
    .hidden(bind(move |rt| !open.get(rt)))
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::time::{Duration, Instant};

    use anyhow::{Context, ensure};

    use super::*;
    use crate::files::Files;

    use rexcode_workspace::MAX_FILE_BYTES;
    fn gray() -> anyhow::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        let mut encoder = png::Encoder::new(&mut bytes, 2, 1);
        encoder.set_color(png::ColorType::Grayscale);
        encoder.write_header()?.write_image_data(&[9, 18])?;
        Ok(bytes)
    }

    #[test]
    fn expands_grayscale_and_rejects_truncation() -> anyhow::Result<()> {
        let bytes = gray()?;
        assert_eq!(
            decode(&bytes).map_err(anyhow::Error::msg)?.rgba,
            [9, 9, 9, 255, 18, 18, 18, 255]
        );
        assert!(decode(&bytes[..32]).is_err());
        Ok(())
    }

    #[test]
    fn reads_only_bounded_regular_files_in_the_project() -> anyhow::Result<()> {
        let outside = tempfile::tempdir()?;
        let project = tempfile::tempdir()?;
        fs::write(outside.path().join("secret.png"), "secret")?;
        fs::write(project.path().join("ok.png"), "ok")?;
        fs::write(project.path().join("big.png"), vec![0; MAX_FILE_BYTES + 1])?;
        fs::create_dir(project.path().join("dir.png"))?;
        symlink(
            outside.path().join("secret.png"),
            project.path().join("a.png"),
        )?;
        symlink(outside.path(), project.path().join("linked"))?;

        let workspace = Workspace::open(project.path())?;
        let read = |path: &str| read_bounded(&workspace, path);
        assert_eq!(read("ok.png").map_err(anyhow::Error::msg)?, b"ok");
        for path in [
            "a.png",
            "linked/secret.png",
            "../secret.png",
            "/etc/hostname",
            ".git/x.png",
            "big.png",
            "dir.png",
            "missing.png",
        ] {
            assert!(read(path).is_err(), "read {path}");
        }
        Ok(())
    }

    #[test]
    fn fitting_shrinks_but_never_enlarges() {
        assert_eq!(fitted(200, 100, Size::new(100.0, 100.0)), 0.5);
        assert_eq!(fitted(100, 400, Size::new(100.0, 100.0)), 0.25);
        assert_eq!(fitted(10, 10, Size::new(100.0, 100.0)), 1.0);
        assert_eq!(fitted(10, 10, Size::ZERO), 1.0);
    }

    fn wait(files: &mut Files) -> anyhow::Result<()> {
        let deadline = Instant::now() + Duration::from_secs(5);
        while files.loading() {
            ensure!(Instant::now() < deadline, "{files:?}");
            std::thread::sleep(Duration::from_millis(2));
            files.tick();
        }
        Ok(())
    }

    #[test]
    fn opens_pictures_in_place_of_text_without_losing_edits() -> anyhow::Result<()> {
        let project = tempfile::tempdir()?;
        fs::write(project.path().join("a.txt"), "one")?;
        fs::write(project.path().join("b.PNG"), gray()?)?;
        fs::write(project.path().join("bad.png"), "not one")?;
        let mut files = Files::new(project.path());
        files.start();
        files.select("a.txt");
        wait(&mut files)?;
        files.edit("two".into());

        files.select("b.PNG");
        assert_eq!(files.confirm(), Some("b.PNG"));
        files.discard();
        wait(&mut files)?;
        assert_eq!(files.path(), Some("b.PNG"));
        assert_eq!(files.text(), "");
        let first = files.picture_id().context("no picture")?;
        files.reload();
        wait(&mut files)?;
        assert_ne!(files.picture_id(), Some(first));

        files.select("bad.png");
        wait(&mut files)?;
        assert_eq!(files.path(), Some("b.PNG"), "the last one stays");
        assert!(files.message().contains("not a PNG"), "{}", files.message());

        files.select("a.txt");
        wait(&mut files)?;
        assert!(files.picture().is_none());
        assert_eq!(files.text(), "one");
        Ok(())
    }
}
