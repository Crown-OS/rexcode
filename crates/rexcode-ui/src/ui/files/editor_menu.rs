//! The file editor's context menu (right click, the Menu key or Shift+F10).

use crownui::ext::{Key, Modifiers, NamedKey, NodeId};
use crownui::kit::{MenuRowOptions, context_menu_at, menu_item};
use crownui::prelude::*;

use super::super::markdown::mounted;

const TEXT_TYPES: [&str; 2] = ["text/plain;charset=utf-8", "text/plain"];

/// `editor`, a text area, with its context menu.
pub(super) fn view<E>(
    cx: &mut Cx,
    editor: E,
    handle: TextAreaHandle,
    source: Signal<String>,
) -> AnyView
where
    E: Listeners + View + 'static,
{
    let menu: Signal<Option<Point>> = cx.signal(None);
    let pointer = cx.signal(Point::ZERO);
    // Whether the clipboard held text when the menu was opened.
    let pasteable = cx.signal(false);
    let node: Signal<Option<NodeId>> = cx.signal(None);
    let place: Signal<Option<Signal<Rect>>> = cx.signal(None);
    let generation = cx.signal(0u64);
    let open = move |cx: &mut Cx, at: Point| {
        pasteable.set(cx, false);
        let request = generation.get(cx).wrapping_add(1);
        generation.set(cx, request);
        cx.read_clipboard(&TEXT_TYPES, move |cx, held| {
            if generation.try_get(cx) == Some(request) {
                pasteable.set(cx, held.is_some_and(|held| !held.data.is_empty()));
            }
        });
        menu.set(cx, Some(at));
    };
    let editor = editor
        .on_pointer_down(move |cx, event| pointer.set(cx, event.position))
        .on_context_menu(move |cx, event| {
            event.stop_propagation();
            let at = pointer.with_untracked(cx, |at| *at);
            open(cx, at);
        })
        .on_key_down(move |cx, event| {
            let shift = Modifiers {
                shift_key: true,
                ..Modifiers::NONE
            };
            let asked = match event.key {
                Key::Named(NamedKey::ContextMenu) => event.modifiers == Modifiers::NONE,
                Key::Named(NamedKey::F(10)) => event.modifiers == shift,
                _ => false,
            };
            if !asked {
                return;
            }
            event.prevent_default();
            let at = place.with_untracked(cx, |place| *place);
            let at = at.map_or(Point::ZERO, |rect| rect.with_untracked(cx, |r| r.origin));
            open(cx, at);
        });
    let editor = mounted(editor, move |cx, built| {
        node.set(cx, Some(built));
        let rect = cx.observe_rect(built);
        place.set(cx, Some(rect));
    })
    .flex_col()
    .flex_1()
    .min_h(0.0);
    let command = move |cx: &mut Cx, action: fn(TextAreaHandle, &mut Cx)| {
        if let Some(node) = node.with_untracked(cx, |node| *node) {
            cx.request_focus_without_scrolling(node);
            action(handle, cx);
        }
    };
    let choices = move || {
        (
            menu_item("Cut")
                .shortcut_hint("Ctrl+X")
                .disabled(bind(move |rt| !handle.has_selection(rt)))
                .on_click(move |cx, _| command(cx, TextAreaHandle::cut)),
            menu_item("Copy")
                .shortcut_hint("Ctrl+C")
                .disabled(bind(move |rt| !handle.has_selection(rt)))
                .on_click(move |cx, _| command(cx, TextAreaHandle::copy)),
            menu_item("Paste")
                .shortcut_hint("Ctrl+V")
                .disabled(bind(move |rt| !pasteable.get(rt)))
                .on_click(move |cx, _| {
                    // The menu still has the keyboard, and the text goes to
                    // whatever is focused when it arrives.
                    if let Some(node) = node.with_untracked(cx, |node| *node) {
                        cx.request_focus_without_scrolling(node);
                        cx.paste_from_clipboard();
                    }
                }),
            menu_item("Select All")
                .shortcut_hint("Ctrl+A")
                .disabled(bind(move |rt| source.with(rt, String::is_empty)))
                .on_click(move |cx, _| command(cx, TextAreaHandle::select_all)),
        )
    };
    vstack((editor, context_menu_at(menu, choices)))
        .items_stretch()
        .flex_1()
        .min_h(0.0)
        .boxed()
}

#[cfg(test)]
mod tests {
    use ::semantics::{Role, SemanticId, UiAction};
    use ::view::ClipboardRequest;
    use crownui::ext::{Keybind, Ui, WindowEvent};

