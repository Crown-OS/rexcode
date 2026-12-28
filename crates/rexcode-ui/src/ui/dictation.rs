//! The composer's microphone. A press records; finishing appends the transcript
//! to the draft it was started on. Nothing is ever sent.
//!
//! A session is dropped, which cancels it, when the button is unmounted, the
//! chat is switched or the draft changes, so a late result never lands.

mod worker;

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use crownui::kit::{icon_colored, icons};
use crownui::prelude::*;
use rexcode_protocol::ConversationId;

use super::App;
use super::theme::tone;
use super::theme::typography::sized;

/// How often the worker is asked for news.
const POLL: Duration = Duration::from_millis(40);
const HIT: f32 = 28.0;
const BARS: usize = 12;
const BAR_WIDTH: f32 = 3.0;
const BAR_GAP: f32 = 3.0;
const BAR_MIN: f32 = 3.0;
const BAR_MAX: f32 = 16.0;

/// The latest levels, newest last.
type Levels = [f32; BARS];

#[derive(Clone, PartialEq)]
enum Phase {
    Idle,
    Starting,
    Listening,
    Finalizing,
    Failed(String),
}

struct Run {
    session: worker::Session,
    /// The draft the transcript belongs to.
    draft: String,
    /// Tells this run's poll from one left over by an earlier run.
    number: u64,
}

#[derive(Clone)]
struct Dictation {
    app: App,
    draft: Signal<String>,
    generation: Signal<u64>,
    /// None for the draft of a chat that does not exist yet.
    id: Option<ConversationId>,
    phase: Signal<Phase>,
    levels: Signal<Levels>,
    run: Rc<RefCell<Option<Run>>>,
    started: Store<u64>,
}

impl Dictation {
    /// Whether the chat this button belongs to is still the selected one.
    fn shown(&self) -> bool {
        self.app.controller.try_borrow().is_ok_and(|controller| {
            controller
                .as_ref()
                .is_some_and(|c| c.model().selected() == self.id)
        })
    }

    /// Drops the session, if any, and shows `phase`.
    fn end(&self, cx: &mut Runtime, phase: Phase) {
        let run = self.run.borrow_mut().take();
        drop(run);
        super::set(cx, self.phase, phase);
    }

    fn start(&self, cx: &mut Cx) {
        if self.run.borrow().is_some() || !self.shown() {
            return;
        }
        match worker::Session::start() {
            Ok(session) => {
                let number = self.started.with(cx, |n| *n).wrapping_add(1);
                self.started.update(cx, |n| *n = number);
                *self.run.borrow_mut() = Some(Run {
                    session,
                    draft: self.draft.with_untracked(cx, String::clone),
                    number,
                });
                self.levels.set(cx, [0.0; BARS]);
                self.phase.set(cx, Phase::Starting);
            }
            Err(error) => self.phase.set(cx, Phase::Failed(error)),
        }
    }

    fn finish(&self, cx: &mut Cx) {
        if let Some(run) = self.run.borrow_mut().as_mut() {
            run.session.finish();
            self.phase.set(cx, Phase::Finalizing);
        }
    }

    fn wait(self, cx: &mut Cx, number: u64) {
        cx.spawn(async { tokio::time::sleep(POLL).await }, move |cx, ()| {
            if self.poll(cx, number) {
                self.wait(cx, number);
            }
        });
    }

    /// Handles what has arrived. False once run `number` is over.
    fn poll(&self, cx: &mut Cx, number: u64) -> bool {
        loop {
            let event = match self.run.borrow_mut().as_mut() {
                Some(run) if run.number == number => run.session.poll(),
                _ => return false,
            };
            if !self.shown() {
                self.end(cx, Phase::Idle);
                return false;
            }
            match event {
                None => return true,
                Some(worker::Event::Listening) => {
                    // A late notice must not undo a press on finish.
                    if self.phase.with_untracked(cx, |p| *p == Phase::Starting) {
                        self.phase.set(cx, Phase::Listening);
                    }
                }
                Some(worker::Event::Level(level)) => {
                    self.levels.update(cx, |levels| push(levels, level));
                }
                Some(worker::Event::Finalizing) => self.phase.set(cx, Phase::Finalizing),
                Some(worker::Event::Done(result)) => {
                    self.done(cx, result);
                    return false;
                }
            }
        }
    }

