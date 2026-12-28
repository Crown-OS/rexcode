//! What each turn of each chat did, as far as the daemon reports it: the
//! prompt, the reply and the outcome. The protocol has no tool events, so none
//! are shown.
//!
//! The list mounts only the rows in view, and a turn's text is copied only
//! while that turn is open.

use std::collections::HashSet;
use std::time::Duration;

use crownui::prelude::*;
use rexcode_protocol::{CommandId, ConversationId, MessageId, Outcome};

use crate::model::{Author, Conversation, Model, Row};
use crate::ui::theme::tone;
use crate::ui::{App, Look, Signals, set};

const TURNS_PER_CHAT: usize = 50;
const TURNS: usize = 200;
const REPLIES: usize = 4;
const PREVIEW_BYTES: usize = 4000;
const PREVIEW_LINES: usize = 60;
const SUMMARY_CHARS: usize = 80;
/// How often a running turn is read again. Streamed text of a chat that is not
/// shown publishes no signal.
const BEAT: Duration = Duration::from_millis(500);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(in crate::ui) enum TurnKey {
    Message(MessageId),
    Notice(CommandId),
    /// A running turn with nothing in the transcript yet.
    Running(CommandId),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::ui) struct Step {
    label: &'static str,
    body: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::ui) struct Turn {
    chat: ConversationId,
    key: TurnKey,
    title: String,
    summary: String,
    status: &'static str,
    /// Trouble with the chat as a whole, on its newest turn.
    warning: Option<String>,
    /// Empty while the turn is closed.
    steps: Vec<Step>,
}

struct Group<'a> {
    key: TurnKey,
    prompt: Option<&'a str>,
    unsent: bool,
    replies: Vec<&'a str>,
    ends: Vec<&'a Outcome>,
    running: bool,
    succeeded: bool,
}

impl<'a> Group<'a> {
    fn new(key: TurnKey) -> Self {
        Self {
            key,
            prompt: None,
            unsent: false,
            replies: Vec::new(),
            ends: Vec::new(),
            running: false,
            succeeded: false,
        }
    }

    fn status(&self) -> &'static str {
        match self.ends.last() {
            _ if self.running => "Running",
            Some(end) => outcome(end).0,
            None if self.succeeded => "Succeeded",
            None => "Outcome not reported",
        }
    }

    fn summary(&self) -> String {
        let text = self.prompt.or_else(|| self.replies.first().copied());
        let line = text
            .and_then(|text| text.lines().find(|line| !line.trim().is_empty()))
            .unwrap_or("Turn without text")
            .trim();
        match line.char_indices().nth(SUMMARY_CHARS) {
            Some((end, _)) => format!("{}…", &line[..end]),
            None => line.to_owned(),
        }
    }

    fn steps(&self) -> Vec<Step> {
        let step = |label, body| Step { label, body };
        let mut steps = Vec::new();
        if let Some(prompt) = self.prompt {
            let label = if self.unsent {
                "Prompt not sent"
            } else {
                "Prompt"
            };
            steps.push(step(label, head(prompt)));
        }
        let skipped = self.replies.len().saturating_sub(REPLIES);
        if skipped > 0 {
            steps.push(step("Earlier replies not shown", skipped.to_string()));
        }
        for reply in &self.replies[skipped..] {
            steps.push(step("Reply", tail(reply)));
        }
        for end in &self.ends {
            let (label, detail) = outcome(end);
            steps.push(step(label, head(&detail)));
        }
        if self.running || self.ends.is_empty() {
            steps.push(step(self.status(), String::new()));
        }
        steps
    }
}

fn outcome(outcome: &Outcome) -> (&'static str, String) {
    match outcome {
        Outcome::Succeeded => ("Succeeded", String::new()),
        Outcome::Failed(failure) => ("Failed", format!("{}: {}", failure.code, failure.message)),
        Outcome::Cancelled => ("Cancelled", String::new()),
        Outcome::Unresolved { reason } => ("Unresolved", reason.clone()),
    }
}

/// The start of `text`, within the preview bounds.
fn head(text: &str) -> String {
    let mut end = text
        .match_indices('\n')
        .nth(PREVIEW_LINES - 1)
        .map_or(text.len(), |(at, _)| at)
        .min(PREVIEW_BYTES);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    if end == text.len() {
        text.to_owned()
    } else {
        format!("{}\n… rest trimmed", &text[..end])
    }
}

