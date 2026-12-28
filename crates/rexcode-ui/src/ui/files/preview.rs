//! A rendered view of an open Markdown file, toggled in place with its editor.
//!
//! The preview only reads the editor's text, through the reply viewer. The
//! editor mounts at first edit and stays mounted, so its source, unsaved edits and caret
//! are left exactly as they were.

use std::num::NonZeroU128;
use std::path::Path;
use std::rc::Rc;

use crownui::prelude::*;
use rexcode_protocol::MessageId;

use super::super::theme::{Look, tone};
use super::super::{markdown, set};
use crate::present::{Entry, EntryKey, Speaker};

fn is_markdown(path: &str) -> bool {
    Path::new(path)
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("md"))
}

/// `editor`, which edits `source`, the text of the file at `path`. A Markdown
/// file opens rendered, with a button to switch to the editor and back.
pub(super) fn view(
    cx: &mut Cx,
    scheme: Signal<Look>,
    source: Signal<String>,
    path: &str,
    editor: impl View + 'static,
) -> AnyView {
    if !is_markdown(path) {
        return editor.boxed();
    }
    let editing = cx.signal(false);
    let initialized = cx.signal(false);
    let mut editor = Some(editor);
    vstack((
        button(bind(move |rt| {
            if editing.get(rt) {
                "Preview Markdown".to_owned()
            } else {
                "Edit Markdown".to_owned()
            }
        }))
        .self_start()
        .bg(tone(scheme, |p| p.raised))
        .on_click(move |cx, _| {
            set(cx, initialized, true);
            editing.update(cx, |on| *on = !*on);
        }),
        show(
            initialized,
            move || vstack(editor.take()).items_stretch().flex_1(),
            || vstack(()).display_none(),
        )
        .items_stretch()
        .basis(0.0)
        .grow(bind(move |rt| if editing.get(rt) { 1.0 } else { 0.0 }))
        .min_h(0.0)
        .hidden(bind(move |rt| !editing.get(rt))),
        // Built only while shown, so that typing never parses the file.
        keyed(
            move |rt| editing.get(rt),
            move |_, editing| {
                if editing {
                    vstack(()).display_none().boxed()
                } else {
                    rendered(scheme, source).boxed()
                }
            },
        )
        .flex_1()
        .min_h(0.0),
    ))
    .items_stretch()
    .gap(8.0)
    .flex_1()
    .min_h(0.0)
    .boxed()
}

/// Files with more lines or bytes than these mount only the blocks in view.
/// The line limit keeps a shorter file within the reply viewer's block limit.
const LONG_LINES: usize = 200;
const LONG_BYTES: usize = 16 * 1024;

fn is_long(text: &str) -> bool {
    text.len() > LONG_BYTES || text.lines().nth(LONG_LINES).is_some()
}

/// The file as it is shown in a reply, following later changes to `source`.
fn rendered(scheme: Signal<Look>, source: Signal<String>) -> impl View + use<> {
    let content = keyed(
        move |rt| source.with(rt, |text| is_long(text)),
        move |cx, long| {
            if long {
                markdown::file(cx, source, scheme).boxed()
            } else {
                short(cx, scheme, source).boxed()
            }
        },
    )
    .items_stretch()
    .flex_1()
    .min_h(0.0);
    vstack(content)
        .items_stretch()
        .flex_1()
        .min_h(0.0)
        .bg(tone(scheme, |p| p.surface))
        .border(1.0)
        .border_color(tone(scheme, |p| p.border))
}

