//! The draft of the selected chat and the actions on it.
//!
//! The draft takes the keyboard when it is built, which is when a chat comes
//! into view; streamed text never rebuilds it, so never takes focus. Ctrl+L or
//! a press on the composer's blank room brings the keyboard back.
//!
//! A short draft is compact: one line, with Send beside it. A draft of several
//! lines, or one too long for that room, is expanded: the field takes the full
//! width and grows with its lines, and Send wraps below it. Both arrangements
//! are the same nodes restyled, so typing never loses the caret or the focus.

mod attach_drop;
pub(in crate::ui) mod place;

use std::ffi::OsStr;

use crownui::ext::{Key, Keybind, Modifiers, NodeId};

use crownui::prelude::*;
use rexcode_protocol::ConversationId;

use super::super::theme::typography::sized;
use super::super::theme::{Look, palette, tone};
use super::super::{App, accented, date_picker, queue};
use super::commands::{self, Commands};
use super::file_mentions::{self, Completion};
use super::find::Find;
use super::{chips, elapsed, mentions};
use crate::Controller;

/// Gives the draft the keyboard from anywhere on the chat screen.
const FOCUS: Keybind = Keybind {
    key: Key::Character('l'),
    modifiers: Modifiers {
        ctrl_key: true,
        ..Modifiers::NONE
    },
};

/// The height of one line of the text area.
const LINE: f32 = 20.0;
/// The text area's padding and border, above and below its lines together.
const CHROME: f32 = 18.0;
/// The fewest and most lines an expanded field makes room for.
const EXPANDED_LINES: (usize, usize) = (3, 10);
/// The assumed width of a character. The toolkit offers no text measurement to
/// views, and its text area does not wrap, so an estimate is enough.
const CHARACTER: f32 = 7.0;
/// The room beside a compact field taken by Send, the gap and the field's own
/// padding.
const BESIDE: f32 = 90.0;
/// How much shorter than the room a line must get to become compact again.
const HYSTERESIS: f32 = 32.0;

/// The workspace card's widest, shortest and corner radius.
const MAX_WIDTH: f32 = 660.0;
const MIN_HEIGHT: f32 = 120.0;
const CORNER: f32 = 26.0;
/// The workspace card's metrics, from zgx `composer_layout.luau`: the text
/// box's insets and limits, and the row of controls under it.
const BOX_TOP: f32 = 16.0;
const BOX_BOTTOM: f32 = 4.0;
const BOX_MIN: f32 = 76.0;
const BOX_MAX: f32 = 260.0;
/// The text area's own padding.
const AREA_PADDING: f32 = 8.0;
/// Above the field, so that its text starts `BOX_TOP` inside the edge.
pub(in crate::ui) const FIELD_TOP: f32 = BOX_TOP - AREA_PADDING;
/// The controls' distance from the card's sides and bottom, and from the box.
pub(in crate::ui) const CONTROL_INSET: f32 = CORNER - 1.0 - 14.0;
pub(in crate::ui) const CONTROL_TOP: f32 = 3.0;

/// The workspace field's height for a draft of `lines`. The text area breaks
/// lines only at line breaks, so these are the lines it lays out.
pub(in crate::ui) fn field_height(lines: usize) -> f32 {
    let natural = lines.max(1) as f32 * LINE + BOX_TOP + BOX_BOTTOM;
    natural.clamp(BOX_MIN, BOX_MAX) - FIELD_TOP
}

/// The size of a draft.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Metrics {
    /// Unicode scalar values, line breaks included.
    characters: usize,
    /// At least one: an empty draft has an empty line.
    lines: usize,
}

/// Counts in two passes over the text, without allocating.
fn composer_metrics(draft: &str) -> Metrics {
    Metrics {
        characters: draft.chars().count(),
        lines: draft.bytes().filter(|&byte| byte == b'\n').count() + 1,
    }
}