/// The end of `text`, within the preview bounds.
fn tail(text: &str) -> String {
    let mut start = text
        .rmatch_indices('\n')
        .nth(PREVIEW_LINES - 1)
        .map_or(0, |(at, _)| at + 1)
        .max(text.len().saturating_sub(PREVIEW_BYTES));
    while !text.is_char_boundary(start) {
        start += 1;
    }
    if start == 0 {
        text.to_owned()
    } else {
        format!("… earlier output trimmed\n{}", &text[start..])
    }
}

/// Splits a transcript into turns, oldest first. `last_reply` is the command
/// the final message answers, and `succeeded` whether that command did.
fn group<'a>(
    rows: &[Row<'a>],
    running: Option<CommandId>,
    last_reply: Option<CommandId>,
    succeeded: bool,
) -> Vec<Group<'a>> {
    let mut groups: Vec<Group<'a>> = Vec::new();
    for row in rows {
        match *row {
            Row::Message {
                id,
                author: Author::User,
                text,
            } => {
                let mut next = Group::new(TurnKey::Message(id));
                next.prompt = Some(text);
                groups.push(next);
            }
            Row::Message { id, text, .. } => {
                // A rejected prompt never has a reply.
                match groups.iter_mut().rfind(|group| !group.unsent) {
                    Some(group) => group.replies.push(text),
                    None => {
                        let mut next = Group::new(TurnKey::Message(id));
                        next.replies.push(text);
                        groups.push(next);
                    }
                }
            }
            Row::Notice {
                command,
                outcome,
                unsent,
            } => match groups.last_mut() {
                Some(group) if unsent.is_none() => group.ends.push(outcome),
                _ => {
                    let mut next = Group::new(TurnKey::Notice(command));
                    next.prompt = unsent;
                    next.unsent = unsent.is_some();
                    next.ends.push(outcome);
                    groups.push(next);
                }
            },
        }
    }
    if succeeded && let Some(group) = groups.iter_mut().rfind(|group| !group.unsent) {
        group.succeeded = true;
    }
    if let Some(command) = running {
        let current =
            groups
                .iter_mut()
                .rfind(|group| !group.unsent)
                .filter(|group| match last_reply {
                    Some(answered) => answered == command,
                    None => group.ends.is_empty(),
                });
        match current {
            Some(group) => group.running = true,
            None => {
                let mut next = Group::new(TurnKey::Running(command));
                next.running = true;
                groups.push(next);
            }
        }
    }
    groups
}

fn warning(chat: &Conversation) -> Option<String> {
    if let Some(error) = chat.submission_error() {
        Some(format!("A command is not confirmed: {}", head(error)))
    } else {
        chat.sync_error()
            .map(|error| format!("History may be out of date: {}", head(error)))
    }
}

/// The turns of one chat, newest first.
pub(in crate::ui) fn turns(
    model: &Model,
    id: ConversationId,
    title: &str,
    limit: usize,
    open: impl Fn(TurnKey) -> bool,
) -> Vec<Turn> {
    let Some(chat) = model.conversation(id) else {
        return Vec::new();
    };
    let last_reply = chat.tail().and_then(|message| message.reply_to);
    let succeeded =
        last_reply.is_some_and(|command| chat.turn_outcome(command) == Some(&Outcome::Succeeded));
    let groups = group(&chat.rows(), chat.running_turn(), last_reply, succeeded);
    let mut warning = warning(chat);
    groups
        .iter()
        .rev()
        .take(limit)
        .map(|group| Turn {
            chat: id,
            key: group.key,
            title: title.to_owned(),
            summary: group.summary(),
            status: group.status(),
            warning: warning.take(),
            steps: if open(group.key) {
                group.steps()
            } else {
                Vec::new()
            },
        })
        .collect()
}

/// A signal of turns that stays current while the calling component is mounted.
pub(in crate::ui) fn follow(
    cx: &mut Cx,
    app: App,
    read: impl Fn(&mut Runtime, &Model) -> Vec<Turn> + 'static,
) -> Signal<Vec<Turn>> {
    let ui = app.ui;
    let shown = cx.signal(Vec::new());
    let beats = cx.signal(0_u32);
    cx.effect(move |rt| {
        beats.get(rt);
        ui.chats.with(rt, |_| ());
        ui.running.with(rt, |_| ());
        ui.entries.with(rt, |_| ());
        ui.history_version.get(rt);
        ui.chrome.with(rt, |_| ());
        // Busy only mid-update, after which a signal or a beat brings us back.
        if let Ok(controller) = app.controller.try_borrow()
            && let Some(controller) = controller.as_ref()
        {
            let next = read(rt, controller.model());
            set(rt, shown, next);
        }
    });
    beat(cx, ui, beats);
    shown
}

