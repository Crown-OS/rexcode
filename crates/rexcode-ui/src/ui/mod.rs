//! The CrownUI views. They show a [`Snapshot`] and forward actions to the
//! [`Controller`].

mod access;
pub mod ages;
mod bots;
mod chart;
mod chat_filter;
mod chats;
mod dashboard;
mod date_picker;
mod dictation;
mod file_links;
pub(crate) mod files;
mod history;
mod markdown;
mod math;
pub mod mcp;
mod mermaid;
mod palette;
mod private;
mod project_rail;
pub mod projects;
mod provider_mark;
mod queue;
mod running;
mod shortcuts;
mod sidebar_activity;
mod sidebar_empty;
mod sidebar_layout;
mod sidebar_sort;
mod splits;
mod table;
mod terminal;
mod terminal_dock;
mod theme;
pub mod toasts;
mod web_links;
mod welcome;
mod workspace;

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::time::Duration;

use crownui::ext::Kind;
use crownui::kit::{Theme, provide_theme, title_bar_spacer, window_controls};
use crownui::prelude::*;
use rexcode_protocol::ConversationId;

use self::theme::controls::{self, Settings};
pub use self::theme::preferences::{Accent, Appearance, Preferences, Store, TextSize, TextWeight};
use self::theme::typography::{self, sized};
use self::theme::{Look, tone};
use crate::Controller;
use crate::files::FileRow;
use crate::model::Screen;
use crate::present::{ChatItem, Chrome, Entry, Snapshot, TaskCard};

/// How often daemon updates are collected.
const TICK: Duration = Duration::from_millis(100);
/// Ticks between reads of the run file.
const DASHBOARD_TICKS: u32 = 20;
/// Ticks between refreshes of the sidebar ages while nothing arrives.
const AGE_TICKS: u32 = 10;

#[derive(Clone, Copy)]
struct Signals {
    workspace: bool,
    more: Signal<bool>,
    naming: Signal<bool>,
    first_prompt: Signal<String>,
    /// Color scheme, accent and text weight.
    scheme: Signal<Look>,
    chrome: Signal<Chrome>,
    elapsed: Signal<Option<u64>>,
    chats: Signal<Vec<ChatItem>>,
    bots: Signal<Vec<crate::bots::Bot>>,
    bot_editor: Signal<Option<u64>>,
    bot_status: Signal<String>,
    bot_list: Signal<bool>,
    bots_revision: Signal<u64>,
    composer_limit: Signal<f32>,
    archived: Signal<BTreeSet<ConversationId>>,
    ages: Signal<BTreeMap<ConversationId, ages::Age>>,
    entries: Signal<Vec<Entry>>,
    history_version: Signal<u64>,
    transcript_version: splits::Version,
    tasks: Signal<Vec<TaskCard>>,
    running: Signal<Vec<running::RunningChat>>,
    running_open: Signal<bool>,
    /// The chats shown beside the selected one.
    panes: splits::Panes,
    /// The sidebar chats that have a Ctrl+digit.
    jumps: sidebar_activity::Jumps,
    /// What the navigation shortcuts move through.
    keys: shortcuts::Keys,
    /// The terminal panel beside the chats.
    dock: terminal_dock::Dock,
    /// The order of the sidebar chats.
    sort: Signal<sidebar_sort::Sort>,
    /// The empty projects in the sidebar.
    folds: sidebar_empty::Folds,
    /// The composer text of the selected chat.
    draft: Signal<String>,
    new_title: Signal<String>,
    files: Signal<Vec<FileRow>>,
    file_text: Signal<String>,
    close_prompt: Signal<bool>,
    /// The versions of the two signals above, to copy them only when changed.
    files_version: Signal<u64>,
    file_text_version: Signal<u64>,
}

