//! The MCP page: a local list of stdio servers.
//!
//! The Rexcode MCP runtime has no configuration file of its own. It takes
//! `-- COMMAND [ARG...]` and a timeout of 1 to 600 seconds, so an entry holds
//! exactly that. Only an explicit discovery request starts a local server.
//!
//! Arguments can carry secrets. The file is readable only by its owner, and
//! the page shows commands only after [`redact`].

use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

/// Kept by the worker even when the page which launched it disappears.
struct Discovery(Arc<AtomicBool>);

impl Discovery {
    fn acquire(active: &Arc<AtomicBool>) -> Option<Self> {
        active
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .ok()
            .map(|_| Self(active.clone()))
    }
}
impl Drop for Discovery {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

use anyhow::{Context, anyhow, bail, ensure};
use crownui::prelude::*;
use serde::{Deserialize, Serialize};

use super::theme::preferences::Store;
use super::theme::{Look, tone};
use super::{App, accented};

const FILE_NAME: &str = "ui-mcp-servers.json";
const VERSION: u32 = 1;
const MAX_FILE_BYTES: u64 = 256 * 1024;
const MAX_SERVERS: usize = 64;
const MAX_NAME: usize = 64;
const MAX_ARGUMENTS: usize = 64;
const MAX_WORD_BYTES: usize = 4096;
const DEFAULT_TIMEOUT_SECS: u64 = 30;
const MASK: &str = "••••";

/// One local server speaking MCP over stdio.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Server {
    pub name: String,
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default = "default_timeout")]
    pub timeout_secs: u64,
    #[serde(default = "default_enabled")]
    pub enabled: bool,
}

/// Never prints the command line, which may hold secrets.
impl std::fmt::Debug for Server {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Server")
            .field("name", &self.name)
            .field("enabled", &self.enabled)
            .finish_non_exhaustive()
    }
}

fn default_timeout() -> u64 {
    DEFAULT_TIMEOUT_SECS
}

fn default_enabled() -> bool {
    true
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    version: u32,
    servers: Vec<Server>,
}

fn check_word(word: &str) -> anyhow::Result<()> {
    ensure!(word.len() <= MAX_WORD_BYTES, "An argument is too long.");
    ensure!(
        !word.chars().any(char::is_control),
        "Commands and arguments cannot contain control characters."
    );
    Ok(())
}

impl Server {
    /// Handshake and discover capabilities. Never issue a tool call here.
    pub fn discover(&self) -> anyhow::Result<usize> {
        self.validate()?;
        ensure!(self.enabled, "Server disabled");
        let mut command = std::process::Command::new(&self.command);
        command.args(&self.args);
        let limits = rexcode_mcp::Limits {
            timeout: std::time::Duration::from_secs(self.timeout_secs),
            ..Default::default()
        };
        let mut client = rexcode_mcp::Client::connect(command, limits)?;
        Ok(client.list_tools()?.len())
    }

    fn validate(&self) -> anyhow::Result<()> {
        ensure!(
            (1..=MAX_NAME).contains(&self.name.len())
                && self
                    .name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'),
            "A name is 1 to {MAX_NAME} letters, digits, - or _."
        );
        ensure!(!self.command.trim().is_empty(), "Enter a command.");
        ensure!(self.args.len() <= MAX_ARGUMENTS, "Too many arguments.");
        check_word(&self.command)?;
        self.args.iter().try_for_each(|word| check_word(word))?;
        ensure!(
            (1..=600).contains(&self.timeout_secs),
            "The timeout is 1 to 600 seconds."
        );
        Ok(())
    }

    /// The command line with likely secrets masked.
    pub fn shown(&self) -> String {
        let mut words = vec![self.command.clone()];
        words.extend(self.args.iter().cloned());
        redact(&words).join(" ")
    }
}

fn validate(servers: &[Server]) -> anyhow::Result<()> {
    ensure!(
        servers.len() <= MAX_SERVERS,
        "No more than {MAX_SERVERS} servers can be kept."
    );
    for (index, server) in servers.iter().enumerate() {
        server.validate()?;
        ensure!(
            !servers[..index]
                .iter()
                .any(|other| other.name.eq_ignore_ascii_case(&server.name)),
            "A server named {} already exists.",
            server.name
        );
    }
    Ok(())
}

