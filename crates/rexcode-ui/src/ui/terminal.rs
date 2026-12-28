//! The terminal page. It draws a [`Terminal`] and forwards keys, paste, wheel
//! and size changes to it.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use crownui::ext::WheelDelta;
use crownui::prelude::*;
use rexcode_terminal::Size as Cells;

use super::theme::tone;
use super::theme::typography::{code_font, sized};
use super::{App, accented, set};
use crate::terminal::{Action, Terminal};

const FAST: Duration = Duration::from_millis(30);
const IDLE: Duration = Duration::from_millis(250);
const TEXT_SIZE: f32 = 13.0;
/// The probe that measures one cell of the monospace font.
// Narrow enough to fit the docked panel without wrapping.
const PROBE_COLUMNS: u16 = 20;
const PROBE_ROWS: u16 = 10;
/// Padding around the screen text.
const PADDING: f32 = 8.0;
/// Pixels of touchpad travel per line of scrollback.
const LINE_PIXELS: f32 = 16.0;

#[derive(Clone, PartialEq)]
struct SessionRow {
    id: String,
    label: String,
}

#[derive(Clone)]
struct Page {
    terminal: Rc<RefCell<Terminal>>,
    screen: Signal<String>,
    status: Signal<String>,
    sessions: Signal<Vec<SessionRow>>,
    active: Signal<bool>,
    attached: Signal<bool>,
    opened: Signal<bool>,
}

impl Page {
    fn act<R>(&self, cx: &mut Cx, action: impl FnOnce(&mut Terminal) -> R) -> R {
        let result = action(&mut self.terminal.borrow_mut());
        self.publish(cx);
        result
    }

    fn publish(&self, cx: &mut Cx) {
        let mut terminal = self.terminal.borrow_mut();
        let mut status = terminal.status().to_owned();
        if terminal.scrolled() > 0 {
            status = format!("{status} Scrolled back {} lines.", terminal.scrolled());
        }
        let screen = terminal.text();
        let sessions = terminal
            .sessions()
            .iter()
            .map(|info| SessionRow {
                id: info.id.clone(),
                label: format!(
                    "Reconnect {} — {} in {}{}",
                    info.id,
                    info.command.join(" "),
                    info.cwd.display(),
                    if info.exit.is_some() { " (ended)" } else { "" }
                ),
            })
            .collect();
        let (active, attached) = (terminal.active(), terminal.attached());
        let opened = terminal.session().is_some();
        drop(terminal);
        set(cx, self.attached, attached);
        set(cx, self.screen, screen);
        set(cx, self.status, status);
        set(cx, self.sessions, sessions);
        set(cx, self.active, active);
        set(cx, self.opened, opened);
    }

    /// Collects output while the page is mounted.
    fn pump(self, cx: &mut Cx) {
        let wait = if self.terminal.borrow().busy() {
            FAST
        } else {
            IDLE
        };
        cx.spawn(
            async move { tokio::time::sleep(wait).await },
            move |cx, ()| {
                let changed = self.terminal.borrow_mut().poll();
                if changed {
                    self.publish(cx);
                }
                self.pump(cx);
            },
        );
    }
}