fn beat(cx: &mut Cx, ui: Signals, beats: Signal<u32>) {
    cx.spawn(async { tokio::time::sleep(BEAT).await }, move |cx, ()| {
        if ui.running.with_untracked(cx, |rows| !rows.is_empty()) {
            beats.update(cx, |count| *count = count.wrapping_add(1));
        }
        beat(cx, ui, beats);
    });
}

pub(super) fn view(app: App) -> impl View {
    component(move |cx| {
        let ui = app.ui;
        let open = cx.signal(HashSet::<(ConversationId, TurnKey)>::new());
        let shown = follow(cx, app.clone(), move |rt, model| {
            let chats: Vec<_> = ui.chats.with(rt, |chats| {
                chats
                    .iter()
                    .map(|chat| (chat.id, chat.title.clone()))
                    .collect()
            });
            open.with(rt, |open| {
                let mut all = Vec::new();
                for (id, title) in chats {
                    let limit = TURNS_PER_CHAT.min(TURNS - all.len());
                    all.extend(turns(model, id, &title, limit, |key| {
                        open.contains(&(id, key))
                    }));
                }
                all
            })
        });
        let list = variable_list(shown, turn_key, 72.0, move |_, item| {
            card(app.clone(), item, open)
        })
        .flex_1()
        .min_h(0.0);
        vstack((
            text(format!(
                "Newest {TURNS_PER_CHAT} turns of each chat, {TURNS} in all. \
                 Tool calls, command output and diffs are not reported."
            ))
            .text_size(12.0)
            .text_color(tone(ui.scheme, |p| p.muted)),
            show(
                bind(move |rt| shown.with(rt, Vec::is_empty)),
                move || text("No turns loaded yet").text_color(tone(ui.scheme, |p| p.muted)),
                || vstack(()).display_none(),
            ),
            list,
        ))
        .items_stretch()
        .gap(8.0)
        .flex_1()
        .min_h(0.0)
    })
}

fn turn_key(turn: &Turn) -> (ConversationId, TurnKey) {
    (turn.chat, turn.key)
}

fn card(
    app: App,
    item: Signal<Turn>,
    open: Signal<HashSet<(ConversationId, TurnKey)>>,
) -> impl View {
    let ui = app.ui;
    let expanded = move |rt: &mut Runtime| {
        let key = item.with(rt, turn_key);
        open.with(rt, |open| open.contains(&key))
    };
    let toggle = button(bind(move |rt| {
        let mark = if expanded(rt) { "▾" } else { "▸" };
        item.with(rt, |turn| format!("{mark} {}", turn.summary))
    }))
    .label(bind(move |rt| {
        let verb = if expanded(rt) { "Hide" } else { "Show" };
        item.with(rt, |turn| {
            format!("{verb} turn in {}: {}", turn.title, turn.summary)
        })
    }))
    .justify_start()
    .truncate()
    .flex_1()
    .min_w(0.0)
    .bg(tone(ui.scheme, |p| p.surface))
    .on_click(move |cx, _| {
        let key = item.with_untracked(cx, turn_key);
        open.update(cx, |open| {
            if !open.remove(&key) {
                open.insert(key);
            }
        });
    });
    let jump = button("Open chat")
        .label(bind(move |rt| {
            item.with(rt, |turn| format!("Open chat {}", turn.title))
        }))
        .bg(tone(ui.scheme, |p| p.raised))
        .shrink(0.0)
        .on_click(move |cx, _| {
            let id = item.with_untracked(cx, |turn| turn.chat);
            app.act(cx, |controller| controller.open(id));
        });
    vstack(
        vstack((
            hstack((toggle, jump)).items_center().gap(8.0),
            text(bind(move |rt| {
                item.with(rt, |turn| format!("{} · {}", turn.title, turn.status))
            }))
            .text_size(11.0)
            .text_color(tone(ui.scheme, |p| p.muted)),
            keyed(
                move |rt| item.with(rt, |turn| turn.warning.clone()),
                move |_, warning| match warning {
                    Some(warning) => text(warning).text_size(12.0).boxed(),
                    None => vstack(()).display_none().boxed(),
                },
            ),
            timeline(ui.scheme, item),
        ))
        .items_stretch()
        .p(10.0)
        .gap(4.0)
        .rounded(10.0)
        .border(1.0)
        .border_color(tone(ui.scheme, |p| p.border))
        .bg(tone(ui.scheme, |p| p.surface)),
    )
    .items_stretch()
    .pb(8.0)
}