/// A short file, with all of its blocks mounted.
fn short(cx: &mut Cx, scheme: Signal<Look>, source: Signal<String>) -> impl View + use<> {
    // The reply viewer takes a transcript entry. Only its text is shown.
    let entry = |text| Entry {
        key: EntryKey::Message(MessageId::new(NonZeroU128::MIN)),
        speaker: Speaker::Assistant,
        text,
        unsent: None,
    };
    let item = cx.signal(entry(String::new()));
    cx.effect(move |rt| {
        let text = source.with(rt, Clone::clone);
        set(rt, item, entry(text));
    });
    let empty = text("Empty file")
        .text_color(tone(scheme, |p| p.muted))
        .hidden(bind(move |rt| !source.with(rt, String::is_empty)));
    let content = vstack((
        empty,
        markdown::reply(cx, item, scheme, Rc::new(|_, _, _| {})),
    ))
    .items_stretch()
    .shrink(0.0)
    .p(10.0);
    vstack(scroll_view(content).flex_1().min_h(0.0))
        .items_stretch()
        .flex_1()
        .min_h(0.0)
}

#[cfg(test)]
mod tests {
    use ::semantics::{Role, SemanticId, UiAction};
    use crownui::ext::Ui;

    use super::*;

    /// The names of everything on screen, and the node with `role` and `name`.
    fn read(ui: &mut Ui, role: Role, name: &str) -> (String, Option<SemanticId>) {
        // Without frames, a resize is what marks the semantic tree stale.
        for size in [800.0, 801.0] {
            ui.set_viewport(Size::new(size, size));
        }
        let tree = ui.semantic_tree();
        let mut found = None;
        let mut stack: Vec<SemanticId> = tree.root().into_iter().collect();
        while let Some(id) = stack.pop() {
            if let Some(node) = tree.get(id) {
                if node.role == role && node.name.as_deref() == Some(name) {
                    found = Some(id);
                }
                stack.extend(node.children.iter().copied());
            }
        }
        (tree.to_string(), found)
    }

    fn mount(path: &'static str, initial: &'static str) -> Ui {
        Ui::new(component(move |cx| {
            let scheme = cx.signal(Look {
                hide_emails: false,
                scheme: ColorScheme::Light,
                accent: None,
                weight: Default::default(),
            });
            let source = cx.signal(initial.to_owned());
            let editor = text_area(source, "Empty file").label("File contents");
            view(cx, scheme, source, path, editor)
        }))
    }

    fn click(ui: &mut Ui, name: &str) -> anyhow::Result<()> {
        let (tree, button) = read(ui, Role::Button, name);
        let button = button.ok_or_else(|| anyhow::anyhow!("no {name}: {tree}"))?;
        ui.perform(button, &UiAction::Click)?;
        Ok(())
    }

    #[test]
    fn only_md_files_are_markdown() {
        for path in ["README.md", "docs/a.b.MD"] {
            assert!(is_markdown(path), "{path}");
        }
        for path in ["notes.txt", "md", ".md", "a.md/b", "a.mdx"] {
            assert!(!is_markdown(path), "{path}");
        }
    }

    #[test]
    fn toggles_in_place_and_previews_unsaved_edits() -> anyhow::Result<()> {
        // Typed text goes in at the caret, so this one starts empty.
        let mut ui = mount("a.md", "");
        let (tree, editor) = read(&mut ui, Role::TextField, "File contents");
        assert!(editor.is_none(), "{tree}");

        click(&mut ui, "Edit Markdown")?;
        let (tree, editor) = read(&mut ui, Role::TextField, "File contents");
        let editor = editor.ok_or_else(|| anyhow::anyhow!("no editor: {tree}"))?;
        ui.perform(
            editor,
            &UiAction::TypeText {
                text: "# After".into(),
            },
        )?;

        click(&mut ui, "Preview Markdown")?;
        let (tree, _) = read(&mut ui, Role::TextField, "File contents");
        assert!(
            tree.contains("After") && !tree.contains("# After"),
            "{tree}"
        );

        // The source is still there as typed, markers included.
        click(&mut ui, "Edit Markdown")?;
        let (tree, _) = read(&mut ui, Role::TextField, "File contents");
        assert!(tree.contains("# After"), "{tree}");
        Ok(())
    }