#[derive(Clone)]
struct App {
    settings: Rc<Settings>,
    controller: Rc<RefCell<Option<Controller>>>,
    ui: Signals,
    /// Where each chat's transcript was left.
    scroll: chats::scroll::Positions,
    /// The chat tabs kept across restarts.
    saved_tabs: history::SavedTabs,
    toasts: toasts::Hook,
    /// When each chat was last seen to change.
    ages: ages::Tracker,
    /// In-memory review notes for each local workspace.
    notes: files::annotation::Projects,
    /// The file lists put away, by chat.
    mentions: chats::file_mentions::Memory,
    /// The terminal page's session, kept while other screens show.
    terminal: Rc<RefCell<crate::terminal::Terminal>>,
    /// Where the MCP server list is kept.
    mcp: Rc<mcp::State>,
}

fn set<T: PartialEq + 'static>(runtime: &mut Runtime, signal: Signal<T>, value: T) {
    if signal.with_untracked(runtime, |current| *current != value) {
        signal.set(runtime, value);
    }
}

impl App {
    fn act(&self, cx: &mut Cx, action: impl FnOnce(&mut Controller)) {
        // Navigation from the sidebar must reveal its destination even if a
        // terminal covered it. Terminal input uses its own session controller.
        set(cx, self.ui.dock.expanded, false);
        if let Some(controller) = self.controller.borrow_mut().as_mut() {
            action(controller);
        }
        self.publish(cx);
    }

    fn publish(&self, cx: &mut Cx) {
        let snapshot = self.controller.borrow().as_ref().map(Snapshot::controls);
        let Some(snapshot) = snapshot else {
            return;
        };
        if !snapshot.chrome.files.dirty && !snapshot.chrome.files.saving {
            set(cx, self.ui.close_prompt, false);
        }
        if let Some(controller) = self.controller.borrow().as_ref() {
            // Never compare document bodies or chat lists on a transcript tick.
            if self.ui.bots_revision.with_untracked(cx, |v| *v) != controller.bots_revision {
                let was_empty = self.ui.bots.with_untracked(cx, Vec::is_empty);
                self.ui.bots_revision.set(cx, controller.bots_revision);
                self.ui.bots.set(cx, controller.bots().to_vec());
                if was_empty || controller.bots().is_empty() {
                    set(cx, self.ui.bot_list, !controller.bots().is_empty());
                }
            }
            self.update_elapsed(cx, controller);
            self.ages.update(cx, self.ui.ages, controller);
            if self
                .ui
                .archived
                .with_untracked(cx, |shown| shown != controller.archived())
            {
                self.ui.archived.set(cx, controller.archived().clone());
            }
            let working = running::collect(controller.model(), &snapshot.chats);
            set(cx, self.ui.running, working);
            splits::publish(cx, self.ui.panes, controller.model());
            let model = controller.model();
            let selected = model
                .selected()
                .and_then(|id| Some((id, model.conversation(id)?)));
            if splits::refresh(cx, self.ui.entries, self.ui.transcript_version, selected) {
                self.ui
                    .history_version
                    .update(cx, |v| *v = v.wrapping_add(1));
            }
            self.saved_tabs.save_panes(model.selected(), model.beside());
            self.toasts.observe(cx, controller);
            self.ui.folds.sync(cx, controller);
        }
        self.publish_files(cx);
        set(cx, self.ui.draft, snapshot.draft);
        set(cx, self.ui.chats, snapshot.chats);
        set(cx, self.ui.tasks, snapshot.tasks);
        set(cx, self.ui.chrome, snapshot.chrome);
    }

    // Update only the timer label. A clock tick must never rebuild history.
    fn update_elapsed(&self, cx: &mut Cx, controller: &Controller) {
        let model = controller.model();
        let seconds = model
            .selected()
            .and_then(|id| model.conversation(id))
            .and_then(crate::model::Conversation::running_seconds);
        set(cx, self.ui.elapsed, seconds);
    }

