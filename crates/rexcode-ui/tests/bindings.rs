//! Each chat shows the agent its own history binds it to.

use std::sync::mpsc;
use std::time::{Duration, Instant};

use anyhow::{Context, bail, ensure};
use crownui::ext::Ui;
use crownui::prelude::Size;
use rexcode_protocol::*;
use rexcode_ui::Controller;
use rexcode_ui::index::Index;
use rexcode_ui::model::Model;
use rexcode_ui::present::binding_label;
use rexcode_ui::worker::{Transport, Update};
use semantics::{Role, SemanticId, UiAction};
use view::{TaskExecutor, TaskFuture, TaskId};

fn id(number: u32) -> anyhow::Result<ConversationId> {
    Ok(format!("{number:032x}").parse()?)
}

fn bound(title: &str, provider: &str, model: Option<&str>) -> Event {
    Event::BoundConversationCreated {
        title: title.into(),
        binding: ModelBinding {
            provider: provider.into(),
            model: model.map(str::to_owned),
        },
    }
}

fn created(conversation: ConversationId, event: Event) -> EventEnvelope {
    EventEnvelope {
        version: PROTOCOL_VERSION,
        conversation,
        sequence: Sequence(1),
        event,
    }
}

#[test]
fn labels_come_from_replay_and_keep_unknown_and_default_apart() -> anyhow::Result<()> {
    let cases = [
        (
            Some(bound("a", "claude", Some("sonnet"))),
            "Claude · sonnet",
        ),
        (Some(bound("b", "codex", None)), "Codex · default model"),
        (
            Some(bound("c", "other", Some("m\n\x1b[31m1"))),
            "other · m 1",
        ),
        (
            Some(Event::ConversationCreated { title: "d".into() }),
            "Daemon default",
        ),
        (None, "Agent unknown"),
    ];
    for (number, (event, label)) in (1..).zip(cases) {
        let chat = id(number)?;
        let mut model = Model::new([chat]);
        let shown = |model: &Model| model.conversation(chat).map(binding_label);
        assert_eq!(shown(&model).as_deref(), Some("Agent unknown"));
        let events = event.map(|event| created(chat, event));
        model.apply(Update::Polled {
            conversation: chat,
            result: Ok(Response::Replay(Replay::Events(
                events.into_iter().collect(),
            ))),
        });
        assert_eq!(shown(&model).as_deref(), Some(label));
    }
    Ok(())
}

struct Daemon;

impl Transport for Daemon {
    fn send(&self, request: &Request) -> anyhow::Result<Response> {
        let Request::Subscribe {
            conversation,
            after,
            ..
        } = request
        else {
            bail!("read only");
        };
        let event = if *conversation == id(1)? {
            bound("First", "claude", Some("sonnet"))
        } else {
            bound("Second", "codex", None)
        };
        let events = (*after == Sequence::START).then(|| created(*conversation, event));
        Ok(Response::Replay(Replay::Events(
            events.into_iter().collect(),
        )))
    }
}

struct Timers(mpsc::Sender<TaskId>);

impl TaskExecutor for Timers {
    fn spawn(&mut self, id: TaskId, _future: TaskFuture) {
        let _ = self.0.send(id);
    }

    fn cancel(&mut self, _id: TaskId) {}
}

fn nodes(ui: &mut Ui) -> Vec<(SemanticId, Role, String)> {
    // Without frames, a resize is what marks the semantic tree stale.
    for size in [800.0, 801.0] {
        ui.set_viewport(Size::new(size, size));
    }
    let tree = ui.semantic_tree();
    let mut stack: Vec<SemanticId> = tree.root().into_iter().collect();
    let mut found = Vec::new();
    while let Some(id) = stack.pop() {
        if let Some(node) = tree.get(id) {
            if let Some(name) = &node.name {
                found.push((id, node.role, name.clone()));
            }
            stack.extend(node.children.iter().copied());
        }
    }
    found
}

fn count(ui: &mut Ui, name: &str) -> usize {
    nodes(ui)
        .iter()
        .filter(|(_, role, found)| *role == Role::Text && found == name)
        .count()
}

#[test]
fn header_sidebar_and_palette_show_each_chats_own_binding() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let index = Index::new(directory.path().join("list.json"));
    let (first, second) = (id(1)?, id(2)?);
    let mut ui = Ui::new(rexcode_ui::ui::root_with_preferences(
        move || {
            let mut controller = Controller::new(Daemon, index, None)?;
            controller.open(second);
            controller.open(first);
            Ok(controller)
        },
        rexcode_ui::ui::Store::in_memory(),
    ));
    let (sender, timers) = mpsc::channel();
    ui.set_task_executor(Box::new(Timers(sender)));

    let deadline = Instant::now() + Duration::from_secs(5);
    // The selected chat is in the header and the sidebar.
    while count(&mut ui, "Claude · sonnet") != 2 || count(&mut ui, "Codex · default model") != 1 {
        ensure!(Instant::now() < deadline, "bindings never showed");
        std::thread::sleep(Duration::from_millis(5));
        ui.complete_task(timers.try_recv()?, Box::new(()));
    }

    let search = nodes(&mut ui)
        .into_iter()
        .find(|(_, role, name)| *role == Role::Button && name == "Search")
        .context("no search button")?
        .0;
    ui.perform(search, &UiAction::Click)?;
    let mut layout = view::LayoutState::new(taffy_layout::TaffyEngine::new());
    let mut text = view::TextCache::new(graphics::RecordingTextSystem);
    for frame in 1..=5 {
        ui.update(Duration::from_millis(frame * 16));
        ui.layout(&mut layout, &mut text);
        let _ = ui.take_frame();
        text.finish_frame();
    }
    assert_eq!(count(&mut ui, "Claude · sonnet"), 3);
    assert_eq!(count(&mut ui, "Codex · default model"), 2);
    assert!(
        nodes(&mut ui)
            .iter()
            .any(|(_, role, name)| *role == Role::Button && name == "Open chat Second")
    );
    Ok(())
}
