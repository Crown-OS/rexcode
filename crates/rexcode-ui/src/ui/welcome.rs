//! The composer of a new chat, shown centered while no chat is selected.
//!
//! Return starts the chat and Shift+Return breaks the line. The draft is cleared
//! only once the chat has started.

use std::ffi::OsStr;

use crownui::ext::NodeId;
use crownui::kit::{icon_colored, icons};
use crownui::prelude::*;

use super::chats::composer::{
    CONTROL_INSET, CONTROL_TOP, FIELD_TOP, SIDE, arrow, field_height, plus, send_fill,
};
use super::chats::{
    chips,
    file_mentions::{self, Completion},
};
use super::theme::typography::sized;
use super::theme::{Look, palette, tone};
use super::{App, set};
use crate::Controller;
use crate::new_chat::Choice;

const MAX_WIDTH: f32 = 660.0;
const MARGIN: f32 = 33.0;
const RADIUS: f32 = 26.0;
const EDGE: f32 = 1.0;
const CIRCLE: f32 = 28.0;
/// The field's room at the sides, inside the edge.
const FIELD_SIDE: f32 = 8.0;
const CONTEXT_GAP: f32 = 8.0;

#[derive(Clone, Copy)]
struct CardColors {
    fill: Color,
    edge: Color,
    text: Color,
}

fn colors(look: Look) -> CardColors {
    let palette = palette(look);
    CardColors {
        fill: palette.composer,
        edge: palette.composer_edge,
        text: palette.text,
    }
}

fn card_tone(look: Signal<Look>, pick: fn(CardColors) -> Color) -> impl IntoProp<Color> {
    bind(move |rt| pick(colors(look.get(rt))))
}

/// Where a new chat would go.
#[derive(Clone, Default, PartialEq)]
struct Context {
    agent: String,
    agent_kind: Option<crate::new_chat::Agent>,
}

/// The provider and, if one was picked, its model.
fn agent_label(choice: &Choice) -> String {
    let agent = choice.agent.map_or("Default agent", |agent| agent.name());
    match choice.model.trim() {
        "" => agent.to_owned(),
        model => format!("{agent} · {model}"),
    }
}

/// Resolve the provider and its policy from the same saved choice.
fn context(controller: &Controller) -> Context {
    match controller.new_chat_choice() {
        Ok((_, choice)) => Context {
            agent: agent_label(&choice),
            agent_kind: choice.agent,
        },
        Err(_) => Context {
            agent: "Agent unavailable".into(),
            ..Default::default()
        },
    }
}

fn blank(draft: &str) -> bool {
    draft.trim().is_empty()
}

fn draft_field_height(draft: &str) -> f32 {
    field_height(draft.bytes().filter(|&byte| byte == b'\n').take(11).count() + 1)
}

/// The field, the circles with their insets, and both edges.
fn card_height(field: f32) -> f32 {
    2.0 * EDGE + FIELD_TOP + field + CONTROL_TOP + CIRCLE + CONTROL_INSET
}

fn submit(cx: &mut Cx, app: &App, draft: Signal<String>) {
    let text = draft.with_untracked(cx, String::clone);
    if blank(&text) {
        return;
    }
    let mut started = false;
    app.act(cx, |controller| started = controller.start_prompt(text));
    if started {
        app.ui.folds.adopt(cx, app, None);
        draft.set(cx, String::new());
    }
}

/// A node that was built already, placed where a view is expected.
struct Built(NodeId);

impl View for Built {
    fn build(self, _cx: &mut Cx) -> NodeId {
        self.0
    }
}