    fn publish_files(&self, cx: &mut Cx) {
        let ui = self.ui;
        let shown_rows = ui.files_version.get(cx);
        let shown_text = ui.file_text_version.get(cx);
        let (rows, text) = {
            let controller = self.controller.borrow();
            let Some(files) = controller.as_ref().map(Controller::files) else {
                return;
            };
            (
                (files.rows_version() != shown_rows)
                    .then(|| (files.rows_version(), files.rows().to_vec())),
                (files.text_version() != shown_text)
                    .then(|| (files.text_version(), files.text().to_owned())),
            )
        };
        if let Some((version, rows)) = rows {
            ui.files.set(cx, rows);
            ui.files_version.set(cx, version);
        }
        if let Some((version, text)) = text {
            ui.file_text.set(cx, text);
            ui.file_text_version.set(cx, version);
        }
    }
}

/// The root view. `connect` runs on the first timer tick rather than during
/// the build, because it starts a thread and CrownUI requires that none exist
/// before its event loop runs.
pub fn root<F>(connect: F) -> impl View
where
    F: FnOnce() -> anyhow::Result<Controller> + 'static,
{
    workspace_with_preferences(connect, Store::from_environment())
}

/// The project workspace with an explicit preferences store.
pub fn workspace_with_preferences<F>(connect: F, store: Store) -> impl View
where
    F: FnOnce() -> anyhow::Result<Controller> + 'static,
{
    build_root(connect, store, true)
}

/// Classic dashboard and full navigation, with an explicit preferences store.
pub fn root_with_preferences<F>(connect: F, store: Store) -> impl View
where
    F: FnOnce() -> anyhow::Result<Controller> + 'static,
{
    build_root(connect, store, false)
}

fn build_root<F>(connect: F, store: Store, workspace: bool) -> impl View
where
    F: FnOnce() -> anyhow::Result<Controller> + 'static,
{
    component(move |cx| {
        let dock_path = store.sibling(terminal_dock::FILE_NAME);
        let mcp = Rc::new(mcp::State::beside(&store));
        let alert_store = store.share();
        let settings = controls::install(
            cx,
            store,
            if workspace {
                Appearance::Dark
            } else {
                Appearance::System
            },
        );
        // System notifications can update the platform signal even when the
        // user has pinned an appearance. Follow the same resolved look as the
        // workspace, including for dialogs opened after a platform change.
        let look = settings.look;
        let initial = look.with_untracked(cx, |v| theme::widgets(*v));
        let kit = provide_theme(cx, initial);
        cx.effect(move |rt| {
            let resolved = theme::widgets(look.get(rt));
            set(rt, kit, resolved);
        });
        let ui = Signals {
            workspace,
            more: cx.signal(false),
            naming: cx.signal(false),
            first_prompt: cx.signal(String::new()),
            elapsed: cx.signal(None),
            scheme: settings.look,
            chrome: cx.signal(Chrome {
                heading: "Dashboard".into(),
                board_message: "Starting…".into(),
                ..Chrome::default()
            }),
            chats: cx.signal(Vec::new()),
            bots: cx.signal(Vec::new()),
            bot_editor: cx.signal(None),
            bot_status: cx.signal(String::new()),
            bot_list: cx.signal(false),
            bots_revision: cx.signal(0),
            composer_limit: cx.signal(240.0),
            archived: cx.signal(BTreeSet::new()),
            ages: cx.signal(BTreeMap::new()),
            entries: cx.signal(Vec::new()),
            history_version: cx.signal(0),
            transcript_version: cx.signal(None),
            tasks: cx.signal(Vec::new()),
            running: cx.signal(Vec::new()),
            running_open: cx.signal(false),
            panes: splits::Panes::new(cx),
            jumps: sidebar_activity::Jumps::new(cx),
            keys: shortcuts::Keys::new(cx),
            dock: terminal_dock::Dock::new(cx, dock_path),
            sort: cx.signal(Default::default()),
            folds: sidebar_empty::Folds::new(cx),
            draft: cx.signal(String::new()),
            new_title: cx.signal(String::new()),
            files: cx.signal(Vec::new()),
            file_text: cx.signal(String::new()),
            close_prompt: cx.signal(false),
            files_version: cx.signal(0),
            file_text_version: cx.signal(0),
        };
        let app = App {
            settings: Rc::new(settings.clone()),
            controller: Rc::new(RefCell::new(None)),
            ui,
            scroll: Default::default(),
            saved_tabs: Default::default(),
            toasts: toasts::Hook::new(cx, alert_store),
            ages: Default::default(),
            notes: Default::default(),
            mentions: Default::default(),
            terminal: Default::default(),
            mcp,
        };
        let closing = app.clone();
        cx.on_close_requested(move |cx, event| {
            if let Some(index) = closing
                .controller
                .borrow()
                .as_ref()
                .and_then(Controller::index)
                && let Err(error) = closing.scroll.flush(index)
            {
                eprintln!("cannot save transcript positions: {error}");
            }
            closing.ages.flush();
            let archive_saved = closing
                .controller
                .borrow_mut()
                .as_mut()
                .is_none_or(Controller::flush_archive);
            let drafts_saved = closing
                .controller
                .borrow_mut()
                .as_mut()
                .is_none_or(Controller::flush_drafts);
            let queue_dropped = closing
                .controller
                .borrow_mut()
                .as_mut()
                .is_none_or(Controller::confirm_queue_loss);
            if !archive_saved || !drafts_saved || !queue_dropped {
                // Stay open once, so that the failure can be read.
                event.prevent_default();
                closing.publish(cx);
            }
            let busy = closing
                .controller
                .borrow()
                .as_ref()
                .is_some_and(|c| c.files().dirty() || c.files().saving());
            if busy {
                event.prevent_default();
                closing.act(cx, |c| c.show(Screen::Files));
                ui.close_prompt.set(cx, true);
            }
        });
        schedule(cx, app.clone(), Some(connect), 0);
        if workspace {
            workspace::window(app, settings).boxed()
        } else {
            window(app, settings).boxed()
        }
    })
}