    fn done(&self, cx: &mut Cx, result: Result<String, String>) {
        let Some(run) = self.run.borrow_mut().take() else {
            return;
        };
        let text = match result {
            Ok(text) => text,
            Err(error) => return self.phase.set(cx, Phase::Failed(error)),
        };
        self.phase.set(cx, Phase::Idle);
        let unchanged = self.draft.with_untracked(cx, |draft| *draft == run.draft);
        let Some(next) = append(&run.draft, &text).filter(|_| unchanged && self.shown()) else {
            return;
        };
        if self.id.is_some() {
            if let Some(controller) = self.app.controller.borrow_mut().as_mut() {
                controller.set_draft(next);
            }
            self.app.publish(cx);
        } else {
            self.draft.set(cx, next);
        }
        // Built again, the text area has its caret at the end.
        self.generation.update(cx, |g| *g = g.wrapping_add(1));
    }
}

/// `draft` with `transcript` after it, or `None` if nothing was said.
fn append(draft: &str, transcript: &str) -> Option<String> {
    let said = transcript.trim();
    if said.is_empty() {
        return None;
    }
    let space = !draft.is_empty() && !draft.ends_with(char::is_whitespace);
    let gap = if space { " " } else { "" };
    Some([draft, gap, said].concat())
}

fn push(levels: &mut Levels, level: f32) {
    levels.rotate_left(1);
    levels[BARS - 1] = if level.is_finite() {
        level.clamp(0.0, 1.0)
    } else {
        0.0
    };
}

fn bar_height(level: f32) -> f32 {
    BAR_MIN.max((0.08 + 0.92 * level) * BAR_MAX)
}

/// The microphone button for the draft of chat `id`, or of the new chat.
pub(super) fn button(
    app: App,
    draft: Signal<String>,
    generation: Signal<u64>,
    id: Option<ConversationId>,
) -> impl View {
    component(move |cx| {
        let state = Dictation {
            app,
            draft,
            generation,
            id,
            phase: cx.signal(Phase::Idle),
            levels: cx.signal([0.0; BARS]),
            run: Rc::default(),
            started: cx.store(0),
        };
        let run = Rc::clone(&state.run);
        cx.on_cleanup(move |_| {
            run.borrow_mut().take();
        });
        let watching = state.clone();
        cx.effect(move |rt| {
            let changed = watching.draft.with(rt, |draft| {
                let run = watching.run.borrow();
                run.as_ref().is_some_and(|run| run.draft != *draft)
            });
            if changed {
                watching.end(rt, Phase::Idle);
            }
        });
        // Polls belong to this component, not to a button that a phase replaces.
        let scope = cx.current_scope();
        let starting = state.clone();
        let begin = move |cx: &mut Cx| {
            let caller = cx.set_current_scope(scope);
            starting.start(cx);
            let number = starting.run.borrow().as_ref().map(|run| run.number);
            if let Some(number) = number {
                starting.clone().wait(cx, number);
            }
            cx.set_current_scope(caller);
        };
        let phase = state.phase;
        let active = cx.memo(move |rt| {
            phase.with(rt, |p| {
                matches!(p, Phase::Starting | Phase::Listening | Phase::Finalizing)
            })
        });
        let failure = cx.memo(move |rt| {
            phase.with(rt, |p| match p {
                Phase::Failed(error) => error.clone(),
                _ => String::new(),
            })
        });
        keyed(
            move |rt| active.get(rt),
            move |_, active| {
                if active {
                    recording(state.clone()).boxed()
                } else {
                    idle(state.app.ui.scheme, failure, begin.clone()).boxed()
                }
            },
        )
        .shrink(1.0)
        .min_w(0.0)
    })
}

