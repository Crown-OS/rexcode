//! The MCP server list: its file, and the real page without a window.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::sync::mpsc;

use anyhow::{Context, bail};
use crownui::ext::Ui;
use crownui::prelude::Size;
use rexcode_protocol::{Request, Response};
use rexcode_ui::Controller;
use rexcode_ui::index::Index;
use rexcode_ui::ui::mcp::{Registry, Server};
use rexcode_ui::ui::{Store, root_with_preferences};
use rexcode_ui::worker::Transport;
use semantics::{Role, SemanticId, UiAction};
use view::{TaskExecutor, TaskFuture, TaskId};

const FILE: &str = "ui-mcp-servers.json";

fn server(name: &str) -> Server {
    Server {
        name: name.into(),
        command: "mcp-server".into(),
        args: vec!["--token".into(), "hunter2".into()],
        timeout_secs: 30,
        enabled: true,
    }
}

fn add(registry: &Registry, server: Server) -> anyhow::Result<Vec<Server>> {
    registry.change(&[], |servers| {
        servers.push(server);
        Ok(())
    })
}

#[test]
fn the_list_is_private_and_survives_a_reload() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("state").join(FILE);
    let registry = Registry::at(&path);
    assert!(registry.load()?.is_empty());
    add(&registry, server("files"))?;
    assert_eq!(registry.load()?, [server("files")]);
    assert_eq!(fs::metadata(&path)?.permissions().mode() & 0o777, 0o600);
    assert!(!server("files").shown().contains("hunter2"));
    assert!(!format!("{:?}", server("files")).contains("hunter2"));
    Ok(())
}

#[test]
fn invalid_entries_change_nothing() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let registry = Registry::at(directory.path().join(FILE));
    add(&registry, server("files"))?;
    let bad = [
        server("FILES"),
        server(""),
        server("has space"),
        Server {
            command: " ".into(),
            ..server("a")
        },
        Server {
            args: vec!["a\nb".into()],
            ..server("b")
        },
        Server {
            timeout_secs: 0,
            ..server("c")
        },
        Server {
            timeout_secs: 601,
            ..server("d")
        },
    ];
    for entry in bad {
        assert!(add(&registry, entry.clone()).is_err(), "{entry:?}");
    }
    assert_eq!(registry.load()?, [server("files")]);
    Ok(())
}

#[test]
fn a_damaged_file_is_kept_and_not_quoted() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join(FILE);
    let damaged = r#"{"version":1,"servers":"hunter2"}"#;
    fs::write(&path, damaged)?;
    let registry = Registry::at(&path);
    let error = registry.load().err().context("loaded")?;
    assert!(!format!("{error:#}").contains("hunter2"));
    assert!(add(&registry, server("files")).is_err());
    assert_eq!(fs::read_to_string(&path)?, damaged);
    Ok(())
}

struct Offline;

impl Transport for Offline {
    fn send(&self, _request: &Request) -> anyhow::Result<Response> {
        bail!("daemon offline")
    }
}

struct Timers(mpsc::Sender<TaskId>);

impl TaskExecutor for Timers {
    fn spawn(&mut self, id: TaskId, _future: TaskFuture) {
        let _ = self.0.send(id);
    }

    fn cancel(&mut self, _id: TaskId) {}
}

fn find(ui: &mut Ui, role: Role, name: &str) -> Option<SemanticId> {
    // Without frames, a resize is what marks the semantic tree stale.
    let width = if ui.viewport().width > 1100.0 {
        1100.0
    } else {
        1101.0
    };
    ui.set_viewport(Size::new(width, 900.0));
    let tree = ui.semantic_tree();
    let mut stack: Vec<SemanticId> = tree.root().into_iter().collect();
    while let Some(id) = stack.pop() {
        let node = tree.get(id)?;
        if node.role == role && node.name.as_deref() == Some(name) {
            return Some(id);
        }
        stack.extend(node.children.iter().copied());
    }
    None
}

fn perform(ui: &mut Ui, role: Role, name: &str, action: &UiAction) -> anyhow::Result<()> {
    let id = find(ui, role, name).with_context(|| format!("no {name}"))?;
    ui.perform(id, action)?;
    Ok(())
}

fn click(ui: &mut Ui, name: &str) -> anyhow::Result<()> {
    perform(ui, Role::Button, name, &UiAction::Click)
}

fn enter(ui: &mut Ui, field: &str, text: &str) -> anyhow::Result<()> {
    let text = text.to_owned();
    perform(ui, Role::TextField, field, &UiAction::TypeText { text })
}

#[test]
fn the_page_adds_disables_and_removes_a_server() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let index = Index::new(directory.path().join("list.json"));
    let registry = Registry::at(directory.path().join(FILE));
    let mut ui = Ui::new(root_with_preferences(
        move || Controller::new(Offline, index, None),
        Store::at(directory.path().join("appearance.json")),
    ));
    let (sender, timers) = mpsc::channel();
    ui.set_task_executor(Box::new(Timers(sender)));
    ui.complete_task(timers.try_recv()?, Box::new(()));

    click(&mut ui, "MCP")?;
    assert!(!directory.path().join(FILE).exists());

    enter(&mut ui, "Server name", "files")?;
    enter(&mut ui, "Server command", "mcp-server --token hunter2")?;
    click(&mut ui, "Add server")?;
    assert_eq!(registry.load()?, [server("files")]);

    click(&mut ui, "Disable files")?;
    assert!(registry.load()?.iter().all(|server| !server.enabled));
    click(&mut ui, "Enable files")?;
    assert!(registry.load()?.iter().all(|server| server.enabled));

    click(&mut ui, "Remove files")?;
    assert!(registry.load()?.is_empty());
    assert!(find(&mut ui, Role::Button, "Remove files").is_none());
    Ok(())
}

#[test]
fn discovery_requires_enabled_server_and_never_calls_tools() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let log = dir.path().join("requests");
    let program = dir.path().join("fixture");
    fs::write(
        &program,
        r#"read_request() { IFS= read -r line || exit 1; printf '%s\n' "$line" >> "$1"; }
read_request "$1"
echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-11-25","capabilities":{"tools":{}},"serverInfo":{"name":"mock","version":"1"}}}'
read_request "$1"
read_request "$1"
echo '{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"echo","inputSchema":{"type":"object"}}]}}'
"#,
    )?;
    let mut server = Server {
        name: "fixture".to_owned(),
        command: "sh".to_owned(),
        args: vec![program.display().to_string(), log.display().to_string()],
        timeout_secs: 3,
        enabled: false,
    };
    assert!(server.discover().is_err());
    assert!(!log.exists());
    server.enabled = true;
    assert_eq!(server.discover()?, 1);
    let requests = fs::read_to_string(log)?;
    assert!(requests.contains("tools/list"));
    assert!(!requests.contains("tools/call"));
    Ok(())
}