fn schedule<F>(cx: &mut Cx, app: App, connect: Option<F>, ticks: u32)
where
    F: FnOnce() -> anyhow::Result<Controller> + 'static,
{
    cx.spawn(async { tokio::time::sleep(TICK).await }, move |cx, ()| {
        if let Some(connect) = connect {
            match connect() {
                Ok(mut controller) => {
                    if app.ui.workspace && controller.model().screen == Screen::Dashboard {
                        controller.show(Screen::Chats);
                    }
                    app.saved_tabs.restore(&mut controller);
                    if let Some(index) = controller.index()
                        && let Err(error) = app.scroll.load(index)
                    {
                        eprintln!("cannot load transcript positions: {error}");
                    }
                    app.ages.restore(&controller);
                    set(cx, app.ui.sort, sidebar_sort::load(&controller));
                    app.ui.folds.load(cx, &controller);
                    *app.controller.borrow_mut() = Some(controller);
                }
                Err(error) => {
                    let message = format!("Rexcode could not start: {error:#}");
                    app.ui.chrome.update(cx, |chrome| {
                        chrome.board_message.clone_from(&message);
                        chrome.error = Some(message);
                    });
                    return;
                }
            }
        }
        app.toasts.tick(cx);
        let mut changed = ticks == 0;
        if let Some(controller) = app.controller.borrow_mut().as_mut() {
            // The close question offers to discard, so nothing may save under it.
            if app.ui.close_prompt.with_untracked(cx, |asked| *asked) {
                controller.files_mut().hold_autosave();
            }
            let tick = controller.tick_display(ticks);
            // The project list changes without anything else to publish.
            app.ui.folds.sync(cx, controller);
            app.update_elapsed(cx, controller);
            // Streamed text skips `publish`, but is activity all the same.
            if ticks.is_multiple_of(AGE_TICKS) {
                app.ages.update(cx, app.ui.ages, controller);
            }
            let mut patched = false;
            if tick
                && !changed
                && let Some(streamed) = controller.streamed()
            {
                patched = splits::stream(
                    cx,
                    app.ui.panes,
                    (app.ui.entries, app.ui.transcript_version),
                    controller.model(),
                    streamed,
                );
            }
            changed |= tick && !patched;
            if ticks % DASHBOARD_TICKS == DASHBOARD_TICKS - 1 {
                let old = controller.dashboard().clone();
                controller.reload_dashboard();
                changed |= &old != controller.dashboard();
            }
        }
        if changed {
            app.publish(cx);
        }
        schedule(cx, app, None::<F>, ticks.wrapping_add(1));
    });
}

