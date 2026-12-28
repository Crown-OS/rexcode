//! The modal that creates and edits a bot. It is open while `bot_editor` is
//! set: `Some(0)` for a new bot, `Some(id)` for an existing one.

use anyhow::{Context, anyhow};
use crownui::ext::NodeId;
use crownui::kit::{DialogOptions, dialog, select};
use crownui::prelude::*;

use crate::Controller;
use crate::bots::Bot;
use crate::new_chat::{Agent, Choice};
use crate::ui::markdown::mounted;
use crate::ui::theme::tone;
use crate::ui::{App, accented, set};

const WIDTH: f32 = 460.0;
const DOCUMENT_HEIGHT: f32 = 112.0;

pub(in crate::ui) fn view(app: App) -> impl View {
    component(move |cx| {
        let editor = app.ui.bot_editor;
        let open = cx.signal(false);
        // Outlives `editor`, so the form stays as it was while the dialog fades.
        let target = cx.signal(0);
        cx.effect(move |rt| {
            let wanted = editor.get(rt);
            if let Some(id) = wanted {
                set(rt, target, id);
            }
            set(rt, open, wanted.is_some());
        });
        // Escape closes the dialog by itself.
        cx.effect(move |rt| {
            if !open.get(rt) {
                set(rt, editor, None);
            }
        });
        // A stray click outside must not discard long instructions.
        dialog(open, move || {
            let app = app.clone();
            keyed(
                move |rt| target.get(rt),
                move |_, id| form(app.clone(), id).boxed(),
            )
            .items_stretch()
        })
        .dismiss_on_scrim(false)
    })
}

/// What is being typed. It lasts as long as the dialog shows one bot.
#[derive(Clone, Copy)]
struct Form {
    name: Signal<String>,
    soul: Signal<String>,
    memory: Signal<String>,
    /// Zero for the daemon default, then one more than the index in `Agent::ALL`.
    agent: Signal<Option<usize>>,
    model: Signal<String>,
    paused: Signal<bool>,
    deleting: Signal<bool>,
    error: Signal<String>,
}

impl Form {
    fn new(cx: &mut Cx, bot: &Bot) -> Self {
        Self {
            name: cx.signal(bot.name.clone()),
            soul: cx.signal(bot.soul.clone()),
            memory: cx.signal(bot.memory.clone()),
            agent: cx.signal(Some(picked(bot.choice.agent))),
            model: cx.signal(bot.choice.model.clone()),
            paused: cx.signal(bot.paused),
            deleting: cx.signal(false),
            error: cx.signal(String::new()),
        }
    }

    fn choice(self, rt: &mut Runtime) -> Choice {
        let at = self.agent.get(rt);
        self.model.with(rt, |model| choice(at, model))
    }

    fn unnamed(self, rt: &mut Runtime) -> bool {
        self.name.with(rt, |name| name.trim().is_empty())
    }

    /// Creates or updates the bot. Only the edited fields are written over
    /// the current record, whose chats may have changed since it was read.
    fn save(self, cx: &mut Cx, app: &App, id: u64) {
        if self.unnamed(cx) {
            return;
        }
        let choice = self.choice(cx);
        if let Err(error) = choice.binding() {
            self.error.set(cx, error.to_string());
            return;
        }
        let name = self.name.with_untracked(cx, |name| name.trim().to_owned());
        let soul = self.soul.with_untracked(cx, String::clone);
        let memory = self.memory.with_untracked(cx, String::clone);
        let mut opened = Ok(());
        let saved = change(cx, app, |controller| {
            let saved = controller.save_bot(Bot {
                name,
                soul,
                memory,
                choice,
                ..current(controller, id)?
            })?;
            if id == 0 {
                opened = controller.open_bot(saved);
            }
            Ok(())
        });
        match saved {
            Err(error) => self.error.set(cx, format!("{error:#}")),
            Ok(()) => {
                if let Err(error) = opened {
                    app.ui.bot_status.set(
                        cx,
                        format!("The bot was created, but its chat did not open: {error:#}"),
                    );
                }
                app.ui.bot_editor.set(cx, None);
            }
        }
    }

    /// Takes effect at once and leaves the unsaved fields alone.
    fn toggle_pause(self, cx: &mut Cx, app: &App, id: u64) {
        let mut paused = false;
        let saved = change(cx, app, |controller| {
            let mut bot = current(controller, id)?;
            bot.paused = !bot.paused;
            paused = bot.paused;
            controller.save_bot(bot).map(drop)
        });
        match saved {
            Err(error) => self.error.set(cx, format!("{error:#}")),
            Ok(()) => {
                self.error.set(cx, String::new());
                self.paused.set(cx, paused);
            }
        }
    }