/// Splits a command line at spaces, keeping quoted text together. Nothing is
/// expanded and backslashes are ordinary characters: no shell is involved.
pub fn split_command(line: &str) -> anyhow::Result<Vec<String>> {
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut quote = None;
    for c in line.chars() {
        match quote {
            Some(end) if c == end => quote = None,
            Some(_) => word.get_or_insert_default().push(c),
            None if c == '"' || c == '\'' => {
                quote = Some(c);
                word.get_or_insert_default();
            }
            None if c.is_whitespace() => words.extend(word.take()),
            None => word.get_or_insert_default().push(c),
        }
    }
    ensure!(quote.is_none(), "A quote is not closed.");
    words.extend(word);
    Ok(words)
}

/// Whether a flag, variable or header name suggests that its value is secret.
fn names_secret(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    [
        "token",
        "key",
        "secret",
        "passw",
        "pwd",
        "auth",
        "credential",
        "cookie",
        "header",
        "bearer",
        "database-url",
        "connection",
    ]
    .iter()
    .any(|part| name.contains(part))
        || name == "-h"
        || name == "-p"
}

/// Whether a word looks like a secret by itself.
fn looks_secret(word: &str) -> bool {
    const PREFIXES: [&str; 8] = [
        "sk-",
        "ghp_",
        "gho_",
        "github_pat_",
        "glpat-",
        "xox",
        "AKIA",
        "eyJ",
    ];
    if PREFIXES.iter().any(|prefix| word.starts_with(prefix)) {
        return true;
    }
    // A long opaque run of mixed letters and digits. Paths, packages and URLs
    // contain other punctuation.
    word.len() >= 24
        && word
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-+=".contains(&b))
        && word.bytes().any(|b| b.is_ascii_digit())
        && word.bytes().any(|b| b.is_ascii_alphabetic())
}

/// Masks likely secrets in a command line. This is a guess from names and
/// shapes, so an unusual secret can get through.
pub fn redact(words: &[String]) -> Vec<String> {
    let mut hide_next = false;
    words
        .iter()
        .map(|word| {
            let hidden = std::mem::take(&mut hide_next);
            // Quoted headers and shell snippets arrive as one word.
            if word.chars().any(char::is_whitespace) {
                return MASK.to_owned();
            }
            if let Some((scheme, rest)) = word.split_once("://") {
                let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
                let (authority, tail) = rest.split_at(end);
                let host = authority.rsplit_once('@').map(|(_, host)| host);
                let query = tail.find(['?', '#']);
                let path = &tail[..query.unwrap_or(tail.len())];
                let secret_path = path.split('/').any(looks_secret);
                if hidden || word.starts_with('-') && names_secret(scheme) {
                    return MASK.to_owned();
                }
                return format!(
                    "{scheme}://{}{}{}{}",
                    host.map_or(String::new(), |_| format!("{MASK}@")),
                    host.unwrap_or(authority),
                    if secret_path { "/••••" } else { path },
                    query.map_or("", |_| "?••••"),
                );
            }
            if let Some((name, value)) = word.split_once('=') {
                // `NAME=value` and `--flag=value`.
                return if names_secret(name) || looks_secret(value) || value.contains("://") {
                    format!("{name}={MASK}")
                } else {
                    word.clone()
                };
            }
            if word.starts_with('-') {
                hide_next = names_secret(word);
                return word.clone();
            }
            if word.ends_with(':') && names_secret(word) || word.eq_ignore_ascii_case("bearer") {
                hide_next = true;
                return word.clone();
            }
            if hidden || looks_secret(word) {
                MASK.to_owned()
            } else {
                word.clone()
            }
        })
        .collect()
}

/// The file holding the list, if it is kept at all.
#[derive(Debug, Default)]
pub struct Registry {
    path: Option<PathBuf>,
}

impl Registry {
    pub fn at(path: impl Into<PathBuf>) -> Self {
        Self {
            path: Some(path.into()),
        }
    }

    /// Kept in the same directory as the appearance preferences.
    pub(super) fn beside(store: &Store) -> Self {
        Self {
            path: store.sibling(FILE_NAME),
        }
    }