fn window(app: App, settings: Settings) -> impl View {
    component(move |cx| {
        let ui = app.ui;
        // Held here, above the screens, so that switching keeps it.
        let layout = sidebar_layout::SidebarLayout::new(cx);
        layout.follow(cx, move |rt| {
            if ui.chrome.with(rt, |c| c.screen) == Screen::Chats {
                let panes = ui.panes.least_width(rt);
                ui.dock.required(rt, panes)
            } else {
                0.0
            }
        });
        let notices = toasts::view(app.clone());
        let main = vstack((
            hstack((
                layout.toggle(&app),
                history::bar(app.clone()),
                text(bind(move |rt| ui.chrome.with(rt, |c| c.heading.clone())))
                    .text_size(sized(16.0))
                    .font_semibold()
                    .truncate()
                    .min_w(0.0),
                title_bar_spacer(),
                palette::view(app.clone()),
                running::toggle(ui),
                terminal_dock::toggle(app.clone()),
                shortcuts::view(app.clone()),
                window_controls(),
            ))
            .items_center()
            .gap(8.0)
            .pl(12.0)
            .min_h(48.0)
            .shrink(0.0)
            .modifier(layout.wrapping()),
            layout.screens(app.clone()),
            banner(ui, |chrome| chrome.error.clone()),
            bots::status(ui),
            bots::editor::view(app.clone()),
            running::panel(app.clone()),
            page(app.clone(), layout),
            notices,
        ))
        .items_stretch()
        .flex_1()
        .min_w(0.0);

        let keys = app.clone();
        let shell = hstack((layout.column(sidebar(app, settings, layout)), main))
            .items_stretch()
            .bg(tone(ui.scheme, |p| p.window))
            .text_color(tone(ui.scheme, |p| p.text))
            .modifier(controls::text_weight(ui.scheme))
            .modifier(typography::interface_font(""))
            // Inherited by all text that does not set its own size.
            .text_size(sized(crownui::ext::TextStyle::default().font_size));
        layout.measure(sidebar_activity::listen(keys, shell), ui.composer_limit)
    })
}

fn page(app: App, layout: sidebar_layout::SidebarLayout) -> impl View {
    let ui = app.ui;
    terminal_dock::beside(
        app.clone(),
        shortcuts::page(
            app.clone(),
            // Unmount hidden chat controls so their shortcuts cannot
            // intercept terminal keys. Drafts belong to the controller.
            keyed(
                move |rt| {
                    let screen = ui.chrome.with(rt, |c| c.screen);
                    (
                        screen,
                        screen == Screen::Chats && ui.dock.expanded.get(rt),
                        ui.workspace
                            && screen == Screen::Chats
                            && ui.chrome.with(rt, |c| c.selected.is_none()),
                    )
                },
                {
                    let app = app.clone();
                    move |_, (screen, covered, blank)| match screen {
                        Screen::Chats if covered => vstack(()).display_none().boxed(),
                        Screen::Chats if blank => {
                            welcome::view(app.clone(), ui.first_prompt).boxed()
                        }
                        Screen::Dashboard => dashboard::view(app.clone()).boxed(),
                        Screen::Chats => bots::workspace(app.clone(), layout).boxed(),
                        Screen::Files => files::view(app.clone()).boxed(),
                        Screen::Terminal => terminal::view(app.clone(), true).boxed(),
                        Screen::Mcp => mcp::view(app.clone()).boxed(),
                    }
                },
            )
            .flex_1()
            .min_h(0.0),
        ),
    )
}

