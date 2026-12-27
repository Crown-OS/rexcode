use anyhow::{Context, ensure};
use rexcode_protocol::{Request, Response};
use rexcode_ui::Controller;
use rexcode_ui::index::Index;
use rexcode_ui::present::Snapshot;
use rexcode_ui::worker::Transport;

struct Silent;

impl Transport for Silent {
    fn send(&self, _request: &Request) -> anyhow::Result<Response> {
        anyhow::bail!("offline")
    }
}

#[test]
fn task_cards_show_only_reported_fields() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let run = directory.path().join("run.json");
    std::fs::write(
        &run,
        r#"{"tasks":[
            {"id":"a","title":"A","status":"running","owner":"w3","dependencies":["x","y"]},
            {"id":"a","title":"B","status":"blocked","critiques":[]}
        ]}"#,
    )?;
    let index = Index::new(directory.path().join("list.json"));
    let controller = Controller::new(Silent, index, Some(run.into_os_string()))?;
    let snapshot = Snapshot::of(&controller);

    assert_eq!(snapshot.chrome.heading, "Dashboard");
    assert_eq!(snapshot.chrome.summary, "2 tasks · 1 running · 1 blocked");
    assert_eq!(snapshot.chrome.board_message, "");
    let [first, second] = snapshot.tasks.as_slice() else {
        anyhow::bail!("expected two cards");
    };
    assert_eq!(first.details, "Owner: w3\nDepends on: x, y");
    assert_eq!(second.details, "Critiques: none");
    ensure!(first.position != second.position, "keys must differ");
    Ok(())
}

#[test]
fn a_chat_awaiting_the_daemon_is_not_presented_as_empty() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let index = Index::new(directory.path().join("list.json"));
    let mut controller = Controller::new(Silent, index, None)?;
    controller.create("new");
    let snapshot = Snapshot::of(&controller);

    let chat = snapshot.chats.first().context("no chat")?;
    assert!(chat.selected);
    assert_eq!(chat.title, "Loading…");
    assert_eq!(snapshot.chrome.transcript_hint, "Waiting for the daemon…");
    assert_eq!(snapshot.chrome.activity, "Sending…");
    assert!(!snapshot.chrome.can_send && !snapshot.chrome.can_interrupt);
    Ok(())
}