/// The live count, which says nothing about an empty draft.
fn composer_count(Metrics { characters, lines }: Metrics) -> String {
    let plural = if characters == 1 { "" } else { "s" };
    match (characters, lines) {
        (0, _) => String::new(),
        (_, 1) => format!("{characters} character{plural}"),
        _ => format!("{characters} character{plural} · {lines} lines"),
    }
}

/// Whether the draft needs the expanded arrangement in a composer `width`
/// wide. While the width is unknown, a single line stays as it `was`.
fn composer_layout(metrics: Metrics, width: f32, was: bool) -> bool {
    if metrics.lines > 1 {
        return true;
    }
    if metrics.characters == 0 {
        return false;
    }
    if width <= 0.0 {
        return was;
    }
    let slack = if was { HYSTERESIS } else { 0.0 };
    metrics.characters as f32 * CHARACTER > width - BESIDE - slack
}

/// Where the field goes: its height, and the least width it takes of a
/// composer `width` wide. The full width leaves Send no room beside it.
fn composer_place(metrics: Metrics, width: f32, expanded: bool) -> (f32, f32) {
    if !expanded {
        return (LINE + CHROME, 0.0);
    }
    let (fewest, most) = EXPANDED_LINES;
    let lines = metrics.lines.clamp(fewest, most);
    (lines as f32 * LINE + CHROME, width)
}

pub(super) fn composer(
    app: App,
    id: ConversationId,
    follow: Signal<bool>,
    shown: Store<Option<NodeId>>,
    find: Find,
) -> impl View {
    component(move |cx| {
        let ui = app.ui;
        let metrics = cx.memo(move |rt| ui.draft.with(rt, |draft| composer_metrics(draft)));
        let width = cx.signal(0.0_f32);
        let expanded = cx.signal(false);
        cx.effect(move |rt| {
            let (metrics, width) = (metrics.get(rt), width.get(rt));
            let was = expanded.with_untracked(rt, |expanded| *expanded);
            let next = composer_layout(metrics, width, was);
            if next != was {
                expanded.set(rt, next);
            }
        });
        let workspace = ui.workspace;
        let place = move |rt: &mut Runtime| {
            if workspace {
                (field_height(metrics.get(rt).lines), 0.0)
            } else {
                composer_place(metrics.get(rt), width.get(rt), expanded.get(rt))
            }
        };

        let completion = Completion::new(cx, &app, id);
        let commands = Commands::new(cx, &app, id, find);
        // Built again only when a completion has to move the caret to the end.
        // Its node is in `shown`, for whatever hands the keyboard back.
        let editor = app.clone();
        let field = keyed(
            move |rt| completion.generation.get(rt),
            move |cx, _| {
                let text = completion
                    .watch(draft(editor.clone(), follow, completion, commands))
                    .w_full()
                    .h(bind(move |rt| place(rt).0));
                let node = cx.build(text);
                shown.update(cx, |shown| *shown = Some(node));
                cx.request_focus(node);
                Built(node)
            },
        )
        .flex_col()
        .items_stretch()
        .flex_1()
        .h(bind(move |rt| place(rt).0))
        .min_w(bind(move |rt| place(rt).1));
        // Whether the workspace composer shows its auxiliary buttons.
        let more = cx.signal(false);
        // Built ahead of its containers, to observe its width.
        let row = if workspace {
            // The field has a line of its own, above the buttons.
            cx.build(
                hstack((field,))
                    .min_w(0.0)
                    .px(BOX_TOP - AREA_PADDING)
                    .pt(FIELD_TOP)
                    .shrink(0.0),
            )
        } else {
            cx.build(
                hstack((field, send_button(app.clone(), follow, commands)))
                    .flex_wrap()
                    .items_end()
                    .justify_end()
                    .gap(8.0)
                    .min_w(0.0),
            )
        };
        let size = cx.observe_size(row);
        cx.effect(move |rt| {
            let next = size.get(rt).width;
            if width.with_untracked(rt, |width| *width != next) {
                width.set(rt, next);
            }
        });

        let dropping = attach_drop::Dropping::new(cx);
        let dropped = app.clone();
        // The field, and in the workspace the card around it and its buttons.
        let (input, footer) = if workspace {
            let card = vstack((
                Built(row),
                spacer(),
                toolbar(
                    app.clone(),
                    follow,
                    commands,
                    more,
                    id,
                    completion.generation,
                ),
            ))
            .items_stretch()
            .w_full()
            .max_w(MAX_WIDTH)
            .min_h(MIN_HEIGHT)
            .self_center()
            .rounded(CORNER)
            .border(1.0)
            .border_color(tone(ui.scheme, |p| p.composer_edge))
            .bg(tone(ui.scheme, |p| p.composer));
            let aux = app.clone();
            let footer = keyed(
                move |rt| more.get(rt),
                move |_, open| {
                    if open {
                        actions(aux.clone(), metrics, completion, true).boxed()
                    } else {
                        let side = aux.clone();
                        place::footer(aux.clone(), 324.0, move |place| {
                            hstack((place, spacer(), status(side)))
                                .items_center()
                                .px(16.0)
                                .gap(8.0)
                                .min_w(0.0)
                        })
                        .boxed()
                    }
                },
            )
            .flex_col()
            .items_stretch()
            .w_full()
            .max_w(MAX_WIDTH)
            .self_center();
            (card.boxed(), footer.boxed())
        } else {
            (
                Built(row).boxed(),
                actions(app.clone(), metrics, completion, false).boxed(),
            )
        };
        let body = vstack((
            (!workspace).then(|| place::view(app.clone())),
            queue::view(
                app.clone(),
                id,
                |_| String::new(),
                move |rt| ui.chrome.with(rt, |c| c.queue.clone()),
            ),
            mentions::chips(app.clone(), id, shown),
            chips::draft(app.clone(), completion),
            file_mentions::menu(app.clone(), completion),
            commands::menu(app.clone(), commands, completion),
            dropping.status(&app),
            input,
            {
                let picker = app.clone();
                keyed(
                    move |rt| !workspace || more.get(rt),
                    move |_, open| {
                        if open {
                            mentions::picker(picker.clone(), id, shown).boxed()
                        } else {
                            vstack(()).display_none().boxed()
                        }
                    },
                )
            },
            footer,
        ))
        .role(Role::Group)
        .label("Composer")
        .items_stretch()
        .gap(8.0)
        .px(if workspace { 33.0 } else { 20.0 })
        .pt(8.0)
        .pb(16.0)
        .shrink(0.0)
        // Not a Tab stop: the click and shortcut only hand on to the draft.
        .focusable(false)
        .shortcut(FOCUS)
        .on_click(move |cx, _| focus(cx, shown));
        dropping.listen(body, dropped, id, completion)
    })
}