fn sidebar(app: App, settings: Settings, layout: sidebar_layout::SidebarLayout) -> impl View {
    component(move |cx| {
        let ui = app.ui;
        let query = cx.signal(String::new());
        let archive_view = cx.signal(false);
        let shown = chat_filter::matching(cx, ui.chats, ui.archived, archive_view, query);
        let create = {
            let app = app.clone();
            move |cx: &mut Cx| {
                let title = ui.new_title.get(cx);
                if title.trim().is_empty() {
                    return;
                }
                // The new chat must not be hidden by an earlier search.
                query.set(cx, String::new());
                archive_view.set(cx, false);
                let selected = app
                    .controller
                    .borrow()
                    .as_ref()
                    .and_then(|controller| controller.model().selected());
                app.act(cx, |controller| controller.create(&title));
                if ui.chrome.with_untracked(cx, |c| c.selected != selected) {
                    ui.new_title.set(cx, String::new());
                    ui.folds.adopt(cx, &app, selected);
                }
            }
        };
        let submit = create.clone();
        let sorted = sidebar_sort::sorted(cx, &app, shown);
        ui.keys.follow(cx, sorted);
        let list = sidebar_activity::list(cx, app.clone(), sorted, query);
        let sorting = sidebar_sort::controls(&app);
        let empty_toggle = ui.folds.toggle(app.clone());
        let empty_overlays = ui.folds.overlays(app.clone());

        let search = controls::search::Search::default();
        let notifications = toasts::switch(app.clone(), search.clone());

        vstack((
            text("Rexcode").text_size(sized(20.0)).font_bold().p(8.0),
            nav(app.clone(), "Dashboard", Screen::Dashboard),
            nav(app.clone(), "Chats", Screen::Chats),
            nav(app.clone(), "Files", Screen::Files),
            nav(app.clone(), "Terminal", Screen::Terminal),
            nav(app.clone(), "MCP", Screen::Mcp),
            divider(),
            bots::header(ui),
            bots::list(app),
            vstack((
                ui.folds.name_field(
                    text_field(ui.new_title, "New chat title")
                        .label("New chat title")
                        .w_full()
                        .on_submit(move |cx, _| submit(cx)),
                ),
                accented(button("New chat"), ui.scheme)
                    .disabled(bind(move |rt| {
                        ui.new_title.with(rt, |title| title.trim().is_empty())
                    }))
                    .on_click(move |cx, _| create(cx)),
                chat_filter::controls(query, archive_view, shown, ui.scheme),
                sorting,
                empty_toggle,
                list,
                empty_overlays,
            ))
            .items_stretch()
            .gap(8.0)
            .flex_1()
            .min_h(0.0)
            .grow(bind(move |rt| if ui.bot_list.get(rt) { 0.0 } else { 1.0 }))
            .overflow_hidden()
            .hidden(bind(move |rt| ui.bot_list.get(rt))),
            notifications,
            controls::panel(settings, search),
        ))
        .items_stretch()
        .h_full()
        .w(bind(move |rt| layout.width(rt)))
        .shrink(0.0)
        .p(12.0)
        .gap(8.0)
        .bg(tone(ui.scheme, |p| p.sidebar))
    })
}

fn nav(app: App, label: &'static str, screen: Screen) -> impl View {
    let ui = app.ui;
    button(label)
        .justify_start()
        .py(8.0)
        .bg(bind(move |rt| {
            let palette = theme::palette(ui.scheme.get(rt));
            if ui.chrome.with(rt, |c| c.screen) == screen {
                palette.raised
            } else {
                palette.sidebar
            }
        }))
        .on_click(move |cx, _| app.act(cx, |controller| controller.show(screen)))
}