/// The steps of an open turn. Streaming changes only their text.
fn timeline(scheme: Signal<Look>, item: Signal<Turn>) -> impl View {
    keyed(
        move |rt| item.with(rt, |turn| turn.steps.len()),
        move |_, count| {
            let steps: Vec<_> = (0..count).map(|at| step(scheme, item, at)).collect();
            vstack(steps).items_stretch().gap(8.0).boxed()
        },
    )
    .flex_col()
    .items_stretch()
}

fn step(scheme: Signal<Look>, item: Signal<Turn>, at: usize) -> impl View {
    let read = move |rt: &mut Runtime, field: fn(&Step) -> String| {
        item.with(rt, |turn| turn.steps.get(at).map(field).unwrap_or_default())
    };
    vstack((
        text(bind(move |rt| read(rt, |step| step.label.to_owned())))
            .text_size(11.0)
            .font_semibold()
            .text_color(tone(scheme, |p| p.muted)),
        text(bind(move |rt| read(rt, |step| step.body.clone()))).leading(1.4),
    ))
    .items_stretch()
    .gap(2.0)
}

/// The newest turn of one chat, opened, for the running tray.
pub(in crate::ui) fn current(app: App, id: ConversationId) -> impl View {
    component(move |cx| {
        let scheme = app.ui.scheme;
        let shown = follow(cx, app, move |_, model| turns(model, id, "", 1, |_| true));
        for_each(shown, turn_key, move |_, item| timeline(scheme, item))
            .flex_col()
            .items_stretch()
    })
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU128;

    use rexcode_protocol::Failure;

    use super::*;

    fn command(n: u128) -> CommandId {
        CommandId::new(NonZeroU128::new(n).unwrap_or(NonZeroU128::MIN))
    }

    fn message(n: u128, author: Author, text: &str) -> Row<'_> {
        Row::Message {
            id: MessageId::new(NonZeroU128::new(n).unwrap_or(NonZeroU128::MIN)),
            author,
            text,
        }
    }

    #[test]
    fn outcomes_stay_with_their_turns() {
        let failed = Outcome::Failed(Failure {
            code: "exit".into(),
            message: "it broke".into(),
        });
        let cancelled = Outcome::Cancelled;
        let rows = [
            message(1, Author::User, "one"),
            message(2, Author::Assistant, "partial"),
            Row::Notice {
                command: command(1),
                outcome: &failed,
                unsent: None,
            },
            Row::Notice {
                command: command(2),
                outcome: &cancelled,
                unsent: Some("never sent"),
            },
            message(3, Author::User, "two"),
            message(4, Author::Assistant, "done"),
        ];
        let groups = group(&rows, None, Some(command(3)), true);
        let statuses: Vec<_> = groups.iter().map(Group::status).collect();
        assert_eq!(statuses, ["Failed", "Cancelled", "Succeeded"]);
        let labels: Vec<_> = groups[0].steps().iter().map(|s| s.label).collect();
        assert_eq!(labels, ["Prompt", "Reply", "Failed"]);
        assert_eq!(groups[0].steps()[2].body, "exit: it broke");
        assert_eq!(groups[1].steps()[0].label, "Prompt not sent");
    }

    #[test]
    fn a_running_turn_does_not_take_over_an_earlier_reply() {
        let rows = [
            message(1, Author::User, "one"),
            message(2, Author::Assistant, "done"),
        ];
        let same = group(&rows, Some(command(1)), Some(command(1)), false);
        assert_eq!(same.len(), 1);
        assert_eq!(same[0].status(), "Running");

        let later = group(&rows, Some(command(2)), Some(command(1)), true);
        let statuses: Vec<_> = later.iter().map(Group::status).collect();
        assert_eq!(statuses, ["Succeeded", "Running"]);
        assert_eq!(later[1].key, TurnKey::Running(command(2)));
    }

    #[test]
    fn an_unreported_outcome_is_not_called_success() {
        let rows = [message(1, Author::User, "one")];
        let groups = group(&rows, None, None, false);
        assert_eq!(groups[0].status(), "Outcome not reported");
    }

    #[test]
    fn previews_are_bounded_at_character_boundaries() {
        let lines: String = (1..=100).map(|n| format!("line {n}\n")).collect();
        assert!(head(&lines).starts_with("line 1\n"));
        assert!(!head(&lines).contains("line 61"));
        assert!(tail(&lines).ends_with("line 100\n"));
        assert!(!tail(&lines).contains("line 40\n"));

        let wide = "é".repeat(PREVIEW_BYTES);
        assert!(head(&wide).len() < PREVIEW_BYTES + 32);
        assert!(tail(&wide).len() < PREVIEW_BYTES + 32);
        assert_eq!(head("short"), "short");
        assert_eq!(tail("short"), "short");
    }
}
