//! Local workflow catalog, proposed runs and issue assignment inbox.
//! Viewing this page never triggers a workflow, runs a tool, or contacts a
//! tracker. External issue fields are displayed as plain text.
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crownui::prelude::*;
use rexcode_teams::workflow::{IssueSource, Trigger, WorkflowEvent, WorkflowTemplate};
use rexcode_teams::workflow_store::{Catalog, TrackerSubscription};
use rexcode_teams::{State, TaskStatus};

use crate::ui::theme::{tone, typography::sized};
use crate::ui::{App, Look, set};

#[derive(Clone, Debug, PartialEq, Eq)]
struct Card {
    key: usize,
    title: String,
    badge: String,
    detail: String,
    actions: Vec<Action>,
}

impl Card {
    fn new(title: impl Into<String>, badge: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            key: 0,
            title: title.into(),
            badge: badge.into(),
            detail: detail.into(),
            actions: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Action {
    Reload,
    Tick,
    LoadDefinitions,
    SaveDefinitions {
        base: String,
        draft: String,
    },
    Manual(Arc<WorkflowTemplate>),
    Assign {
        source: IssueSource,
        source_project: String,
        issue: String,
        template: Arc<WorkflowTemplate>,
    },
}

impl Action {
    fn label(&self) -> String {
        match self {
            Self::Reload => "Reload catalog".into(),
            Self::Tick => "Check due schedules".into(),
            Self::LoadDefinitions => "Reload definitions".into(),
            Self::SaveDefinitions { .. } => "Validate and save".into(),
            Self::Manual(template) => format!("Propose {}", preview(&template.name)),
            Self::Assign { template, .. } => {
                format!(
                    "Assign to {} / {}",
                    template.project_id,
                    preview(&template.name)
                )
            }
        }
    }
}

#[derive(Clone, Copy)]
struct Board {
    status: Signal<String>,
    cards: Signal<Vec<Card>>,
    busy: Signal<bool>,
    editing: Signal<bool>,
    base: Signal<Option<String>>,
    draft: Signal<String>,
}

fn card(scheme: Signal<Look>, item: Signal<Card>, board: Board) -> impl View {
    let actions = keyed(
        move |rt| item.with(rt, |c| c.actions.clone()),
        move |_, actions| {
            let buttons: Vec<_> = actions
                .into_iter()
                .map(|action| {
                    button(action.label())
                        .bg(tone(scheme, |p| p.raised))
                        .disabled(bind(move |rt| board.busy.get(rt)))
                        .on_click(move |cx, _| start(cx, board, action.clone()))
                })
                .collect();
            vstack(buttons).gap(4.0).items_start()
        },
    );
    vstack((
        hstack((
            text(bind(move |rt| item.with(rt, |c| c.title.clone())))
                .font_semibold()
                .flex_1()
                .min_w(0.0),
            text(bind(move |rt| item.with(rt, |c| c.badge.clone())))
                .text_size(sized(12.0))
                .px(8.0)
                .py(2.0)
                .rounded(10.0)
                .bg(tone(scheme, |p| p.raised)),
        ))
        .items_center()
        .gap(8.0),
        text(bind(move |rt| item.with(rt, |c| c.detail.clone())))
            .text_size(sized(12.0))
            .leading(1.4),
        actions,
    ))
    .items_stretch()
    .gap(6.0)
    .p(14.0)
    .rounded(12.0)
    .border(1.0)
    .border_color(tone(scheme, |p| p.border))
    .bg(tone(scheme, |p| p.surface))
}

/// Use one bounded plain-text summary even if a catalog contains long strings.
/// Trim on UTF-8 boundaries; never render issue titles or context as Markdown.
fn preview(value: &str) -> String {
    const MAX_CHARS: usize = 256;
    let mut chars = value.chars();
    let mut shown: String = chars
        .by_ref()
        .take(MAX_CHARS)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    if chars.next().is_some() {
        shown.push('…');
    }
    shown
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Overview {
    status: String,
    cards: Vec<Card>,
    definitions: Option<String>,
}

pub(super) fn view(app: App) -> impl View {
    let scheme = app.ui.scheme;
    component(move |cx| {
        let status = cx.signal(String::new());
        let cards = cx.signal(Vec::<Card>::new());
        let busy = cx.signal(false);
        let board = Board {
            status,
            cards,
            busy,
            editing: cx.signal(false),
            base: cx.signal(None),
            draft: cx.signal(String::new()),
        };
        start(cx, board, Action::Reload);
        let rows = variable_list(
            cards,
            |item: &Card| item.key,
            100.0,
            move |_, item| card(scheme, item, board),
        )
        .flex_1()
        .min_h(0.0);
        vstack((
            hstack((
                text("Engineering workflows")
                    .font_semibold()
                    .flex_1()
                    .min_w(0.0),
                button("Reload catalog")
                    .bg(tone(scheme, |p| p.raised))
                    .disabled(bind(move |rt| busy.get(rt) || board.editing.get(rt)))
                    .on_click(move |cx, _| start(cx, board, Action::Reload)),
                button("Edit definitions")
                    .bg(tone(scheme, |p| p.raised))
                    .disabled(bind(move |rt| busy.get(rt) || board.editing.get(rt)))
                    .on_click(move |cx, _| {
                        board.editing.set(cx, true);
                        board.base.set(cx, None);
                        board.draft.set(cx, String::new());
                        start(cx, board, Action::LoadDefinitions);
                    }),
                button("Check due schedules")
                    .bg(tone(scheme, |p| p.raised))
                    .disabled(bind(move |rt| busy.get(rt) || board.editing.get(rt)))
                    .on_click(move |cx, _| start(cx, board, Action::Tick)),
            ))
            .items_center()
            .gap(8.0),
            text("Review project context, specialists, workflow templates, assigned issues and proposals. Assigning adds a proposal; earlier proposals remain for review. Approval and execution are separate.")
                .text_color(tone(scheme, |p| p.muted))
                .text_size(sized(12.0))
                .leading(1.4),
            text("Manage with rexcode-team workflow catalog show, inbox assign, tick, refresh-due and handoff. Use refresh-due manually or in your timer; viewing this page never fetches trackers.")
                .text_color(tone(scheme, |p| p.muted))
                .text_size(sized(12.0))
                .leading(1.4),
            text(bind(move |rt| status.get(rt)))
                .text_color(tone(scheme, |p| p.muted))
                .text_size(sized(12.0)),
            rows.hidden(bind(move |rt| board.editing.get(rt))),
            keyed(
                move |rt| board.editing.get(rt),
                move |_, editing| if editing { editor(scheme, board).boxed() } else { vstack(()).display_none().boxed() },
            ).flex_1().min_h(0.0).hidden(bind(move |rt| !board.editing.get(rt))),
        ))
        .items_stretch()
        .gap(10.0)
        .flex_1()
        .min_h(0.0)
    })
}

fn trigger_label(trigger: &Trigger) -> String {
    match trigger {
        Trigger::Manual => "Manual proposal".to_owned(),
        Trigger::Schedule { interval_seconds } => format!("Every {interval_seconds} seconds"),
        Trigger::Issue { source } => format!("{} issue", source.name()),
    }
}

fn event_label(event: &WorkflowEvent) -> String {
    match event {
        WorkflowEvent::Manual { request_id } => format!("Manual request {}", preview(request_id)),
        WorkflowEvent::Schedule { now_unix_seconds } => {
            format!("Schedule tick {now_unix_seconds} (Unix seconds)")
        }
        WorkflowEvent::Issue {
            source,
            external_id,
            title,
            ..
        } => {
            format!(
                "{} {}: {}",
                source.name(),
                preview(external_id),
                preview(title)
            )
        }
    }
}

fn subscription_detail(subscription: &TrackerSubscription, last_refresh: &str) -> String {
    let statuses = if subscription.accepted_statuses.is_empty() {
        "Any".into()
    } else {
        preview(&subscription.accepted_statuses.join(", "))
    };
    let labels = if subscription.required_labels.is_empty() {
        "None".into()
    } else {
        preview(&subscription.required_labels.join(", "))
    };
    let team = subscription
        .linear_team_key
        .as_ref()
        .map_or_else(String::new, |team| format!(" · team {}", preview(team)));
    format!(
        "{} · {}{}\nAssign to {} / {}\nEvery {} seconds · at most {} issues\nAccepted statuses: {} · Required labels: {}\n{}\nUse rexcode-team workflow refresh-due explicitly or with a timer. No network action from this page.",
        subscription.source.name(),
        preview(&subscription.source_project),
        team,
        subscription.project,
        subscription.workflow,
        subscription.interval_seconds,
        subscription.limit,
        statuses,
        labels,
        last_refresh,
    )
}

fn overview(catalog: &Catalog) -> Overview {
    let mut cards = Vec::new();
    for project in &catalog.projects {
        cards.push(Card::new(
            &project.name,
            "Project",
            format!(
                "{}\nRepository: {}\nContext: {}",
                project.id,
                preview(project.repository.as_deref().unwrap_or("Not set")),
                preview(&project.context)
            ),
        ));
    }
    for specialist in &catalog.specialists {
        cards.push(Card::new(
            &specialist.name,
            "Specialist",
            format!(
                "{}\nGuidance: {}",
                specialist.id,
                preview(&specialist.guidance)
            ),
        ));
    }
    let templates: Vec<_> = catalog.templates.iter().cloned().map(Arc::new).collect();
    for template in &templates {
        let mut detail = format!(
            "{} · project {}\n{} · {} writers · {}s timeout",
            template.id,
            template.project_id,
            trigger_label(&template.trigger),
            template.max_writers,
            template.timeout_seconds,
        );
        for step in &template.steps {
            let deps = if step.depends_on.is_empty() {
                "None".to_owned()
            } else {
                preview(&step.depends_on.join(", "))
            };
            detail.push_str(&format!(
                "\n{} → {} (after: {}) · {} owned paths · {} checks",
                step.id,
                step.specialist_id,
                deps,
                step.files.len(),
                step.checks.len(),
            ));
        }
        let mut item = Card::new(&template.name, "Workflow", detail);
        if matches!(template.trigger, Trigger::Manual) {
            item.actions.push(Action::Manual(template.clone()));
        }
        cards.push(item);
    }
    for subscription in &catalog.subscriptions {
        let refreshed = catalog.subscription_refreshes.get(&subscription.id);
        let last_refresh = match refreshed {
            Some(record) if &record.config == subscription => format!(
                "Last successful refresh: Unix time {}",
                record.last_refresh_unix_seconds
            ),
            Some(_) => "Configuration changed since last successful refresh".into(),
            None => "Last successful refresh: unknown".into(),
        };
        cards.push(Card::new(
            &subscription.id,
            if subscription.enabled {
                "Subscription enabled"
            } else {
                "Subscription disabled"
            },
            subscription_detail(subscription, &last_refresh),
        ));
    }
    for entry in &catalog.inbox.items {
        let issue = &entry.issue;
        let assignment = entry.assignment.as_ref().map_or_else(
            || "Unassigned".to_owned(),
            |a| {
                format!(
                    "Assigned: {} / {}",
                    preview(&a.project),
                    preview(&a.workflow)
                )
            },
        );
        let mut item = Card::new(
            preview(&issue.title),
            "Issue inbox",
            format!(
                "{} · {} · {}\nStatus: {}\n{}",
                issue.source.name(),
                preview(&issue.project),
                preview(&issue.external_id),
                preview(&issue.status),
                assignment,
            ),
        );
        let candidates: Vec<_> = templates.iter()
            .filter(|template| matches!(template.trigger, Trigger::Issue { source } if source == issue.source))
            .filter(|template| !entry.assignment.as_ref().is_some_and(|a| a.workflow == template.id && a.project == template.project_id))
            .collect();
        if candidates.len() > 8 {
            item.detail
                .push_str("\nMore than eight eligible workflows; select one using the team CLI.");
        } else {
            for template in candidates {
                item.actions.push(Action::Assign {
                    source: issue.source,
                    source_project: issue.project.clone(),
                    issue: issue.external_id.clone(),
                    template: template.clone(),
                });
            }
        }
        cards.push(item);
    }
    for queued in &catalog.proposals {
        let proposal = &queued.proposal;
        let state = match &queued.team_run_id {
            Some(run) => format!(
                "Handed off to team run {}. Review with rexcode-team status {}. Use Tasks with REXCODE_RUN_PATH pointing to that run's state.json. Handoff is not approval or completion.",
                preview(run),
                preview(run),
            ),
            None => "Awaiting explicit review / plan creation".to_owned(),
        };
        cards.push(Card::new(
            format!("{} / {}", proposal.project_id, proposal.workflow_id),
            if queued.team_run_id.is_some() {
                "Handed off"
            } else {
                "Pending proposal"
            },
            format!(
                "{}\n{} tasks · {}\nRepository: {}\nID: {}",
                event_label(&proposal.event),
                proposal.plan.tasks.len(),
                state,
                preview(proposal.repository.as_deref().unwrap_or("Not set")),
                preview(&proposal.dedup_key),
            ),
        ));
    }
    for (index, card) in cards.iter_mut().enumerate() {
        card.key = index;
    }
    Overview {
        status: format!(
            "{} projects · {} specialists · {} templates · {} subscriptions · {} issues · {} pending · {} handed off",
            catalog.projects.len(),
            catalog.specialists.len(),
            catalog.templates.len(),
            catalog.subscriptions.len(),
            catalog.inbox.items.len(),
            catalog
                .proposals
                .iter()
                .filter(|p| p.team_run_id.is_none())
                .count(),
            catalog
                .proposals
                .iter()
                .filter(|p| p.team_run_id.is_some())
                .count(),
        ),
        cards,
        definitions: None,
    }
}

fn path() -> Option<PathBuf> {
    if let Some(override_path) = std::env::var_os("REXCODE_WORKFLOW_CATALOG") {
        return Some(PathBuf::from(override_path));
    }
    std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/state")))
        .map(|base| base.join("rexcode/workflows.json"))
}

fn load() -> Overview {
    let Some(path) = path() else {
        return Overview {
            status: "Set XDG_STATE_HOME or HOME to find the local workflow catalog.".into(),
            cards: Vec::new(),
            definitions: None,
        };
    };
    match Catalog::load(&path) {
        Ok(catalog) => {
            let mut display = overview_with_runs(&catalog);
            if display.cards.is_empty() {
                display.status.push_str("\nInitialize with rexcode-team workflow catalog init or import a catalog, then reload.");
            }
            display
        }
        Err(error) => Overview {
            status: format!(
                "Could not load workflow catalog: {}",
                preview(&format!("{error:#}"))
            ),
            cards: Vec::new(),
            definitions: None,
        },
    }
}

static ACTIVE: AtomicBool = AtomicBool::new(false);
static REQUEST_SERIAL: AtomicU64 = AtomicU64::new(0);

struct Permit;

impl Drop for Permit {
    fn drop(&mut self) {
        ACTIVE.store(false, Ordering::Release);
    }
}

// The catalog may be locked by a CLI operation. Never block the desktop's
// rendering thread and never allow a pile of pending UI operations.
fn start(cx: &mut Cx, board: Board, action: Action) {
    if board.busy.get(cx) {
        return;
    }
    if ACTIVE.swap(true, Ordering::AcqRel) {
        set(
            cx,
            board.status,
            "Another workflow catalog request is still running.".into(),
        );
        return;
    }
    board.busy.set(cx, true);
    set(cx, board.status, "Working with the local catalog…".into());
    let permit = Permit;
    let (sender, receiver) = mpsc::channel();
    let _ = std::thread::Builder::new()
        .name("workflow-catalog".into())
        .spawn(move || {
            let result = perform(action).map_err(|error| preview(&format!("{error:#}")));
            drop(permit);
            let _ = sender.send(result);
        });
    poll(cx, board, receiver);
}

fn poll(cx: &mut Cx, board: Board, receiver: Receiver<Result<Overview, String>>) {
    cx.spawn(
        async { tokio::time::sleep(Duration::from_millis(75)).await },
        move |cx, ()| match receiver.try_recv() {
            Ok(Ok(next)) => {
                set(cx, board.status, next.status);
                set(cx, board.cards, next.cards);
                if let Some(text) = next.definitions {
                    set(cx, board.draft, text.clone());
                    set(cx, board.base, Some(text));
                }
                board.busy.set(cx, false);
            }
            Ok(Err(error)) => {
                set(cx, board.status, error);
                board.busy.set(cx, false);
            }
            Err(TryRecvError::Empty) => poll(cx, board, receiver),
            Err(TryRecvError::Disconnected) => {
                set(cx, board.status, "Workflow catalog request stopped.".into());
                board.busy.set(cx, false);
            }
        },
    );
}

fn perform(action: Action) -> anyhow::Result<Overview> {
    if matches!(action, Action::Reload) {
        return Ok(load());
    }
    let path = path().ok_or_else(|| anyhow::anyhow!("Set XDG_STATE_HOME or HOME first."))?;
    if matches!(action, Action::LoadDefinitions) {
        let catalog = Catalog::load(&path)?;
        let mut result = overview_with_runs(&catalog);
        result.definitions = Some(definitions(&catalog)?);
        result.status =
            "Definitions loaded. Edit the JSON, then explicitly validate and save.".into();
        return Ok(result);
    }
    let saving = matches!(action, Action::SaveDefinitions { .. });
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?;
    let message = Catalog::edit(&path, |catalog| match action {
        Action::Reload | Action::LoadDefinitions => anyhow::bail!("read handled separately"),
        Action::SaveDefinitions { base, draft } => {
            replace_definitions(catalog, &base, &draft)?;
            Ok(
                "Definitions saved. Inbox, proposals and applicable subscription refresh history retained; no tasks were started."
                    .to_owned(),
            )
        }
        Action::Tick => {
            let added = catalog.tick(now.as_secs())?;
            Ok(format!(
                "Created {added} scheduled proposals; no tasks were started."
            ))
        }
        Action::Manual(template) => {
            ensure_current(catalog, template.as_ref())?;
            let serial = REQUEST_SERIAL.fetch_add(1, Ordering::Relaxed);
            let request_id = format!(
                "desktop-{}-{}-{serial}",
                now.as_millis(),
                std::process::id()
            );
            let added = catalog.propose(&template.id, WorkflowEvent::Manual { request_id })?;
            Ok(if added {
                "Manual proposal created; review and handoff separately.".to_owned()
            } else {
                "That proposal already exists.".to_owned()
            })
        }
        Action::Assign {
            source,
            source_project,
            issue,
            template,
        } => {
            ensure_current(catalog, template.as_ref())?;
            let added = catalog.assign_issue(
                source,
                &source_project,
                &issue,
                &template.project_id,
                &template.id,
            )?;
            Ok(if added {
                "Issue assigned and proposal created; no tasks were started.".to_owned()
            } else {
                "Issue assigned; proposal already exists.".to_owned()
            })
        }
    })?;
    let saved_catalog = Catalog::load(&path)?;
    let mut current = overview_with_runs(&saved_catalog);
    if saving {
        current.definitions = Some(definitions(&saved_catalog)?);
    }
    current.status = format!("{message}\n{}", current.status);
    Ok(current)
}

fn ensure_current(catalog: &Catalog, template: &WorkflowTemplate) -> anyhow::Result<()> {
    anyhow::ensure!(
        catalog.templates.iter().any(|current| current == template),
        "Workflow changed since the catalog was displayed; reload and review it first."
    );
    Ok(())
}

const MAX_DEFINITION_BYTES: usize = 2 * 1024 * 1024;

/// Produce an editor snapshot containing trusted definitions only. Any
/// proposal, tracker item or run link is excluded from this editable JSON.
fn definitions(catalog: &Catalog) -> anyhow::Result<String> {
    let snapshot = Catalog {
        version: catalog.version,
        projects: catalog.projects.clone(),
        specialists: catalog.specialists.clone(),
        templates: catalog.templates.clone(),
        subscriptions: catalog.subscriptions.clone(),
        ..Catalog::default()
    };
    let json = serde_json::to_string_pretty(&snapshot)?;
    anyhow::ensure!(
        json.len() <= MAX_DEFINITION_BYTES,
        "Definitions exceed the 2 MiB desktop editor limit; use the CLI."
    );
    Ok(json)
}

fn replace_definitions(catalog: &mut Catalog, base: &str, draft: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        draft.len() <= MAX_DEFINITION_BYTES,
        "Definitions exceed the 2 MiB desktop editor limit."
    );
    anyhow::ensure!(
        definitions(catalog)? == base,
        "Definitions changed outside the editor. Preserve your draft, then reload."
    );
    let incoming: Catalog = serde_json::from_str(draft)?;
    incoming.validate()?;
    anyhow::ensure!(
        incoming.proposals.is_empty()
            && incoming.inbox.items.is_empty()
            && incoming.subscription_refreshes.is_empty()
            && incoming.subscription_cursor.is_none(),
        "Only projects, specialists, templates and subscription configs can be edited."
    );
    // Check the complete candidate, including preserved assignments and frozen
    // plans, before replacing the existing catalog.
    let mut candidate = catalog.clone();
    candidate.projects = incoming.projects;
    candidate.specialists = incoming.specialists;
    candidate.templates = incoming.templates;
    candidate.subscriptions = incoming.subscriptions;
    let subscription_ids: std::collections::BTreeSet<_> = candidate
        .subscriptions
        .iter()
        .map(|subscription| subscription.id.clone())
        .collect();
    candidate
        .subscription_refreshes
        .retain(|id, _| subscription_ids.contains(id));
    candidate.validate()?;
    *catalog = candidate;
    Ok(())
}

fn editor(scheme: Signal<Look>, board: Board) -> impl View {
    vstack((
        text("Catalog definitions")
            .font_semibold(),
        text("Edit only projects, specialists, templates and tracker subscription configurations using the catalog JSON format. Saving validates the local catalog; it never starts a workflow. Leaving this page discards unsaved edits.")
            .text_color(tone(scheme, |p| p.muted))
            .text_size(sized(12.0))
            .leading(1.4),
        text_area(board.draft, "Load the local catalog to begin")
            .label("Workflow catalog JSON")
            .disabled(bind(move |rt| board.busy.get(rt) || board.base.with(rt, Option::is_none)))
            .flex_1()
            .min_h(0.0)
            .w_full(),
        text(bind(move |rt| {
            let length = board.draft.with(rt, String::len);
            let draft = board.draft.get(rt);
            let changed = board.base.with(rt, |base| base.as_ref().is_some_and(|base| &draft != base));
            format!("{length} / {MAX_DEFINITION_BYTES} bytes{}", if changed { " · Unsaved edits" } else { "" })
        })).text_size(sized(12.0)),
        hstack((
            button("Validate and save")
                .bg(tone(scheme, |p| p.raised))
                .disabled(bind(move |rt| {
                    if board.busy.get(rt) { return true; }
                    let draft = board.draft.get(rt);
                    board.base.with(rt, |base| base.as_ref().is_none_or(|base| &draft == base || draft.len() > MAX_DEFINITION_BYTES))
                }))
                .on_click(move |cx, _| {
                    if let Some(base) = board.base.get(cx) {
                        let draft = board.draft.get(cx);
                        start(cx, board, Action::SaveDefinitions { base, draft });
                    }
                }),
            button("Discard edits and reload")
                .bg(tone(scheme, |p| p.raised))
                .disabled(bind(move |rt| board.busy.get(rt)))
                .on_click(move |cx, _| start(cx, board, Action::LoadDefinitions)),
            button("Discard edits and close")
                .bg(tone(scheme, |p| p.raised))
                .disabled(bind(move |rt| board.busy.get(rt)))
                .on_click(move |cx, _| {
                    board.editing.set(cx, false);
                    board.base.set(cx, None);
                    board.draft.set(cx, String::new());
                }),
        )).gap(8.0),
    ))
    .items_stretch()
    .gap(8.0)
    .flex_1()
    .min_h(0.0)
}

fn team_state_dir() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("REXCODE_TEAM_STATE_DIR") {
        return Some(PathBuf::from(path));
    }
    std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/state")))
        .map(|base| base.join("rexcode/teams"))
}

/// The worker reads only the newest linked run snapshots, never starts a run
/// or invokes the provider. Unknown, oversized or corrupt state stays unknown.
fn overview_with_runs(catalog: &Catalog) -> Overview {
    let mut display = overview(catalog);
    let Some(dir) = team_state_dir() else {
        return display;
    };
    let start = display.cards.len() - catalog.proposals.len();
    for (index, queued) in catalog
        .proposals
        .iter()
        .enumerate()
        .rev()
        .filter(|(_, queued)| queued.team_run_id.is_some())
        .take(16)
    {
        if let Some(id) = &queued.team_run_id {
            let summary = read_run(&dir, id)
                .map(|state| run_summary(&state))
                .unwrap_or_else(|_| {
                    "Run status unavailable in the selected local state directory.".to_owned()
                });
            display.cards[start + index]
                .detail
                .push_str(&format!("\n{summary}"));
        }
    }
    display
}

fn read_run(dir: &Path, id: &str) -> anyhow::Result<State> {
    const MAX_RUN_BYTES: u64 = 512 * 1024;
    anyhow::ensure!(
        id.starts_with("run-")
            && id.len() <= 128
            && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'),
        "invalid run id"
    );
    let run_dir = dir.join(id);
    anyhow::ensure!(
        std::fs::symlink_metadata(&run_dir)?.is_dir(),
        "not a regular run directory"
    );
    let path = run_dir.join("state.json");
    anyhow::ensure!(
        std::fs::symlink_metadata(&path)?.is_file(),
        "not a regular run state file"
    );
    let file = std::fs::File::open(path)?;
    anyhow::ensure!(file.metadata()?.is_file(), "not a regular state file");
    let mut bytes = Vec::new();
    file.take(MAX_RUN_BYTES + 1).read_to_end(&mut bytes)?;
    anyhow::ensure!(
        bytes.len() as u64 <= MAX_RUN_BYTES,
        "run state exceeds desktop preview limit"
    );
    let state: State = serde_json::from_slice(&bytes)?;
    anyhow::ensure!(
        state.version == 1 && state.id == id,
        "unexpected run identity or version"
    );
    state.plan.validate()?;
    anyhow::ensure!(
        state.tasks.len() == state.plan.tasks.len()
            && state
                .plan
                .tasks
                .iter()
                .all(|task| state.tasks.contains_key(&task.id)),
        "run task state does not match plan"
    );
    Ok(state)
}

fn run_summary(run: &State) -> String {
    let tasks = run.tasks.len();
    let done = run
        .tasks
        .values()
        .filter(|task| task.status == TaskStatus::Done)
        .count();
    let running = run
        .tasks
        .values()
        .filter(|task| task.status == TaskStatus::Running)
        .count();
    let failed = run
        .tasks
        .values()
        .filter(|task| task.status == TaskStatus::Failed)
        .count();
    let reviews = std::iter::once(&run.plan_review)
        .chain(run.tasks.values().filter_map(|task| task.review.as_ref()))
        .chain(run.integration.as_ref().and_then(|i| i.review.as_ref()));
    let (findings, unresolved) = reviews.fold((0_usize, 0_usize), |(n, pending), review| {
        (
            n.saturating_add(review.findings.len()),
            pending + usize::from(!review.passes()),
        )
    });
    format!(
        "Local run state: {:?} · {done}/{tasks} tasks done · {running} running · {failed} failed · {findings} reported findings · {unresolved} reviews awaiting acceptance",
        run.status
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_is_single_line_bounded_and_unicode_safe() {
        assert_eq!(preview("Hello\n🌍"), "Hello 🌍");
        assert_eq!(preview(&"é".repeat(300)).chars().count(), 257);
        assert!(preview(&"é".repeat(300)).ends_with('…'));
    }

    #[test]
    fn catalog_cards_show_data_but_not_implicit_execution() {
        use rexcode_teams::inbox::{InboxEntry, IssueAssignment, IssueItem, IssueSource};
        use rexcode_teams::workflow::{Project, Specialist};

        let mut catalog = Catalog::default();
        catalog.projects.push(Project {
            id: "demo".into(),
            name: "Example".into(),
            context: "context".into(),
            repository: None,
        });
        catalog.specialists.push(Specialist {
            id: "qa".into(),
            name: "Quality".into(),
            guidance: "reproduce".into(),
        });
        catalog.inbox.items.push(InboxEntry {
            issue: IssueItem {
                source: IssueSource::Github,
                project: "owner/demo".into(),
                external_id: "42".into(),
                title: "<example>".into(),
                url: None,
                status: "open".into(),
                labels: vec![],
                updated_at: None,
            },
            assignment: Some(IssueAssignment {
                project: "demo".into(),
                workflow: "bugfix".into(),
            }),
        });
        let display = overview(&catalog);
        assert_eq!(display.cards.len(), 3);
        assert_eq!(display.cards[2].title, "<example>");
        assert!(display.cards[2].detail.contains("Assigned: demo / bugfix"));
        assert!(display.status.contains("1 issues"));
        assert_eq!(
            display.cards.iter().map(|c| c.key).collect::<Vec<_>>(),
            vec![0, 1, 2]
        );
    }

    #[test]
    fn only_matching_templates_appear_as_explicit_actions() {
        use rexcode_teams::inbox::{InboxEntry, IssueItem};
        let template = WorkflowTemplate {
            id: "bugfix".into(),
            name: "Bug Fix".into(),
            project_id: "demo".into(),
            trigger: Trigger::Issue {
                source: IssueSource::Github,
            },
            steps: vec![],
            max_writers: 1,
            timeout_seconds: 60,
            checks: vec![],
        };
        let mut catalog = Catalog::default();
        catalog.templates.push(template.clone());
        catalog.templates.push(WorkflowTemplate {
            id: "manual".into(),
            trigger: Trigger::Manual,
            ..template.clone()
        });
        catalog.inbox.items.push(InboxEntry {
            issue: IssueItem {
                source: IssueSource::Github,
                project: "owner/demo".into(),
                external_id: "42".into(),
                title: "Example".into(),
                url: None,
                status: "open".into(),
                labels: vec![],
                updated_at: None,
            },
            assignment: None,
        });
        let display = overview(&catalog);
        assert!(matches!(
            display.cards[1].actions.as_slice(),
            [Action::Manual(_)]
        ));
        assert!(
            matches!(display.cards[2].actions.as_slice(), [Action::Assign { template, .. }] if template.id == "bugfix")
        );
        assert!(catalog.proposals.is_empty());
        assert!(ensure_current(&catalog, &template).is_ok());
        let mut changed = template;
        changed.name.push_str(" changed");
        assert!(ensure_current(&catalog, &changed).is_err());
    }

    #[test]
    fn editor_replaces_definitions_and_preserves_inbox() -> anyhow::Result<()> {
        use rexcode_teams::inbox::{InboxEntry, IssueItem};
        use rexcode_teams::workflow::{Project, Specialist, WorkflowStep};
        let mut catalog = Catalog::default();
        catalog.projects.push(Project {
            id: "demo".into(),
            name: "Demo".into(),
            context: String::new(),
            repository: None,
        });
        catalog.specialists.push(Specialist {
            id: "qa".into(),
            name: "QA".into(),
            guidance: "Inspect".into(),
        });
        catalog.templates.push(WorkflowTemplate {
            id: "audit".into(),
            name: "Audit".into(),
            project_id: "demo".into(),
            trigger: Trigger::Manual,
            max_writers: 1,
            timeout_seconds: 60,
            checks: vec![],
            steps: vec![WorkflowStep {
                id: "verify".into(),
                specialist_id: "qa".into(),
                files: vec!["src/".into()],
                depends_on: vec![],
                prompt: "Inspect fixture.".into(),
                checks: vec![vec!["cargo".into(), "test".into()]],
                commit: None,
            }],
        });
        assert!(catalog.propose(
            "audit",
            WorkflowEvent::Manual {
                request_id: "test".into()
            }
        )?);
        let pending = serde_json::to_string(&catalog.proposals)?;
        catalog.inbox.items.push(InboxEntry {
            issue: IssueItem {
                source: IssueSource::Github,
                project: "owner/demo".into(),
                external_id: "42".into(),
                title: "Bug".into(),
                url: None,
                status: "open".into(),
                labels: vec![],
                updated_at: None,
            },
            assignment: None,
        });
        let base = definitions(&catalog)?;
        let inbox = catalog.inbox.clone();
        let mut updated = Catalog::default();
        updated.projects.push(Project {
            id: "new".into(),
            name: "New project".into(),
            context: String::new(),
            repository: None,
        });
        let draft = definitions(&updated)?;
        replace_definitions(&mut catalog, &base, &draft)?;
        assert_eq!(catalog.projects, updated.projects);
        assert_eq!(catalog.inbox, inbox);
        assert_eq!(serde_json::to_string(&catalog.proposals)?, pending);
        assert!(replace_definitions(&mut catalog, &base, &draft).is_err());
        Ok(())
    }

    #[test]
    fn subscription_editor_preserves_refresh_history_and_projects_status() -> anyhow::Result<()> {
        use rexcode_teams::workflow_store::SubscriptionRefresh;
        // Use a valid issue-triggered workflow so the full catalog validator is exercised.
        let catalog_json = serde_json::json!({
            "version": 1,
            "projects": [{"id":"demo","name":"Demo"}],
            "specialists":[{"id":"qa","name":"QA","guidance":"Check fixtures."}],
            "templates":[{"id":"audit","name":"Audit","project_id":"demo","trigger":{"kind":"issue","source":"github"},
                          "steps":[{"id":"verify","specialist_id":"qa","files":["src/"],"prompt":"Check fixture.","checks":[["cargo","test"]]}],
                          "max_writers":1,"timeout_seconds":60}],
            "subscriptions":[{"id":"incoming","source":"github","source_project":"owner/demo","project":"demo","workflow":"audit",
                              "enabled":true,"interval_seconds":3600,"limit":50,"accepted_statuses":["open"],"required_labels":["bug"]}]
        });
        let mut catalog: Catalog = serde_json::from_value(catalog_json)?;
        let config = catalog.subscriptions[0].clone();
        catalog.subscription_refreshes.insert(
            config.id.clone(),
            SubscriptionRefresh {
                config: config.clone(),
                last_refresh_unix_seconds: 100,
            },
        );
        catalog.validate()?;
        let base = definitions(&catalog)?;
        let mut editable: Catalog = serde_json::from_str(&base)?;
        assert!(editable.subscription_refreshes.is_empty());
        editable.subscriptions[0].enabled = false;
        replace_definitions(&mut catalog, &base, &definitions(&editable)?)?;
        assert_eq!(catalog.subscription_refreshes["incoming"].config, config);
        let projected = overview(&catalog);
        let card = projected
            .cards
            .iter()
            .find(|card| card.badge == "Subscription disabled")
            .ok_or_else(|| anyhow::anyhow!("missing subscription"))?;
        assert!(card.detail.contains("Configuration changed"));
        assert!(card.detail.contains("bug"));
        assert!(card.actions.is_empty());
        let disabled_base = definitions(&catalog)?;
        editable.subscriptions.clear();
        replace_definitions(&mut catalog, &disabled_base, &definitions(&editable)?)?;
        assert!(catalog.subscription_refreshes.is_empty());
        Ok(())
    }

    #[test]
    fn editor_rejects_invalid_json_without_mutation() -> anyhow::Result<()> {
        let mut catalog = Catalog::default();
        let base = definitions(&catalog)?;
        assert!(replace_definitions(&mut catalog, &base, "broken").is_err());
        assert_eq!(definitions(&catalog)?, base);
        Ok(())
    }

    #[test]
    fn linked_state_is_validated_and_summary_is_not_an_approval() -> anyhow::Result<()> {
        use rexcode_teams::{Finding, Plan, Review, RunStatus, Severity, Task, TaskState};
        let dir = tempfile::tempdir()?;
        let run_id = "run-demo";
        let run_dir = dir.path().join(run_id);
        std::fs::create_dir(&run_dir)?;
        let run_path = run_dir.join("state.json");
        let review = Review {
            revision: "base".into(),
            accepted: false,
            findings: vec![Finding {
                severity: Severity::High,
                file: "src/lib.rs".into(),
                reproduction: "test".into(),
                impact: "test".into(),
            }],
        };
        let state = State {
            version: 1,
            id: run_id.into(),
            repo: dir.path().to_owned(),
            plan: Plan {
                goal: "Example".into(),
                target: None,
                max_writers: 1,
                timeout_seconds: 60,
                checks: vec![],
                tasks: vec![Task {
                    id: "verify".into(),
                    files: vec!["src/".into()],
                    depends_on: vec![],
                    prompt: "Verify".into(),
                    checks: vec![vec!["cargo".into(), "test".into()]],
                    commit: None,
                }],
            },
            target: "main".into(),
            base: "base".into(),
            digest: "digest".into(),
            approved: None,
            status: RunStatus::Planned,
            message: None,
            plan_review: review,
            tasks: [("verify".into(), TaskState::default())]
                .into_iter()
                .collect(),
            integration: None,
            attempts: 0,
        };
        std::fs::write(&run_path, serde_json::to_vec(&state)?)?;
        let summary = run_summary(&read_run(dir.path(), run_id)?);
        assert!(summary.contains("Planned"));
        assert!(summary.contains("0/1 tasks done"));
        assert!(summary.contains("1 reported findings"));
        assert!(summary.contains("1 reviews awaiting acceptance"));
        assert!(read_run(dir.path(), "../escape").is_err());
        std::fs::write(run_path, "malformed")?;
        assert!(read_run(dir.path(), run_id).is_err());
        Ok(())
    }

    #[test]
    fn event_and_trigger_have_distinct_labels() {
        assert_eq!(trigger_label(&Trigger::Manual), "Manual proposal");
        assert_eq!(
            trigger_label(&Trigger::Schedule {
                interval_seconds: 60
            }),
            "Every 60 seconds",
        );
        assert_eq!(
            event_label(&WorkflowEvent::Manual {
                request_id: "example".into()
            }),
            "Manual request example"
        );
    }
}