/// A round 28px button showing `glyph`.
fn round(glyph: &'static str, label: &'static str) -> Element<impl crownui::ext::Kind + use<>> {
    hstack(icon_colored(glyph, 1.8, |t| t.text.icon_muted).size(16.0))
        .role(Role::Button)
        .label(label)
        .focusable(true)
        .items_center()
        .justify_center()
        .size(HIT)
        .shrink(0.0)
        .rounded(HIT / 2.0)
}

fn idle(
    scheme: Signal<super::Look>,
    failure: Memo<String>,
    begin: impl Fn(&mut Cx) + 'static,
) -> impl View {
    hstack((
        text(bind(move |rt| failure.get(rt)))
            .text_size(sized(12.0))
            .text_color(tone(scheme, |p| p.tertiary))
            .truncate()
            .max_w(220.0)
            .min_w(0.0),
        round(icons::MIC, "Dictate").on_click(move |cx, event| {
            event.stop_propagation();
            begin(cx);
        }),
    ))
    .items_center()
    .gap(6.0)
    .min_w(0.0)
}

fn recording(state: Dictation) -> impl View {
    let finish = state.clone();
    let (phase, scheme) = (state.phase, state.app.ui.scheme);
    hstack((
        round(icons::X, "Cancel dictation").on_click(move |cx, event| {
            event.stop_propagation();
            state.end(cx, Phase::Idle);
        }),
        wave(finish.levels, phase, scheme),
        round(icons::CHECK, "Finish dictation")
            .disabled(bind(move |rt| phase.with(rt, |p| *p == Phase::Finalizing)))
            .when_disabled(|style| style.opacity(0.45))
            .on_click(move |cx, event| {
                event.stop_propagation();
                finish.finish(cx);
            }),
    ))
    .items_center()
    .gap(4.0)
}

/// One bar per level. Only the baseline shows until the microphone listens.
fn wave(levels: Signal<Levels>, phase: Signal<Phase>, scheme: Signal<super::Look>) -> impl View {
    let bar = move |i: usize| {
        vstack(())
            .w(BAR_WIDTH)
            .h(bind(move |rt| {
                if phase.with(rt, |p| *p == Phase::Starting) {
                    BAR_MIN
                } else {
                    bar_height(levels.with(rt, |levels| levels[i]))
                }
            }))
            .rounded(BAR_WIDTH / 2.0)
            .bg(tone(scheme, |p| p.tertiary))
    };
    hstack((0..BARS).map(bar).collect::<Vec<_>>())
        .label("Voice level")
        .items_center()
        .h(HIT)
        .gap(BAR_GAP)
        .shrink(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_transcript_is_appended_without_losing_typed_text() {
        assert_eq!(append("", " hello \n"), Some("hello".into()));
        assert_eq!(append("fix", "this"), Some("fix this".into()));
        assert_eq!(append("fix\n", "this"), Some("fix\nthis".into()));
        assert_eq!(append("kept", " \n"), None);
    }

    #[test]
    fn the_newest_level_is_at_the_trailing_edge() {
        let mut levels = [0.0; BARS];
        push(&mut levels, 2.0);
        push(&mut levels, 0.5);
        assert_eq!(levels[BARS - 2..], [1.0, 0.5]);
        push(&mut levels, f32::NAN);
        assert_eq!(levels[BARS - 1], 0.0);
        assert_eq!(bar_height(0.0), BAR_MIN);
        assert_eq!(bar_height(1.0), BAR_MAX);
        assert!((bar_height(0.5) - 8.64).abs() < 0.01);
        assert_eq!(BAR_WIDTH + BAR_GAP, 6.0);
    }
}