    fn delete(self, cx: &mut Cx, app: &App, id: u64) {
        match change(cx, app, |controller| controller.delete_bot(id)) {
            Err(error) => self.error.set(cx, format!("{error:#}")),
            Ok(()) => app.ui.bot_editor.set(cx, None),
        }
    }
}

/// Runs a fallible controller action and publishes what it changed.
fn change(
    cx: &mut Cx,
    app: &App,
    action: impl FnOnce(&mut Controller) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let mut outcome = Err(anyhow!("Rexcode is still starting."));
    app.act(cx, |controller| outcome = action(controller));
    outcome
}

/// The stored bot, or an empty one for `id` zero.
fn current(controller: &Controller, id: u64) -> anyhow::Result<Bot> {
    if id == 0 {
        return Ok(Bot::default());
    }
    let found = controller.bots().iter().find(|bot| bot.id == id);
    found.cloned().context("This bot no longer exists.")
}

fn picked(agent: Option<Agent>) -> usize {
    Agent::ALL
        .iter()
        .position(|each| Some(*each) == agent)
        .map_or(0, |at| at + 1)
}

fn takes_model(at: Option<usize>) -> bool {
    matches!(agent_at(at), Some(Agent::Claude | Agent::Codex))
}

fn agent_at(at: Option<usize>) -> Option<Agent> {
    Agent::ALL.get(at?.checked_sub(1)?).copied()
}

/// A model left over from another provider is dropped.
fn choice(at: Option<usize>, model: &str) -> Choice {
    let model = if takes_model(at) { model.trim() } else { "" };
    Choice {
        agent: agent_at(at),
        model: model.to_owned(),
    }
}

fn form(app: App, id: u64) -> impl View {
    component(move |cx| {
        let bot = match app.controller.borrow().as_ref() {
            Some(controller) => current(controller, id),
            None => Err(anyhow!("Rexcode is still starting.")),
        };
        let bot = match bot {
            Ok(bot) => bot,
            Err(error) => return unavailable(app.clone(), error.to_string()).boxed(),
        };
        let form = Form::new(cx, &bot);
        fields(cx, app, form, id, bot.name).boxed()
    })
}

fn unavailable(app: App, reason: String) -> impl View {
    vstack((
        text(reason),
        button("Close")
            .self_end()
            .on_click(move |cx, _| app.ui.bot_editor.set(cx, None)),
    ))
    .items_stretch()
    .w(WIDTH)
    .gap(12.0)
}

fn fields(cx: &mut Cx, app: App, form: Form, id: u64, saved_name: String) -> impl View + use<> {
    let providers = cx.signal(
        std::iter::once("Daemon default")
            .chain(Agent::ALL.map(Agent::name))
            .map(str::to_owned)
            .collect::<Vec<_>>(),
    );
    let look = app.ui.scheme;
    let submit = app.clone();
    vstack((
        text(if id == 0 { "New bot" } else { "Edit bot" })
            .role(Role::Heading)
            .font_semibold(),
        captioned(
            "Name",
            text_field(form.name, "What to call this bot")
                .label("Bot name")
                .w_full()
                .on_submit(move |cx, _| form.save(cx, &submit, id)),
        ),
        hstack((
            captioned("Provider", select(providers, form.agent).label("Provider")),
            captioned(
                "Model",
                text_field(form.model, "Provider default")
                    .label("Model")
                    .w_full()
                    .disabled(bind(move |rt| !takes_model(form.agent.get(rt)))),
            )
            .flex_1()
            .min_w(0.0),
        ))
        .items_start()
        .gap(10.0),
        captioned(
            "SOUL.md",
            text_area(form.soul, "Who this bot is and how it should work")
                .label("SOUL.md instructions")
                .w_full()
                .h(DOCUMENT_HEIGHT)
                .bg(tone(look, |p| p.surface)),
        ),
        captioned(
            "MEMORY.md",
            text_area(form.memory, "What this bot should remember")
                .label("MEMORY.md memory")
                .w_full()
                .h(DOCUMENT_HEIGHT)
                .bg(tone(look, |p| p.surface)),
        ),
        text(bind(move |rt| {
            let invalid = form.choice(rt).binding().err();
            invalid.map_or_else(|| form.error.get(rt), |error| error.to_string())
        }))
        .text_color(tone(look, |p| p.on_warning))
        .bg(tone(look, |p| p.warning))
        .hidden(bind(move |rt| {
            form.choice(rt).binding().is_ok() && form.error.with(rt, String::is_empty)
        })),
        footer(app, form, id, saved_name),
    ))
    .items_stretch()
    .w(WIDTH)
    .gap(12.0)
}

