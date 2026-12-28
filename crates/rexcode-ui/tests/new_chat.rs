//! New chat preferences: kept per project, across launches.

use std::fs;
use std::path::Path;

use anyhow::bail;
use rexcode_protocol::{Request, Response};
use rexcode_ui::Controller;
use rexcode_ui::index::Index;
use rexcode_ui::new_chat::{Agent, Choice};
use rexcode_ui::worker::Transport;

struct Offline;

impl Transport for Offline {
    fn send(&self, _request: &Request) -> anyhow::Result<Response> {
        bail!("daemon offline")
    }
}

fn launch(directory: &Path) -> anyhow::Result<Controller> {
    let index = Index::new(directory.join("list.json"));
    Ok(Controller::new(Offline, index, None)?.with_project(directory))
}

fn choice(agent: Agent, model: &str) -> Choice {
    Choice {
        agent: Some(agent),
        model: model.into(),
    }
}

#[test]
fn each_project_keeps_its_own_choice_across_launches() -> anyhow::Result<()> {
    let state = tempfile::tempdir()?;
    let (one, two) = (tempfile::tempdir()?, tempfile::tempdir()?);
    let mut controller = launch(state.path())?;
    let (first, second) = controller.change_projects(|registry| {
        let mut add = |path: &Path| registry.add(&path.to_string_lossy(), "");
        Ok((add(one.path())?.0, add(two.path())?.0))
    })?;

    assert_eq!(controller.new_chat_choice()?, (None, Choice::default()));
    controller.remember_new_chat(None, choice(Agent::Mock, ""));
    controller.remember_new_chat(Some(first), choice(Agent::Claude, "  sonnet "));
    controller.remember_new_chat(Some(second), choice(Agent::Codex, "gpt"));
    drop(controller);

    let mut controller = launch(state.path())?;
    assert_eq!(
        controller.new_chat_choice()?,
        (None, choice(Agent::Mock, ""))
    );
    controller.switch_project(one.path())?;
    assert_eq!(
        controller.new_chat_choice()?,
        (Some(first), choice(Agent::Claude, "sonnet"))
    );
    controller.switch_project(two.path())?;
    assert_eq!(
        controller.new_chat_choice()?,
        (Some(second), choice(Agent::Codex, "gpt"))
    );
    Ok(())
}

#[test]
fn a_damaged_file_or_bad_model_name_replaces_nothing() -> anyhow::Result<()> {
    let state = tempfile::tempdir()?;
    let mut controller = launch(state.path())?;
    controller.remember_new_chat(None, choice(Agent::Claude, "kept"));
    controller.remember_new_chat(None, choice(Agent::Claude, "two\nlines"));
    assert!(controller.error().is_some());
    assert_eq!(
        controller.new_chat_choice()?.1,
        choice(Agent::Claude, "kept")
    );

    let file = state.path().join("list.newchat");
    fs::write(&file, "not json")?;
    assert!(controller.new_chat_choice().is_err());
    controller.remember_new_chat(None, choice(Agent::Claude, ""));
    assert_eq!(fs::read_to_string(file)?, "not json");
    Ok(())
}

#[test]
fn the_selected_model_is_part_of_the_submitted_command() -> anyhow::Result<()> {
    use rexcode_protocol::{Command, CommandEnvelope};
    use rexcode_ui::{model::Model, worker::Job};
    let mut model = Model::default();
    let command = "00000000000000000000000000000001".parse()?;
    let job = model.create_with_choice(command, "try", &choice(Agent::Codex, " o9 "))?;
    let Job::Submit {
        request:
            Request::Submit(CommandEnvelope {
                command: Command::CreateBoundConversation { binding, .. },
                ..
            }),
        ..
    } = job
    else {
        bail!("missing model binding");
    };
    assert_eq!(binding.provider, "codex");
    assert_eq!(binding.model.as_deref(), Some("o9"));
    assert!(choice(Agent::Mock, "o9").binding().is_err());
    assert!(choice(Agent::Claude, "--resume").binding().is_err());
    Ok(())
}

#[test]
fn quick_create_respects_the_saved_provider_and_never_falls_back_on_corruption()
-> anyhow::Result<()> {
    use rexcode_protocol::{Command, CommandEnvelope};
    use std::sync::mpsc;
    use std::time::Duration;
    struct Capture(mpsc::Sender<Command>);
    impl Transport for Capture {
        fn send(&self, request: &Request) -> anyhow::Result<Response> {
            if let Request::Submit(envelope) = request {
                let CommandEnvelope { command, .. } = envelope;
                self.0.send(command.clone())?;
            }
            bail!("offline")
        }
    }
    let state = tempfile::tempdir()?;
    let (tx, rx) = mpsc::channel();
    let mut controller = Controller::new(
        Capture(tx),
        Index::new(state.path().join("list.json")),
        None,
    )?
    .with_project(state.path());
    let picked = choice(Agent::Claude, "sonnet");
    controller.remember_new_chat(None, picked.clone());
    controller.create("Quick");
    let Command::CreateBoundConversation { title, binding } =
        rx.recv_timeout(Duration::from_secs(5))?
    else {
        bail!("quick create lost its model")
    };
    assert_eq!(title, "Quick");
    assert_eq!(Some(binding), picked.binding()?);
    let before = controller.model().selected();
    fs::write(state.path().join("list.newchat"), "broken")?;
    controller.create("Refuse");
    assert_eq!(controller.model().selected(), before);
    assert!(controller.error().is_some());
    Ok(())
}