fn chat_row(app: App, item: Signal<ChatItem>) -> impl View {
    let ui = app.ui;
    let archive = app.clone();
    let beside = app.clone();
    let split = button("Split")
        .label(bind(move |rt| {
            item.with(rt, |i| format!("Open {} alongside", i.title))
        }))
        .text_size(sized(11.0))
        .shrink(0.0)
        .bg(tone(ui.scheme, |p| p.sidebar))
        .text_color(tone(ui.scheme, |p| p.muted))
        .disabled(bind(move |rt| {
            let (id, selected) = item.with(rt, |i| (i.id, i.selected));
            selected || !ui.panes.accepts(rt, id)
        }))
        .when_disabled(|style| style.opacity(0.45))
        .on_click(move |cx, _| {
            let id = item.with_untracked(cx, |i| i.id);
            beside.act(cx, |controller| controller.open_beside(id));
        });
    let is_archived = move |rt: &mut Runtime| {
        let id = item.with(rt, |i| i.id);
        ui.archived.with(rt, |ids| ids.contains(&id))
    };
    let toggle = button(bind(move |rt| {
        if is_archived(rt) {
            "Restore".to_owned()
        } else {
            "Archive".to_owned()
        }
    }))
    // Name the chat, so the buttons of different rows can be told apart.
    .label(bind(move |rt| {
        let action = if is_archived(rt) {
            "Restore"
        } else {
            "Archive"
        };
        item.with(rt, |i| format!("{action} {}", i.title))
    }))
    .text_size(sized(11.0))
    .shrink(0.0)
    .bg(tone(ui.scheme, |p| p.sidebar))
    .text_color(tone(ui.scheme, |p| p.muted))
    .on_click(move |cx, _| {
        let id = item.with_untracked(cx, |i| i.id);
        let restore = ui.archived.with_untracked(cx, |ids| ids.contains(&id));
        archive.act(cx, |controller| controller.set_archived(id, !restore));
    });
    vstack(
        hstack((
            vstack((
                text(bind(move |rt| item.with(rt, |i| i.title.clone()))).truncate(),
                text(bind(move |rt| item.with(rt, |i| i.status.to_owned())))
                    .text_size(sized(11.0))
                    .text_color(tone(ui.scheme, |p| p.muted)),
            ))
            .items_stretch()
            .px(10.0)
            .py(6.0)
            .gap(2.0)
            .flex_1()
            .min_w(0.0)
            .rounded(8.0)
            .bg(bind(move |rt| {
                let palette = theme::palette(ui.scheme.get(rt));
                if item.with(rt, |i| i.selected) {
                    palette.raised
                } else {
                    palette.sidebar
                }
            }))
            .on_click(move |cx, _| {
                let id = item.with_untracked(cx, |i| i.id);
                app.act(cx, |controller| controller.open(id));
            }),
            text(bind(move |rt| {
                let id = item.with(rt, |i| i.id);
                // A held Ctrl shows the chat's jump in place of its age.
                ui.jumps.hint(rt, id).unwrap_or_else(|| {
                    ui.ages.with(rt, |ages| {
                        ages.get(&id).map(ToString::to_string).unwrap_or_default()
                    })
                })
            }))
            .text_size(sized(11.0))
            .text_color(tone(ui.scheme, |p| p.muted))
            .shrink(0.0),
            split,
            toggle,
        ))
        .items_center()
        .gap(4.0),
    )
    .items_stretch()
    .pb(4.0)
}

/// The main action of a form, in the accent color.
fn accented<K: Kind>(button: Element<K>, scheme: Signal<Look>) -> Element<K> {
    button
        .bg(tone(scheme, |p| p.accent))
        .text_color(tone(scheme, |p| p.on_accent))
        .when_disabled(|style| style.opacity(0.45))
}

/// A warning that takes no space while there is nothing to say.
fn banner(ui: Signals, message: fn(&Chrome) -> Option<String>) -> impl View {
    keyed(
        move |rt| ui.chrome.with(rt, |c| message(c).is_some()),
        move |_, shown| {
            if !shown {
                return vstack(()).display_none().boxed();
            }
            vstack(text(bind(move |rt| {
                ui.chrome.with(rt, |c| message(c).unwrap_or_default())
            })))
            .items_stretch()
            .mx(20.0)
            .mb(8.0)
            .p(10.0)
            .rounded(8.0)
            .bg(tone(ui.scheme, |p| p.warning))
            .text_color(tone(ui.scheme, |p| p.on_warning))
            .boxed()
        },
    )
    .shrink(0.0)
}