fn captioned(caption: &'static str, control: impl View) -> Element<impl crownui::ext::Kind> {
    vstack((text(caption).font_semibold(), control))
        .items_stretch()
        .gap(4.0)
}

/// The actions, replaced by the question while a deletion is being confirmed.
fn footer(app: App, form: Form, id: u64, saved_name: String) -> impl View {
    component(move |cx| {
        // Set when the question is dismissed, to give the keyboard back.
        let refocus = cx.signal(false);
        keyed(
            move |rt| form.deleting.get(rt),
            move |_, deleting| {
                if deleting {
                    question(app.clone(), form, id, &saved_name, refocus).boxed()
                } else {
                    actions(app.clone(), form, id, refocus).boxed()
                }
            },
        )
        .items_stretch()
    })
}

fn actions(app: App, form: Form, id: u64, refocus: Signal<bool>) -> impl View {
    let look = app.ui.scheme;
    let manage = if id == 0 {
        vstack(()).display_none().boxed()
    } else {
        let pause = app.clone();
        let delete = button("Delete bot")
            .bg(tone(look, |p| p.raised))
            .on_click(move |cx, _| form.deleting.set(cx, true));
        hstack((
            mounted(delete, move |cx: &mut Cx, node: NodeId| {
                if refocus.with_untracked(cx, |wanted| *wanted) {
                    cx.request_focus(node);
                }
            }),
            button(bind(move |rt| {
                if form.paused.get(rt) {
                    "Resume bot".to_owned()
                } else {
                    "Pause bot".to_owned()
                }
            }))
            .bg(tone(look, |p| p.raised))
            .on_click(move |cx, _| form.toggle_pause(cx, &pause, id)),
            text("Paused")
                .text_color(tone(look, |p| p.muted))
                .hidden(bind(move |rt| !form.paused.get(rt))),
        ))
        .items_center()
        .gap(8.0)
        .boxed()
    };
    let close = app.clone();
    hstack((
        manage,
        vstack(()).flex_1(),
        button("Cancel")
            .bg(tone(look, |p| p.raised))
            .on_click(move |cx, _| close.ui.bot_editor.set(cx, None)),
        accented(
            button(if id == 0 {
                "Create bot"
            } else {
                "Save changes"
            }),
            look,
        )
        .disabled(bind(move |rt| {
            form.unnamed(rt) || form.choice(rt).binding().is_err()
        }))
        .on_click(move |cx, _| form.save(cx, &app, id)),
    ))
    .items_center()
    .gap(8.0)
}

fn question(app: App, form: Form, id: u64, name: &str, refocus: Signal<bool>) -> impl View + use<> {
    let look = app.ui.scheme;
    let keep = button("Keep bot")
        .bg(tone(look, |p| p.raised))
        .on_click(move |cx, _| {
            refocus.set(cx, true);
            form.deleting.set(cx, false);
        });
    vstack((
        text(format!(
            "Delete “{name}”? Its instructions and memory are removed. Its chats are kept."
        )),
        hstack((
            // First in reading order, and where the keyboard goes.
            mounted(keep, |cx: &mut Cx, node: NodeId| cx.request_focus(node)),
            accented(button("Confirm delete"), look)
                .on_click(move |cx, _| form.delete(cx, &app, id)),
        ))
        .justify_end()
        .gap(8.0),
    ))
    .items_stretch()
    .gap(8.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_provider_survives_the_picker() {
        for agent in std::iter::once(None).chain(Agent::ALL.map(Some)) {
            assert_eq!(agent_at(Some(picked(agent))), agent);
        }
    }

    #[test]
    fn only_claude_and_codex_keep_a_model() {
        for agent in Agent::ALL {
            let kept = choice(Some(picked(Some(agent))), " some-model ").model;
            let expected = match agent {
                Agent::Claude | Agent::Codex => "some-model",
                Agent::Acp | Agent::Mock => "",
            };
            assert_eq!(kept, expected);
        }
        assert_eq!(choice(Some(0), "some-model"), Choice::default());
    }
}