/// A node that was built already, placed where a view is expected.
struct Built(NodeId);

impl View for Built {
    fn build(self, _cx: &mut Cx) -> NodeId {
        self.0
    }
}

fn enter_sends() -> bool {
    std::env::var_os("REXCODE_SEND_KEY").as_deref() != Some(OsStr::new("ctrl-enter"))
}

fn send(cx: &mut Cx, app: &App, follow: Signal<bool>, commands: Commands) {
    // The shortcut works while the button is disabled. A command being typed
    // is never sent.
    if !commands.holds(cx) && app.ui.chrome.with_untracked(cx, |c| c.can_send) {
        follow.set(cx, true);
        app.act(cx, Controller::send);
    }
}

/// Gives the keyboard to the draft whose node is in `shown`.
pub(super) fn focus(cx: &mut Cx, shown: Store<Option<NodeId>>) {
    if let Some(node) = shown.with(cx, |node| *node) {
        cx.request_focus(node);
    }
}

fn draft(
    app: App,
    follow: Signal<bool>,
    completion: Completion,
    commands: Commands,
) -> Element<impl crownui::ext::Kind> {
    let ui = app.ui;
    let edit = app.clone();
    let enter_sends = enter_sends();
    let workspace = ui.workspace;
    let (hint, size) = field_text(workspace);
    text_area(ui.draft, hint)
        .configure(move |kind| {
            kind.submit_on_enter(enter_sends);
            kind.line_break(super::list_break::newline);
        })
        .label("Message")
        .text_size(sized(size))
        .bg(tone(
            ui.scheme,
            if workspace {
                |p| p.composer
            } else {
                |p| p.surface
            },
        ))
        .border(if workspace { 0.0 } else { 1.0 })
        .border_color(tone(ui.scheme, |p| p.border))
        .on_input(move |cx, _| {
            let draft = ui.draft.get(cx);
            if let Some(controller) = edit.controller.borrow_mut().as_mut() {
                controller.set_draft(draft);
                let model = controller.model();
                let ready = model
                    .selected()
                    .and_then(|id| model.conversation(id))
                    .is_some_and(|c| c.can_submit());
                if ui.chrome.with_untracked(cx, |c| c.can_send != ready) {
                    ui.chrome.update(cx, |c| c.can_send = ready);
                }
            }
        })
        .on_submit(move |cx, _| send(cx, &app, follow, commands))
        // A press in the text has focused it already, without a focus ring.
        .on_click(move |cx, event| {
            event.stop_propagation();
            completion.clicked(cx);
        })
}