    /// A missing file is an empty list. A damaged one is an error, and errors
    /// never quote the file, which may hold secrets.
    pub fn load(&self) -> anyhow::Result<Vec<Server>> {
        let Some(path) = &self.path else {
            return Ok(Vec::new());
        };
        match fs::metadata(path) {
            Ok(metadata) => ensure!(metadata.is_file(), "The MCP server list is not a file."),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error).context("cannot read the MCP server list"),
        }
        let mut bytes = Vec::new();
        fs::File::open(path)
            .and_then(|file| file.take(MAX_FILE_BYTES + 1).read_to_end(&mut bytes))
            .context("cannot read the MCP server list")?;
        ensure!(
            bytes.len() as u64 <= MAX_FILE_BYTES,
            "The MCP server list is too large."
        );
        let document: Document = serde_json::from_slice(&bytes).map_err(|error| {
            anyhow!(
                "Invalid MCP server list {} at line {}, column {}.",
                path.display(),
                error.line(),
                error.column()
            )
        })?;
        if document.version != VERSION {
            bail!("The MCP server list has an unsupported version.");
        }
        validate(&document.servers)?;
        Ok(document.servers)
    }

    /// Applies `edit` to the list as it is on disk now, so that another
    /// window's changes survive. `current` stands in when nothing is kept.
    pub fn change(
        &self,
        current: &[Server],
        edit: impl FnOnce(&mut Vec<Server>) -> anyhow::Result<()>,
    ) -> anyhow::Result<Vec<Server>> {
        // Keep a stable sibling lock across the atomic rename. Do not wait
        // on another process while handling input on the main thread.
        let _guard = self
            .path
            .as_ref()
            .map(|path| -> anyhow::Result<_> {
                if let Some(parent) = path.parent() {
                    fs::create_dir_all(parent)?;
                }
                let file = fs::OpenOptions::new()
                    .create(true)
                    .truncate(false)
                    .read(true)
                    .write(true)
                    .mode(0o600)
                    .open(path.with_extension("mcp.lock"))?;
                file.try_lock()
                    .context("MCP settings are being edited in another window. Try again.")?;
                Ok(file)
            })
            .transpose()?;
        let mut servers = match self.path {
            Some(_) => self.load()?,
            None => current.to_vec(),
        };
        edit(&mut servers)?;
        validate(&servers)?;
        if let Some(path) = &self.path {
            save(path, &servers)?;
        }
        Ok(servers)
    }
}

fn save(path: &Path, servers: &[Server]) -> anyhow::Result<()> {
    let bytes = serde_json::to_vec_pretty(&Document {
        version: VERSION,
        servers: servers.to_vec(),
    })?;
    // Never write what `load` would refuse.
    ensure!(
        bytes.len() as u64 <= MAX_FILE_BYTES,
        "The MCP server list would be too large."
    );
    let parent = path.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(parent).context("cannot create the state directory")?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.write_all(&bytes)?;
    file.as_file().sync_all()?;
    file.persist(path)
        .context("cannot save the MCP server list")?;
    fs::File::open(parent)?.sync_all()?;
    Ok(())
}

/// What a row draws. It never holds the unredacted command.
#[derive(Clone, PartialEq, Eq)]
struct Item {
    name: String,
    command: String,
    enabled: bool,
}

#[derive(Clone, Copy)]
struct Page {
    look: Signal<Look>,
    items: Signal<Vec<Item>>,
    message: Signal<String>,
    busy: Signal<bool>,
    servers: Signal<Vec<Server>>,
}

impl Page {
    fn show(self, cx: &mut Cx, servers: &[Server]) {
        self.servers.set(cx, servers.to_vec());
        self.items.set(
            cx,
            servers
                .iter()
                .map(|server| Item {
                    name: server.name.clone(),
                    command: server.shown(),
                    enabled: server.enabled,
                })
                .collect(),
        );
    }
}

/// Runs one change and shows its result. Returns whether it was made.
fn apply(
    cx: &mut Cx,
    app: &App,
    page: Page,
    edit: impl FnOnce(&mut Vec<Server>) -> anyhow::Result<()>,
) -> bool {
    let result = app.mcp.registry.change(&app.mcp.unsaved.borrow(), edit);
    match result {
        Ok(servers) => {
            page.message.set(cx, String::new());
            page.show(cx, &servers);
            *app.mcp.unsaved.borrow_mut() = servers;
            true
        }
        Err(error) => {
            page.message.set(cx, format!("{error:#}"));
            false
        }
    }
}

/// What the window keeps while other screens show.
#[derive(Default)]
pub(super) struct State {
    discovery: Arc<AtomicBool>,
    registry: Registry,
    /// The list, for a window that keeps nothing on disk.
    unsaved: std::cell::RefCell<Vec<Server>>,
}

impl State {
    pub(super) fn beside(store: &Store) -> Self {
        Self {
            discovery: Default::default(),
            registry: Registry::beside(store),
            unsaved: Default::default(),
        }
    }

    /// Reads the list without writing anything.
    fn servers(&self) -> anyhow::Result<Vec<Server>> {
        match self.registry.path {
            Some(_) => self.registry.load(),
            None => Ok(self.unsaved.borrow().clone()),
        }
    }
}

fn item_key(item: &Item) -> String {
    item.name.clone()
}