    #[test]
    fn a_markdown_file_opens_rendered() {
        let mut ui = mount("a.md", "# Title");
        let (tree, editor) = read(&mut ui, Role::TextField, "File contents");
        assert!(editor.is_none(), "{tree}");
        assert!(
            tree.contains("Title") && !tree.contains("# Title"),
            "{tree}"
        );
    }

    #[test]
    fn long_is_more_lines_or_bytes_than_the_limits() {
        assert!(!is_long(&"a\n".repeat(LONG_LINES)));
        assert!(is_long(&"a\n".repeat(LONG_LINES + 1)));
        assert!(!is_long(&"a".repeat(LONG_BYTES)));
        assert!(is_long(&"a".repeat(LONG_BYTES + 1)));
    }

    /// Lays the window out until lists have measured the rows they mounted.
    struct Screen {
        ui: Ui,
        layout: ::view::LayoutState<taffy_layout::TaffyEngine>,
        text: ::view::TextCache<graphics::RecordingTextSystem>,
    }

    impl Screen {
        fn frames(&mut self) {
            for _ in 0..8 {
                self.ui.update(std::time::Duration::from_millis(16));
                self.ui.layout(&mut self.layout, &mut self.text);
                let _ = self.ui.take_frame();
                self.text.finish_frame();
            }
        }

        fn scroll_view(&mut self) -> Option<SemanticId> {
            let tree = self.ui.semantic_tree();
            let mut stack: Vec<SemanticId> = tree.root().into_iter().collect();
            while let Some(id) = stack.pop() {
                if let Some(node) = tree.get(id) {
                    if node.role == Role::ScrollView {
                        return Some(id);
                    }
                    stack.extend(node.children.iter().copied());
                }
            }
            None
        }
    }

    #[test]
    fn a_long_file_mounts_only_the_blocks_in_view() -> anyhow::Result<()> {
        let source: String = (0..2000).map(|n| format!("Block {n}.\n\n")).collect();
        let mut screen = Screen {
            ui: Ui::new(component(move |cx| {
                let scheme = cx.signal(Look {
                    hide_emails: false,
                    scheme: ColorScheme::Light,
                    accent: None,
                    weight: Default::default(),
                });
                let source = cx.signal(source);
                let editor = text_area(source, "Empty file").label("File contents");
                view(cx, scheme, source, "a.md", editor)
            })),
            layout: ::view::LayoutState::new(taffy_layout::TaffyEngine::new()),
            text: ::view::TextCache::new(graphics::RecordingTextSystem),
        };
        screen.ui.set_viewport(Size::new(800.0, 600.0));
        screen.frames();
        let tree = screen.ui.semantic_tree().to_string();
        assert!(tree.contains("Block 0."), "{tree}");
        assert!(!tree.contains("Block 1999."), "{tree}");
        assert!(screen.ui.node_count() < 500, "{}", screen.ui.node_count());

        // The end is past the 256 blocks a reply would read. Rows are measured
        // as they appear, so the end moves until they have been.
        for _ in 0..4 {
            let list = screen
                .scroll_view()
                .ok_or_else(|| anyhow::anyhow!("no scroll view"))?;
            let delta = Vector::new(0.0, 1_000_000.0);
            screen.ui.perform(list, &UiAction::Scroll { delta })?;
            screen.frames();
        }
        let tree = screen.ui.semantic_tree().to_string();
        assert!(tree.contains("Block 1999."), "{tree}");
        assert!(!tree.contains("Block 0."), "{tree}");
        assert!(screen.ui.node_count() < 500, "{}", screen.ui.node_count());
        Ok(())
    }

    #[test]
    fn other_files_keep_the_plain_editor() {
        let mut ui = mount("a.txt", "# Plain");
        let (tree, editor) = read(&mut ui, Role::TextField, "File contents");
        assert!(editor.is_some(), "{tree}");
        assert!(read(&mut ui, Role::Button, "Edit Markdown").1.is_none());
    }
}