    use super::*;

    fn find(ui: &mut Ui, role: Role, name: &str) -> anyhow::Result<SemanticId> {
        // Without frames, a resize is what marks the semantic tree stale.
        for size in [800.0, 801.0] {
            ui.set_viewport(Size::new(size, size));
        }
        let tree = ui.semantic_tree();
        let mut stack: Vec<SemanticId> = tree.root().into_iter().collect();
        while let Some(id) = stack.pop() {
            if let Some(node) = tree.get(id) {
                if node.role == role && node.name.as_deref() == Some(name) {
                    return Ok(id);
                }
                stack.extend(node.children.iter().copied());
            }
        }
        Err(anyhow::anyhow!("no {name}: {tree}"))
    }

    fn mount() -> Ui {
        Ui::new(component(|cx| {
            let source = cx.signal(String::new());
            let handle = TextAreaHandle::new(cx);
            view(
                cx,
                text_area(source, "Empty file")
                    .configure(|kind| kind.handle(handle))
                    .label("File contents"),
                handle,
                source,
            )
        }))
    }

    /// Opens the menu from the keyboard, with `clipboard` on the clipboard.
    fn open(ui: &mut Ui, clipboard: Option<&str>) -> anyhow::Result<()> {
        let editor = find(ui, Role::TextField, "File contents")?;
        ui.perform(editor, &UiAction::Focus)?;
        ui.take_clipboard_requests();
        let keybind = Keybind {
            key: Key::Named(NamedKey::F(10)),
            modifiers: Modifiers {
                shift_key: true,
                ..Modifiers::NONE
            },
        };
        ui.perform(editor, &UiAction::PressKey { keybind })?;
        let requests = ui.take_clipboard_requests();
        let [ClipboardRequest::Read(request, _)] = requests.as_slice() else {
            anyhow::bail!("the clipboard was not read: {requests:?}");
        };
        ui.handle_event(&WindowEvent::ClipboardRead {
            request: *request,
            data: clipboard.map(|text| ClipboardData {
                mime_type: TEXT_TYPES[0].to_owned(),
                data: text.as_bytes().to_vec(),
            }),
        });
        Ok(())
    }

    #[test]
    fn paste_reaches_the_editor() -> anyhow::Result<()> {
        let mut ui = mount();
        open(&mut ui, Some("pasted words"))?;
        let paste = find(&mut ui, Role::MenuItem, "Paste")?;
        ui.perform(paste, &UiAction::Click)?;
        let requests = ui.take_clipboard_requests();
        assert!(
            matches!(requests.as_slice(), [ClipboardRequest::Paste]),
            "{requests:?}"
        );
        ui.handle_event(&WindowEvent::ClipboardText("pasted words".to_owned()));
        find(&mut ui, Role::TextField, "File contents")?;
        let tree = ui.semantic_tree().to_string();
        assert!(tree.contains("pasted words"), "{tree}");
        Ok(())
    }

    #[test]
    fn editor_menu_selects_copies_and_cuts_the_live_text() -> anyhow::Result<()> {
        let mut ui = mount();
        let editor = find(&mut ui, Role::TextField, "File contents")?;
        ui.perform(editor, &UiAction::Focus)?;
        ui.handle_event(&WindowEvent::ClipboardText("first\nsecond".to_owned()));
        for name in ["Select All", "Copy", "Cut"] {
            open(&mut ui, None)?;
            let item = find(&mut ui, Role::MenuItem, name)?;
            ui.perform(item, &UiAction::Click)?;
            if name != "Select All" {
                let requests = ui.take_clipboard_requests();
                assert!(
                    matches!(requests.as_slice(), [ClipboardRequest::Copy(text)] if text == "first\nsecond"),
                    "{requests:?}"
                );
            }
        }
        let editor = find(&mut ui, Role::TextField, "File contents")?;
        assert_eq!(
            ui.semantic_tree()
                .get(editor)
                .and_then(|node| node.value.as_deref())
                .unwrap_or_default(),
            ""
        );
        Ok(())
    }

    #[test]
    fn only_what_can_be_done_is_enabled() -> anyhow::Result<()> {
        for clipboard in [None, Some("")] {
            let mut ui = mount();
            open(&mut ui, clipboard)?;
            for name in ["Cut", "Copy", "Paste", "Select All"] {
                let item = find(&mut ui, Role::MenuItem, name)?;
                assert!(ui.perform(item, &UiAction::Click).is_err(), "{name}");
            }
        }
        Ok(())
    }
}