fn discovery_button(page: Page, item: Signal<Item>, active: Arc<AtomicBool>) -> impl View {
    let name = move |rt: &mut Runtime| item.with(rt, |i| i.name.clone());
    button("Run discovery")
        .label(bind(move |rt| format!("Run discovery for {}", name(rt))))
        .disabled(bind(move |rt| {
            page.busy.get(rt) || !item.with(rt, |i| i.enabled)
        }))
        .on_click(move |cx, _| {
            if page.busy.with_untracked(cx, |busy| *busy) {
                return;
            }
            let target = item.with_untracked(cx, |i| i.name.clone());
            let Some(server) = page.servers.with_untracked(cx, |servers| {
                servers
                    .iter()
                    .find(|s| s.name == target && s.enabled)
                    .cloned()
            }) else {
                return;
            };
            let Some(permit) = Discovery::acquire(&active) else {
                page.message
                    .set(cx, "Discovery is already running in this window.".into());
                return;
            };
            page.busy.set(cx, true);
            page.message
                .set(cx, format!("Discovering tools on {target}…"));
            cx.spawn(
                async move {
                    tokio::task::spawn_blocking(move || {
                        let _permit = permit;
                        server.discover().ok()
                    })
                    .await
                    .ok()
                    .flatten()
                },
                move |cx, count| {
                    page.busy.set(cx, false);
                    page.message.set(
                        cx,
                        match count {
                            Some(n) => format!("{target} offered {n} tools."),
                            None => format!(
                                "Could not list tools on {target}. Check its command and timeout."
                            ),
                        },
                    );
                },
            );
        })
}

fn row(app: App, page: Page, item: Signal<Item>) -> impl View {
    let look = page.look;
    let toggle = app.clone();
    let active = app.mcp.discovery.clone();
    let name = move |rt: &mut Runtime| item.with(rt, |i| i.name.clone());
    vstack(
        hstack((
            vstack((
                text(bind(name)).font_semibold().truncate(),
                text(bind(move |rt| item.with(rt, |i| i.command.clone())))
                    .text_size(12.0)
                    .text_color(tone(look, |p| p.muted))
                    .truncate(),
            ))
            .items_stretch()
            .gap(2.0)
            .flex_1()
            .min_w(0.0),
            discovery_button(page, item, active),
            button(bind(move |rt| {
                if item.with(rt, |i| i.enabled) {
                    "Enabled".to_owned()
                } else {
                    "Disabled".to_owned()
                }
            }))
            .label(bind(move |rt| {
                item.with(rt, |i| {
                    let action = if i.enabled { "Disable" } else { "Enable" };
                    format!("{action} {}", i.name)
                })
            }))
            .shrink(0.0)
            .bg(tone(look, |p| p.raised))
            .on_click(move |cx, _| {
                let (name, enabled) = item.with_untracked(cx, |i| (i.name.clone(), i.enabled));
                apply(cx, &toggle, page, |servers| {
                    let server = servers
                        .iter_mut()
                        .find(|server| server.name == name)
                        .context("That server is no longer in the list.")?;
                    server.enabled = !enabled;
                    Ok(())
                });
            }),
            button("Remove")
                .label(bind(move |rt| format!("Remove {}", name(rt))))
                .shrink(0.0)
                .bg(tone(look, |p| p.raised))
                .on_click(move |cx, _| {
                    let name = item.with_untracked(cx, |i| i.name.clone());
                    apply(cx, &app, page, |servers| {
                        servers.retain(|server| server.name != name);
                        Ok(())
                    });
                }),
        ))
        .items_center()
        .gap(8.0),
    )
    .items_stretch()
    .pb(8.0)
}

fn form(app: App, page: Page) -> impl View {
    component(move |cx| {
        let name = cx.signal(String::new());
        let command = cx.signal(String::new());
        let timeout = cx.signal(DEFAULT_TIMEOUT_SECS.to_string());
        let add = move |cx: &mut Cx| {
            let server = (|| -> anyhow::Result<Server> {
                let mut words = split_command(&command.get(cx))?.into_iter();
                Ok(Server {
                    name: name.get(cx).trim().to_owned(),
                    command: words.next().context("Enter a command.")?,
                    args: words.collect(),
                    timeout_secs: timeout
                        .get(cx)
                        .trim()
                        .parse::<u64>()
                        .context("The timeout is 1 to 600 seconds.")?,
                    enabled: true,
                })
            })();
            let server = match server {
                Ok(server) => server,
                Err(error) => {
                    // The outer message only: a parse error adds no help.
                    page.message.set(cx, error.to_string());
                    return;
                }
            };
            let added = apply(cx, &app, page, |servers| {
                servers.push(server);
                Ok(())
            });
            if added {
                name.set(cx, String::new());
                command.set(cx, String::new());
                timeout.set(cx, DEFAULT_TIMEOUT_SECS.to_string());
            }
        };
        let field = |value: Signal<String>, placeholder: &'static str, label: &'static str| {
            let submit = add.clone();
            text_field(value, placeholder)
                .label(label)
                .w_full()
                .on_submit(move |cx, _| submit(cx))
        };
        let fields = (
            field(name, "Name", "Server name"),
            field(command, "Command and arguments", "Server command"),
            field(timeout, "Timeout in seconds", "Timeout in seconds"),
        );
        vstack((
            text("Add a server").font_semibold(),
            fields.0,
            fields.1,
            fields.2,
            accented(button("Add server"), page.look)
                .self_start()
                .on_click(move |cx, _| add(cx)),
        ))
        .items_stretch()
        .gap(8.0)
    })
}