pub(super) fn view(app: App, draft: Signal<String>) -> impl View {
    component(move |cx| {
        let ui = app.ui;
        let shown = cx.signal(Context::default());
        let source = app.clone();
        let mut loaded = None;
        cx.effect(move |rt| {
            // Read saved choices once per project or after closing the picker.
            ui.chrome.with(rt, |_| ());
            if ui.naming.get(rt) {
                loaded = None;
                return;
            }
            let Ok(controller) = source.controller.try_borrow() else {
                return;
            };
            let Some(controller) = controller.as_ref() else {
                return;
            };
            let root = controller.files().root();
            if loaded.as_deref() != Some(root) {
                loaded = Some(root.to_owned());
                set(rt, shown, context(controller));
            }
        });

        // The field is built again to put the caret after an attachment.
        let completion = Completion::first(cx, &app);
        let generation = completion.generation;
        let node = cx.store(None::<NodeId>);
        let height = cx.memo(move |rt| draft.with(rt, |d| draft_field_height(d)));
        let editor = app.clone();
        let field = keyed(
            move |rt| generation.get(rt),
            move |cx, _| {
                let built = cx.build(prompt(editor.clone(), draft, completion, height));
                node.update(cx, |node| *node = Some(built));
                cx.request_focus(built);
                Built(built)
            },
        )
        .flex_col()
        .items_stretch()
        .h(bind(move |rt| height.get(rt)))
        .px(FIELD_SIDE)
        .mt(FIELD_TOP)
        .shrink(0.0);

        let card = vstack((
            field,
            hstack((
                attach(app.clone(), draft, generation),
                spacer(),
                super::dictation::button(app.clone(), draft, generation, None),
                send(app.clone(), draft),
            ))
            .items_center()
            .gap(8.0)
            .px(SIDE)
            .pt(CONTROL_TOP)
            .pb(CONTROL_INSET)
            .shrink(0.0),
        ))
        .items_stretch()
        .h(bind(move |rt| card_height(height.get(rt))))
        .shrink(0.0)
        .rounded(RADIUS)
        .border(EDGE)
        .border_color(card_tone(ui.scheme, |c| c.edge))
        .bg(card_tone(ui.scheme, |c| c.fill))
        .role(Role::Group)
        .label("New chat composer")
        .focusable(false)
        .on_click(move |cx, _| {
            if let Some(node) = node.with(cx, |node| *node) {
                cx.request_focus(node);
            }
        });

        let row = super::chats::composer::place::footer(app.clone(), 392.0, move |place| {
            hstack((
                super::access::chip(ui, move |rt| shown.with(rt, |c| c.agent_kind)),
                place,
                spacer(),
                hstack((
                    keyed(
                        move |rt| shown.with(rt, |c| c.agent_kind),
                        move |_, provider| match provider {
                            Some(agent) => super::provider_mark::mark(agent, 14.0, 1.0).boxed(),
                            None => icon_colored(icons::BOT, 1.6, |t| t.text.icon_muted)
                                .size(14.0)
                                .boxed(),
                        },
                    ),
                    text(bind(move |rt| shown.with(rt, |c| c.agent.clone())))
                        .text_size(sized(12.0))
                        .text_color(tone(ui.scheme, |p| p.tertiary))
                        .truncate()
                        .min_w(0.0),
                ))
                .items_center()
                .gap(5.0)
                .min_w(0.0)
                .role(Role::Button)
                .label("Choose agent and name chat")
                .focusable(true)
                .on_click(move |cx, _| ui.naming.set(cx, true)),
            ))
            .items_center()
            .gap(4.0)
            .pl(10.0)
            .pr(16.0)
        });

        vstack(
            vstack((
                file_mentions::menu(app.clone(), completion),
                vstack((card, row)).items_stretch().gap(CONTEXT_GAP),
            ))
            .items_stretch()
            .w_full()
            .max_w(MAX_WIDTH)
            .min_w(0.0),
        )
        .items_center()
        .justify_center()
        .flex_1()
        .min_w(0.0)
        .min_h(0.0)
        .px(MARGIN)
        .pb(58.0)
    })
}