/// Each button keeps its click to itself, so that using it does not also move
/// the keyboard to the draft.
fn send_button(app: App, follow: Signal<bool>, commands: Commands) -> impl View {
    let ui = app.ui;
    accented(
        button(bind(move |rt| {
            let queues = ui.chrome.with(rt, |c| c.queues);
            if queues { "Queue" } else { "Send" }.to_owned()
        })),
        ui.scheme,
    )
    .shrink(0.0)
    .disabled(bind(move |rt| !ui.chrome.with(rt, |c| c.can_send)))
    .on_click(move |cx, event| {
        event.stop_propagation();
        send(cx, &app, follow, commands);
    })
}

/// The field's placeholder and text size.
fn field_text(workspace: bool) -> (&'static str, f32) {
    if workspace {
        ("Ask anything, @ to mention…", 14.0)
    } else {
        ("Message the assistant", 14.0)
    }
}

/// Share the controls across new and existing chats. The edge is painted
/// inside the card, so the control centers are one corner radius from the sides.
pub(in crate::ui) const SIDE: f32 = CORNER - 14.0;

pub(in crate::ui) fn plus(look: Signal<Look>) -> impl View {
    icon(r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="M5 12h14M12 5v14" fill="none" stroke="#000" stroke-width="2" stroke-linecap="round"/></svg>"##,tone(look, |p| p.text)).size(18.0)
}

pub(in crate::ui) fn arrow(look: Signal<Look>) -> impl View {
    icon(r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="M12 20V4m-7 7 7-7 7 7" stroke-linejoin="round" fill="none" stroke="#000" stroke-width="1.8" stroke-linecap="round"/></svg>"##,tone(look, |p| p.window)).size(14.0)
}

pub(in crate::ui) fn send_fill(look: Look, enabled: bool) -> Color {
    let text = palette(look).text;
    if enabled {
        text
    } else {
        Color { a: 0.36, ..text }
    }
}

/// The workspace card's bottom row: more actions on the left, stop while there
/// is something to stop, and send on the right.
fn toolbar(
    app: App,
    follow: Signal<bool>,
    commands: Commands,
    more: Signal<bool>,
    id: ConversationId,
    generation: Signal<u64>,
) -> impl View {
    let ui = app.ui;
    let stop = app.clone();
    hstack((
        hstack(plus(ui.scheme))
            .role(Role::Button)
            .label("More actions")
            .focusable(true)
            .size(28.0)
            .rounded(14.0)
            .items_center()
            .justify_center()
            .bg(tone(ui.scheme, |p| p.border))
            .on_click(move |cx, event| {
                event.stop_propagation();
                more.update(cx, |open| *open = !*open);
            }),
        spacer(),
        super::super::dictation::button(app.clone(), ui.draft, generation, Some(id)),
        keyed(
            move |rt| ui.chrome.with(rt, |c| c.can_interrupt),
            move |_, can| {
                if can {
                    interrupt_button(stop.clone()).boxed()
                } else {
                    vstack(()).display_none().boxed()
                }
            },
        ),
        hstack(arrow(ui.scheme))
            .role(Role::Button)
            .focusable(true)
            .size(28.0)
            .rounded(14.0)
            .items_center()
            .justify_center()
            .label(bind(move |rt| {
                ui.chrome
                    .with(rt, |c| if c.queues { "Queue" } else { "Send" }.to_owned())
            }))
            .bg(bind(move |rt| {
                send_fill(ui.scheme.get(rt), ui.chrome.with(rt, |c| c.can_send))
            }))
            .disabled(bind(move |rt| !ui.chrome.with(rt, |c| c.can_send)))
            .on_click(move |cx, event| {
                event.stop_propagation();
                send(cx, &app, follow, commands);
            }),
    ))
    .items_center()
    .gap(8.0)
    .px(SIDE)
    .pt(CONTROL_TOP)
    .pb(CONTROL_INSET)
    .shrink(0.0)
}

fn interrupt_button(app: App) -> impl View {
    let ui = app.ui;
    button("Interrupt")
        .bg(tone(ui.scheme, |p| p.raised))
        .disabled(bind(move |rt| !ui.chrome.with(rt, |c| c.can_interrupt)))
        .when_disabled(|style| style.opacity(0.45))
        .on_click(move |cx, event| {
            event.stop_propagation();
            app.act(cx, Controller::interrupt);
        })
}

/// What the chat is doing, shown under the card while the actions are away.
fn status(app: App) -> impl View {
    let ui = app.ui;
    text(bind(move |rt| {
        let running = ui.elapsed.get(rt);
        ui.chrome.with(rt, |c| match running {
            _ if c.activity.is_empty() => String::new(),
            Some(seconds) if !c.sending => format!("{} {}", c.activity, elapsed(seconds)),
            _ => c.activity.to_owned(),
        })
    }))
    .text_size(sized(12.0))
    .text_color(tone(ui.scheme, |p| p.tertiary))
    .truncate()
    .min_w(0.0)
}

/// Writes a picked date at the end of the draft and hands the keyboard back.
fn date_button(app: App, completion: Completion) -> impl View {
    let scheme = app.ui.scheme;
    date_picker::button_with_picker("Insert date", scheme, move |cx, date| {
        let next = app
            .ui
            .draft
            .with_untracked(cx, |draft| date_picker::appended(draft, date));
        app.act(cx, |controller| controller.set_draft(next));
        // Built again, the text area has its caret at the end and the focus.
        completion.generation.update(cx, |g| *g = g.wrapping_add(1));
    })
}

/// The status line, the draft's count and the other buttons.
/// In the workspace, Interrupt is on the card instead.
fn actions(app: App, metrics: Memo<Metrics>, completion: Completion, workspace: bool) -> impl View {
    let ui = app.ui;
    let enter_sends = enter_sends();
    let transfer = app.clone();
    let date = app.clone();
    let attach = app.clone();
    let interrupt = app;
    hstack((
        text(bind(move |rt| {
            let running = ui.elapsed.get(rt);
            ui.chrome.with(rt, |c| {
                if c.activity.is_empty() {
                    if enter_sends {
                        "Shift+Enter for a new line · Ctrl+L to focus"
                    } else {
                        "Ctrl+Enter sends · Ctrl+L to focus"
                    }
                    .to_owned()
                } else {
                    match running {
                        Some(seconds) if !c.sending => {
                            format!("{} {}", c.activity, elapsed(seconds))
                        }
                        _ => c.activity.to_owned(),
                    }
                }
            })
        }))
        .text_size(sized(12.0))
        .text_color(tone(ui.scheme, |p| p.muted))
        .truncate()
        .min_w(0.0),
        spacer(),
        text(bind(move |rt| composer_count(metrics.get(rt))))
            .text_size(sized(12.0))
            .text_color(tone(ui.scheme, |p| p.muted))
            .shrink(0.0),
        chips::add(attach, completion),
        date_button(date, completion),
        keyed(
            move |rt| ui.chrome.with(rt, |c| c.lifted),
            move |_, lifted| {
                let transfer = transfer.clone();
                button(if lifted { "Insert draft" } else { "Move draft" })
                    .bg(tone(ui.scheme, |p| p.raised))
                    .disabled(bind(move |rt| {
                        ui.chrome.with(rt, |c| c.sending)
                            || (!lifted
                                && ui.chrome.with(rt, |c| c.attached.is_empty())
                                && ui.draft.with(rt, |d| d.trim().is_empty()))
                    }))
                    .when_disabled(|style| style.opacity(0.45))
                    .on_click(move |cx, event| {
                        event.stop_propagation();
                        transfer.act(cx, Controller::move_draft);
                    })
            },
        ),
        if workspace {
            vstack(()).display_none().boxed()
        } else {
            interrupt_button(interrupt).boxed()
        },
    ))
    .items_center()
    .gap(8.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(characters: usize) -> Metrics {
        Metrics {
            characters,
            lines: 1,
        }
    }

    #[test]
    fn metrics_count_characters_not_bytes_and_every_line() {
        for (draft, characters, lines) in [
            ("", 0, 1),
            ("héllo 日本", 8, 1),
            ("one\ntwo", 7, 2),
            ("end\n", 4, 2),
            ("\n\n", 2, 3),
        ] {
            assert_eq!(composer_metrics(draft), Metrics { characters, lines });
        }
        let huge = composer_metrics(&"line\n".repeat(100_000));
        assert_eq!((huge.characters, huge.lines), (500_000, 100_001));
    }

    #[test]
    fn the_count_is_silent_when_empty_and_names_lines_past_one() {
        assert_eq!(composer_count(composer_metrics("")), "");
        assert_eq!(composer_count(composer_metrics("a")), "1 character");
        assert_eq!(composer_count(composer_metrics("ab")), "2 characters");
        assert_eq!(
            composer_count(composer_metrics("a\nb")),
            "3 characters · 2 lines"
        );
    }

    #[test]
    fn a_line_break_or_a_long_line_expands_with_hysteresis() {
        let width = BESIDE + 100.0 * CHARACTER;
        assert!(!composer_layout(line(100), width, false));
        assert!(composer_layout(line(101), width, false));
        // Just under the room, an expanded composer stays expanded.
        assert!(composer_layout(line(99), width, true));
        assert!(!composer_layout(line(99), width, false));
        assert!(!composer_layout(line(95), width, true));
        assert!(composer_layout(composer_metrics("a\n"), width, false));
        // An emptied draft is compact at once.
        assert!(!composer_layout(line(0), 1.0, true));
        assert!(composer_layout(line(5), 0.0, true));
        assert!(!composer_layout(line(5), 0.0, false));
    }

    #[test]
    fn only_the_workspace_field_asks_anything() {
        assert_eq!(field_text(true), ("Ask anything, @ to mention…", 14.0));
        assert_eq!(field_text(false), ("Message the assistant", 14.0));
    }

    #[test]
    fn the_workspace_field_follows_the_zgx_box_limits() {
        assert_eq!(field_height(1), 68.0);
        assert_eq!(field_height(2), 68.0);
        assert_eq!(field_height(3), 72.0);
        assert_eq!(field_height(12), 252.0);
        assert_eq!(field_height(100_000), 252.0);
    }

    #[test]
    fn the_field_grows_with_its_lines_up_to_a_cap() {
        let lines = |lines| Metrics {
            characters: 1,
            lines,
        };
        assert_eq!(composer_place(line(1), 600.0, false), (38.0, 0.0));
        assert_eq!(composer_place(lines(1), 600.0, true), (78.0, 600.0));
        assert_eq!(composer_place(lines(5), 600.0, true), (118.0, 600.0));
        assert_eq!(composer_place(lines(100_000), 600.0, true), (218.0, 600.0));
    }
}