pub(super) fn view(app: App) -> impl View {
    component(move |cx| {
        let page = Page {
            look: app.ui.scheme,
            items: cx.signal(Vec::new()),
            message: cx.signal(String::new()),
            busy: cx.signal(false),
            servers: cx.signal(Vec::new()),
        };
        // Read on every visit, so edits made elsewhere show.
        match app.mcp.servers() {
            Ok(servers) => page.show(cx, &servers),
            Err(error) => page.message.set(cx, format!("{error:#}")),
        }
        let rows = app.clone();
        let list = keyed(
            move |rt| page.items.with(rt, |items| items.is_empty()),
            move |_, empty| {
                if empty {
                    return vstack(()).display_none().boxed();
                }
                let app = rows.clone();
                vstack((
                    text("Your servers").font_semibold(),
                    for_each(page.items, item_key, move |_, item| {
                        row(app.clone(), page, item)
                    })
                    .flex_col()
                    .items_stretch(),
                ))
                .items_stretch()
                .gap(8.0)
                .boxed()
            },
        );
        scroll_view(
            vstack((
                text(
                    "Run discovery executes the saved local command with your permissions. Only run trusted servers. \
                     Agent chats cannot access these tools.",
                )
                .text_color(tone(page.look, |p| p.muted)),
                text(bind(move |rt| page.message.get(rt)))
                    .text_color(tone(page.look, |p| p.on_warning))
                    .bg(tone(page.look, |p| p.warning))
                    .hidden(bind(move |rt| page.message.with(rt, String::is_empty))),
                list,
                form(app, page),
            ))
            .items_stretch()
            .gap(16.0)
            .px(20.0)
            .pb(16.0),
        )
        .flex_1()
        .min_h(0.0)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(line: &str) -> Vec<String> {
        split_command(line).unwrap_or_default()
    }

    #[test]
    fn commands_split_without_a_shell() {
        assert_eq!(
            words(r#"npx -y "a b" '' $HOME c\d"#),
            ["npx", "-y", "a b", "", "$HOME", r"c\d"]
        );
        assert!(split_command("run 'open").is_err());
    }

    #[test]
    fn secrets_are_masked_and_ordinary_words_are_not() {
        let shown = redact(&words(
            "srv --api-key abc1 --token=abc2 PASSWORD=abc3 -H 'Authorization: Bearer abc4' \
             postgres://me:abc5@db/x?sslkey=abc6 sk-abc7 Zm9vYmFyYmF6cXV4MTIzNDU2Nzg5",
        ))
        .join(" ");
        for secret in [
            "abc1", "abc2", "abc3", "abc4", "abc5", "abc6", "abc7", "Zm9v",
        ] {
            assert!(!shown.contains(secret), "{secret} in {shown}");
        }
        let plain = "npx -y @modelcontextprotocol/server-filesystem /home/me/project";
        assert_eq!(redact(&words(plain)).join(" "), plain);
    }
}

#[cfg(test)]
mod concurrency {
    use super::*;
    #[test]
    fn discovery_permit_outlives_the_page() {
        let shared = Arc::new(AtomicBool::default());
        let page = shared.clone();
        let worker = Discovery::acquire(&page);
        drop(page);
        assert!(worker.is_some());
        assert!(Discovery::acquire(&shared).is_none());
        drop(worker);
        assert!(Discovery::acquire(&shared).is_some());
    }

    #[test]
    fn overlapping_window_edits_report_contention() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("registry.json");
        let other = Registry::at(&path);
        Registry::at(&path).change(&[], |_| {
            assert!(other.change(&[], |_| Ok(())).is_err());
            Ok(())
        })?;
        other.change(&[], |_| Ok(()))?;
        Ok(())
    }
}