fn prompt(app: App, draft: Signal<String>, completion: Completion, height: Memo<f32>) -> impl View {
    let scheme = app.ui.scheme;
    let enter_sends =
        std::env::var_os("REXCODE_SEND_KEY").as_deref() != Some(OsStr::new("ctrl-enter"));
    completion
        .watch(text_area(draft, "Ask anything, @ to mention…"))
        .configure(move |kind| {
            kind.submit_on_enter(enter_sends);
        })
        .label("Message")
        .w_full()
        .h(bind(move |rt| height.get(rt)))
        .text_size(sized(14.0))
        .text_color(card_tone(scheme, |c| c.text))
        .bg(TRANSPARENT)
        .on_submit(move |cx, _| submit(cx, &app, draft))
        // A press in the text has focused it already.
        .on_click(move |cx, event| {
            event.stop_propagation();
            completion.clicked(cx);
        })
}

/// Attaches the file open in Files, as a link written into the draft.
fn attach(app: App, draft: Signal<String>, generation: Signal<u64>) -> impl View {
    let ui = app.ui;
    hstack(plus(ui.scheme))
        .role(Role::Button)
        .label("Attach open file")
        .focusable(true)
        .items_center()
        .justify_center()
        .size(CIRCLE)
        .rounded(CIRCLE / 2.0)
        .bg(tone(ui.scheme, |p| p.border))
        .disabled(bind(move |rt| {
            let Some(path) = ui.chrome.with(rt, |c| chips::open_file(&c.files)) else {
                return false;
            };
            draft.with(rt, |draft| {
                chips::with_file(draft, &path).is_none_or(|next| next == *draft)
            })
        }))
        .on_click(move |cx, event| {
            event.stop_propagation();
            let Some(path) = ui.chrome.with_untracked(cx, |c| chips::open_file(&c.files)) else {
                app.act(cx, |c| c.show(crate::model::Screen::Files));
                return;
            };
            if !chips::still_open(&app, &path) {
                return;
            }
            if let Some(next) = draft.with_untracked(cx, |draft| chips::with_file(draft, &path)) {
                draft.set(cx, next);
                generation.update(cx, |g| *g = g.wrapping_add(1));
            }
        })
}

fn send(app: App, draft: Signal<String>) -> impl View {
    let ui = app.ui;
    hstack(arrow(ui.scheme))
        .role(Role::Button)
        .label("Send message")
        .focusable(true)
        .items_center()
        .justify_center()
        .size(CIRCLE)
        .rounded(CIRCLE / 2.0)
        .bg(bind(move |rt| {
            send_fill(ui.scheme.get(rt), !draft.with(rt, |s| blank(s)))
        }))
        .disabled(bind(move |rt| draft.with(rt, |draft| blank(draft))))
        .on_click(move |cx, event| {
            event.stop_propagation();
            submit(cx, &app, draft);
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::new_chat::Agent;

    #[test]
    fn the_context_names_the_provider_and_only_a_picked_model() {
        let choice = |agent, model: &str| Choice {
            agent,
            model: model.into(),
        };
        assert_eq!(agent_label(&Choice::default()), "Default agent");
        assert_eq!(agent_label(&choice(Some(Agent::Claude), " ")), "Claude");
        assert_eq!(agent_label(&choice(Some(Agent::Codex), "o9")), "Codex · o9");
    }

    #[test]
    fn whitespace_is_not_a_prompt() {
        assert!(blank(""));
        assert!(blank(" \n\t"));
        assert!(!blank("\nhi"));
    }

    #[test]
    fn the_card_grows_with_typed_lines_up_to_a_cap() {
        let height = |draft: &str| card_height(draft_field_height(draft));
        assert_eq!(height(""), 120.0);
        assert_eq!(height("a\nb\nc"), 124.0);
        assert_eq!(height(&"\n".repeat(100)), 304.0);
    }

    #[test]
    fn dark_uses_the_composer_colors_and_light_the_theme() {
        let look = |scheme| Look {
            hide_emails: false,
            scheme,
            accent: None,
            weight: Default::default(),
        };
        let dark = colors(look(ColorScheme::Dark));
        assert!(
            dark.fill == rgb(0x131315) && dark.edge == rgb(0x232325) && dark.text == rgb(0xededef)
        );
        let light = colors(look(ColorScheme::Light));
        assert!(light.fill == palette(look(ColorScheme::Light)).composer);
    }
}