/// The page, also shown by the docked panel. `grab` lets an attached terminal
/// take the keyboard as it appears.
pub(super) fn view(app: App, grab: bool) -> impl View {
    component(move |cx| {
        let scheme = app.ui.scheme;
        let page = Page {
            terminal: Rc::clone(&app.terminal),
            screen: cx.signal(String::new()),
            status: cx.signal(String::new()),
            sessions: cx.signal(Vec::new()),
            active: cx.signal(false),
            attached: cx.signal(false),
            opened: cx.signal(false),
        };
        page.publish(cx);
        page.clone().pump(cx);

        let active = page.active;
        let start =
            accented(button("Start shell"), scheme).disabled(bind(move |rt| active.get(rt)));
        let refresh = {
            let page = page.clone();
            button("Find sessions").on_click(move |cx, _| page.act(cx, Terminal::refresh))
        };
        let detach = {
            let page = page.clone();
            let attached = page.attached;
            button("Detach")
                .disabled(bind(move |rt| !attached.get(rt)))
                .when_disabled(|style| style.opacity(0.45))
                .on_click(move |cx, _| page.act(cx, Terminal::detach))
        };
        let end = {
            let page = page.clone();
            let (attached, opened) = (page.attached, page.opened);
            button("End session")
                .disabled(bind(move |rt| !(attached.get(rt) && opened.get(rt))))
                .when_disabled(|style| style.opacity(0.45))
                .on_click(move |cx, _| page.act(cx, Terminal::end))
        };

        let probe_line = "M".repeat(usize::from(PROBE_COLUMNS));
        let probe = cx.build(
            hstack(
                text(vec![probe_line; usize::from(PROBE_ROWS)].join("\n"))
                    .modifier(code_font())
                    .text_size(sized(TEXT_SIZE)),
            )
            .shrink(0.0),
        );
        let cell = cx.observe_size(probe);

        let status = page.status;
        let shown = page.screen;
        let output = cx.build(
            vstack(
                text(bind(move |rt| shown.get(rt)))
                    .modifier(code_font())
                    .text_size(sized(TEXT_SIZE)),
            )
            .p(PADDING)
            .flex_1()
            .min_h(0.0)
            .min_w(0.0)
            .overflow_hidden()
            .rounded(8.0)
            .bg(tone(scheme, |p| p.sidebar))
            .focusable(true)
            .label("Terminal screen")
            .on_key_down({
                let page = page.clone();
                move |cx, event| {
                    // Keys must reach the program, not move focus or click.
                    let action = page.act(cx, |terminal| {
                        if terminal.attached() {
                            terminal.key(event.key, event.modifiers, event.text.as_deref())
                        } else {
                            Action::Ignore
                        }
                    });
                    if action == Action::Ignore {
                        return;
                    }
                    event.prevent_default();
                    event.stop_propagation();
                    if action == Action::Paste {
                        let page = page.clone();
                        cx.read_clipboard(
                            &["text/plain;charset=utf-8", "text/plain"],
                            move |cx, data| {
                                if let Some(data) = data {
                                    let text = String::from_utf8_lossy(&data.data);
                                    page.act(cx, |terminal| terminal.paste(&text));
                                }
                            },
                        );
                    }
                }
            })
            .on_wheel({
                let page = page.clone();
                // Keeps the fraction of a line between touchpad events.
                let mut travel = 0.0_f32;
                move |cx, event| {
                    travel -= match event.delta {
                        WheelDelta::Lines(delta) => delta.y,
                        WheelDelta::Pixels(delta) => delta.y / LINE_PIXELS,
                    };
                    let lines = travel.trunc();
                    travel -= lines;
                    page.act(cx, |terminal| terminal.scroll(lines as i32));
                    event.prevent_default();
                    event.stop_propagation();
                }
            }),
        );
        let area = cx.observe_size(output);
        let measured = page.clone();
        cx.effect(move |runtime| {
            let (area, probe) = (area.get(runtime), cell.get(runtime));
            // Zero until the first layout.
            if let Some(size) = cells(area.width, area.height, probe.width, probe.height) {
                measured.terminal.borrow_mut().resize(size);
            }
        });

        let start = start.on_click({
            let page = page.clone();
            move |cx, _| {
                page.act(cx, Terminal::start_shell);
                cx.request_focus(output);
            }
        });
        let found = page.sessions;
        let sessions = keyed(move |rt| found.get(rt), {
            let page = page.clone();
            move |_, rows: Vec<SessionRow>| {
                let buttons: Vec<_> = rows
                    .into_iter()
                    .map(|row| {
                        let page = page.clone();
                        button(row.label).justify_start().on_click(move |cx, _| {
                            page.act(cx, |terminal| terminal.attach(&row.id));
                            cx.request_focus(output);
                        })
                    })
                    .collect();
                vstack(buttons).items_stretch().gap(4.0)
            }
        });
        if grab && app.terminal.borrow().attached() {
            cx.request_focus(output);
        }

        vstack((
            hstack((start, refresh, detach, end)).gap(8.0).flex_wrap(),
            text(bind(move |rt| status.get(rt)))
                .text_size(sized(12.0))
                .text_color(tone(scheme, |p| p.muted)),
            sessions.shrink(0.0),
            Built(output),
            // Laid out to be measured, but never seen.
            vstack(Built(probe))
                .items_start()
                .h(0.0)
                .shrink(0.0)
                .hidden(true),
        ))
        .items_stretch()
        .flex_1()
        .min_w(0.0)
        .min_h(0.0)
        .p(12.0)
        .gap(8.0)
    })
}

/// How many cells fit in the screen area, given the probe's size.
fn cells(width: f32, height: f32, probe_width: f32, probe_height: f32) -> Option<Cells> {
    let cell_width = probe_width / f32::from(PROBE_COLUMNS);
    let cell_height = probe_height / f32::from(PROBE_ROWS);
    if cell_width <= 0.0 || cell_height <= 0.0 || width <= 0.0 || height <= 0.0 {
        return None;
    }
    let fit = |length: f32, cell: f32| ((length - 2.0 * PADDING) / cell).clamp(0.0, 1000.0) as u16;
    Cells {
        rows: fit(height, cell_height),
        cols: fit(width, cell_width),
    }
    .validate()
    .ok()
}

/// A view that is already mounted.
struct Built(crownui::ext::NodeId);

impl View for Built {
    fn build(self, _cx: &mut Cx) -> crownui::ext::NodeId {
        self.0
    }
}
