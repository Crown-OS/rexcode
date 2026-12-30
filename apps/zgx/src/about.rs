use std::{
    cell::{Cell, RefCell},
    path::{Path, PathBuf},
    rc::Rc,
    sync::OnceLock,
};

use serde_json::{Value as Json, json};
use rexcode_update::{Channel, InstallKind, UpdateBlocker, UpdateStatus, Updater};
use zgx_desktop::{WindowContext, WindowFactory};
use zgx_script::{ScriptHost, Shared, Value};

use crate::{engine::{self, rpc::Watch}, settings};

pub const APP_VERSION: &str = env!("REXCODE_APP_VERSION");

#[derive(Default)]
struct About {
    status: RefCell<Json>,
    build: RefCell<Option<String>>,
    checked: RefCell<Option<(String, i64)>>,
    shared: RefCell<Vec<Shared>>,
    watch: RefCell<Option<Watch>>,
    desktop: RefCell<Option<Rc<Desktop>>>,
    windows: RefCell<Option<WindowFactory>>,
    /// The version this run's popup is asking about, until it's answered.
    prompt: RefCell<Option<String>>,
    /// Whether this run's first check has come back: only that one asks, so a
    /// release found hours later never lands on top of what someone's typing.
    looked: Cell<bool>,
    launch_checked: Cell<bool>,
}

const ENGINE_STOP_PATIENCE: std::time::Duration = std::time::Duration::from_secs(8);

thread_local! {
    static ABOUT: Rc<About> = Rc::default();
}

fn tokio() -> &'static tokio::runtime::Runtime {
    static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("rexcode-update")
            .enable_all()
            .build()
            .expect("the update runtime")
    })
}

async fn on_tokio<T: Send + 'static>(work: impl std::future::Future<Output = T> + Send + 'static) -> Option<T> {
    let (tx, mut rx) = zgx::task::latest();
    tokio().spawn(async move {
        tx.send(work.await);
    });
    rx.recv().await
}

#[derive(Debug, Clone, PartialEq)]
enum Flow {
    Idle,
    Downloading { version: String },
    Ready { version: String, staged: PathBuf },
    Failed { version: String, message: String },
    Installed,
}

struct Desktop {
    install: InstallKind,
    blocker: Option<UpdateBlocker>,
    automatic: Cell<bool>,
    /// Update was pressed: install and restart as soon as it's downloaded.
    restart: Cell<bool>,
    edge: String,
    data_dir: PathBuf,
    checker: Updater,
    status: RefCell<Option<UpdateStatus>>,
    flow: RefCell<Flow>,
    note: RefCell<Option<String>>,
}

impl Desktop {
    fn start() -> Option<Rc<Self>> {
        let install = rexcode_update::detect_install();
        if !install.supports_desktop_update() {
            return None;
        }
        let data_dir = engine::data_dir()?;
        rexcode_update::set_app_version(APP_VERSION);
        rexcode_update::channel::set_data_dir(&data_dir);
        if rexcode_update::Channel::of_version(APP_VERSION) == Channel::Beta {
            match rexcode_update::channel::claim_for_beta_build(&data_dir, APP_VERSION) {
                Ok(true) => eprintln!("rexcode-zgx: updates: this computer now gets beta updates"),
                Ok(false) => {}
                Err(error) => eprintln!("rexcode-zgx: updates: couldn't claim the beta channel: {error}"),
            }
        } else {
            match rexcode_update::channel::release_claim_for_stable_build(&data_dir) {
                Ok(true) => eprintln!("rexcode-zgx: updates: this computer now gets stable updates"),
                Ok(false) => {}
                Err(error) => eprintln!("rexcode-zgx: updates: couldn't leave the beta channel: {error}"),
            }
        }
        let edge = crate::auth::endpoint().edge;
        let checker = {
            let _runtime = tokio().enter();
            Updater::spawn_desktop(edge.clone())
        };
        let blocker = install.desktop_update_blocker();
        Some(Rc::new(Self {
            install,
            blocker,
            automatic: Cell::new(updates_itself(&data_dir)),
            restart: Cell::new(false),
            edge,
            data_dir,
            checker,
            status: RefCell::default(),
            flow: RefCell::new(Flow::Idle),
            note: RefCell::default(),
        }))
    }

    fn self_updating(&self) -> bool {
        self.blocker.is_none()
    }

    fn available(&self) -> Option<String> {
        let status = self.status.borrow();
        let status = status.as_ref()?;
        let latest = status.update_available.then(|| status.latest_version.clone()).flatten()?;
        if let InstallKind::MacApp { bundle } = &self.install
            && let Some(on_disk) = rexcode_update::bundle_app_version(bundle)
            && already_there(&on_disk, &latest, APP_VERSION)
        {
            return None;
        }
        Some(latest)
    }

    fn status_heard(self: &Rc<Self>, status: UpdateStatus) {
        let succeeded = status.error.is_none() && status.checked_at.is_some();
        *self.status.borrow_mut() = Some(status);
        if succeeded {
            if self.automatic.get() {
                self.download_if_needed();
            }
            ABOUT.with(|a| a.look_once());
        }
        publish();
    }

    fn download_if_needed(self: &Rc<Self>) {
        if !self.self_updating() {
            return;
        }
        let Some(latest) = self.available() else { return };
        match &*self.flow.borrow() {
            Flow::Downloading { .. } | Flow::Installed => return,
            Flow::Ready { version, .. } if *version == latest => return,
            _ => {}
        }
        self.start_download();
    }

    fn start_download(self: &Rc<Self>) {
        if !self.self_updating() || matches!(*self.flow.borrow(), Flow::Downloading { .. }) {
            return;
        }
        let Some(version) = self.available() else { return };
        *self.flow.borrow_mut() = Flow::Downloading { version: version.clone() };
        publish();
        let (edge, data_dir, install) = (self.edge.clone(), self.data_dir.clone(), self.install.clone());
        let me = self.clone();
        engine::get().spawn(async move {
            let staged = on_tokio(async move {
                rexcode_update::desktop::stage_offer(&edge, &data_dir, &install)
                    .await
                    .map_err(|err| format!("{err:#}"))
            })
            .await
            .unwrap_or_else(|| Err("the download stopped".into()));
            *me.flow.borrow_mut() = match staged {
                Ok((version, staged)) => {
                    eprintln!("rexcode-zgx: updates: {version} staged at {}", staged.display());
                    Flow::Ready { version, staged }
                }
                Err(message) => {
                    eprintln!("rexcode-zgx: updates: the download failed: {message}");
                    Flow::Failed { version, message }
                }
            };
            publish();
        });
    }

    fn install_for_restart(&self) -> Result<String, String> {
        let Flow::Ready { version, staged } = self.flow.borrow().clone() else {
            return Err("nothing is ready to install".into());
        };
        match self.install.apply_desktop(&staged, true) {
            Ok(()) => {
                *self.flow.borrow_mut() = Flow::Installed;
                Ok(version)
            }
            Err(error) => {
                let message = format!("{error:#}");
                *self.flow.borrow_mut() = Flow::Failed { version, message: message.clone() };
                Err(message)
            }
        }
    }

    fn install_on_quit(&self) {
        if !self.automatic.get() {
            return;
        }
        let Flow::Ready { version, staged } = self.flow.borrow().clone() else { return };
        match self.install.apply_desktop(&staged, false) {
            Ok(()) => {
                eprintln!("rexcode-zgx: updates: installed {version} on quit");
                *self.flow.borrow_mut() = Flow::Installed;
            }
            Err(error) => eprintln!("rexcode-zgx: updates: installing {version} on quit failed: {error:#}"),
        }
    }

    fn fields(&self, fields: &mut Vec<(&'static str, Value)>) {
        let status = self.status.borrow();
        let status = status.as_ref();
        let channel = rexcode_update::channel::read(&self.data_dir).channel;
        fields.push(("self_updating", Value::Bool(self.self_updating())));
        fields.push(("automatic", Value::Bool(self.automatic.get())));
        fields.push(("automatic_fixed", Value::Bool(rexcode_update::desktop_auto_update_override().is_some())));
        fields.push(("channels", Value::Bool(rexcode_update::BETA_RELEASES && self.install.follows_channels())));
        fields.push(("channel", Value::from(channel.as_str())));
        if matches!(self.install, InstallKind::MacApp { .. }) {
            fields.push(("beta_minimum", Value::from(rexcode_update::channel::BETA_MINIMUM_MACOS)));
        }
        if let Some(note) = self.note.borrow().as_deref() {
            fields.push(("channel_note", Value::from(note)));
        }
        if let Some(blocker) = &self.blocker {
            fields.push(("blocker", Value::from(blocker.to_string().as_str())));
        }
        if let Some(held) = status.and_then(|s| s.held.as_deref()) {
            fields.push(("held", Value::from(held)));
        }
        fields.push(("switch", Value::Bool(status.is_some_and(|s| s.switch && s.update_available))));
        let (flow, version, error) = match &*self.flow.borrow() {
            Flow::Idle => ("idle", None, None),
            Flow::Downloading { version } => ("downloading", Some(version.clone()), None),
            Flow::Ready { version, .. } => ("ready", Some(version.clone()), None),
            Flow::Failed { version, message } => ("failed", Some(version.clone()), Some(message.clone())),
            Flow::Installed => ("installed", None, None),
        };
        fields.push(("flow", Value::from(flow)));
        if let Some(v) = version {
            fields.push(("flow_version", Value::from(v.as_str())));
        }
        if let Some(e) = error {
            fields.push(("flow_error", Value::from(e.as_str())));
        }
    }
}

/// Whether new versions download by themselves and install on quit: off until
/// someone turns it on, and the environment's word over theirs.
fn updates_itself(data_dir: &Path) -> bool {
    rexcode_update::desktop_auto_update_override().unwrap_or_else(|| automatic_on_record(data_dir))
}

fn automatic_on_record(data_dir: &Path) -> bool {
    settings::read_settings_at(&data_dir.join(settings::UI_SETTINGS))
        .ok()
        .flatten()
        .and_then(|prefs| prefs[settings::AUTOMATIC_UPDATES].as_bool())
        .unwrap_or(false)
}

fn record_automatic(data_dir: &Path, on: bool) -> Result<(), ()> {
    let mut changes = serde_json::Map::new();
    changes.insert(settings::AUTOMATIC_UPDATES.into(), Json::Bool(on));
    settings::write_settings_at(&data_dir.join(settings::UI_SETTINGS), changes)
}

pub fn install_on_quit() {
    if let Some(desktop) = ABOUT.with(|a| a.desktop.borrow().clone()) {
        desktop.install_on_quit();
    }
}

fn publish() {
    ABOUT.with(|a| a.publish());
}

pub fn install(cx: &mut WindowContext, host: &ScriptHost) {
    engine::install(cx);
    let about = ABOUT.with(Rc::clone);
    *about.windows.borrow_mut() = Some(cx.windows.clone());
    if about.shared.borrow().is_empty() {
        start(&about);
    }
    about.shared.borrow_mut().push(host.shared("about", about.value()));

    let a = about.clone();
    host.async_action("about.check", move |_| {
        let a = a.clone();
        async move {
            let desktop = a.desktop.borrow().clone();
            if let Some(desktop) = desktop {
                let checker = desktop.checker.clone();
                let status = on_tokio(async move { checker.check().await.map_err(|err| engine::outcome(&format!("{err:#}"))) })
                    .await
                    .ok_or("failed")??;
                let latest = status.latest_version.clone().unwrap_or_default();
                let available = status.update_available;
                desktop.status_heard(status);
                return Ok(Value::record([("latest", Value::from(latest.as_str())), ("available", Value::Bool(available))]));
            }
            let latest = a.ask_feed().await?;
            let available = a.available();
            Ok(Value::record([("latest", Value::from(latest.as_str())), ("available", Value::Bool(available))]))
        }
    });
    let a = about.clone();
    host.async_action("about.apply", move |args| {
        let a = a.clone();
        let restart = args.field("restart").is_some_and(Value::truthy);
        async move {
            let desktop = a.desktop.borrow().clone();
            if let Some(desktop) = desktop {
                if let Some(why) = desktop.status.borrow().as_ref().and_then(|s| s.held.clone()) {
                    eprintln!("rexcode-zgx: updates: held: {why}");
                    return Err("held".to_string());
                }
                let moved_on = moved_on_to(&a.status.borrow(), APP_VERSION);
                if let (Some(version), InstallKind::MacApp { bundle }) = (moved_on, &desktop.install) {
                    rexcode_update::relaunch_after_exit(std::path::Path::new("/usr/bin/open"), bundle);
                    if let Some(windows) = a.windows.borrow().as_ref() {
                        windows.quit();
                    }
                    return Ok(Value::record([("version", Value::from(version.as_str()))]));
                }
                if restart && !matches!(*desktop.flow.borrow(), Flow::Ready { .. }) {
                    if desktop.available().is_none() {
                        return Err("current".to_string());
                    }
                    desktop.restart.set(true);
                    desktop.start_download();
                    while matches!(*desktop.flow.borrow(), Flow::Downloading { .. }) {
                        zgx::timer::sleep(std::time::Duration::from_millis(100)).await;
                    }
                    if !desktop.restart.replace(false) {
                        return Err("later".to_string());
                    }
                    if !matches!(*desktop.flow.borrow(), Flow::Ready { .. }) {
                        return Err("failed".to_string());
                    }
                }
                if matches!(*desktop.flow.borrow(), Flow::Ready { .. }) {
                    let version = desktop.install_for_restart().map_err(|message| {
                        eprintln!("rexcode-zgx: updates: install failed: {message}");
                        publish();
                        "failed".to_string()
                    })?;
                    publish();
                    let engine = engine::get();
                    if engine.config().is_some_and(|c| c.follows_bundle()) {
                        let stopped = std::rc::Rc::new(std::cell::Cell::new(false));
                        let done = stopped.clone();
                        engine.spawn(async move {
                            if let Err(error) = engine::get().stop().await {
                                eprintln!("rexcode-zgx: updates: the engine didn't stop: {error}");
                            }
                            done.set(true);
                        });
                        let started = std::time::Instant::now();
                        while !stopped.get() && started.elapsed() < ENGINE_STOP_PATIENCE {
                            zgx::timer::sleep(std::time::Duration::from_millis(50)).await;
                        }
                    }
                    if let Some(windows) = a.windows.borrow().as_ref() {
                        windows.quit();
                    }
                    return Ok(Value::record([("version", Value::from(version.as_str()))]));
                }
                if desktop.available().is_none() {
                    return Err("current".to_string());
                }
                desktop.start_download();
                let version = desktop.available().unwrap_or_default();
                return Ok(Value::record([("version", Value::from(version.as_str()))]));
            }
            match engine::get().call("ApplyUpdate", json!({})).await {
                Ok(answer) => Ok(Value::record([("version", Value::from(answer["version"].as_str().unwrap_or("")))])),
                Err(error) => Err(apply_outcome(&error).to_string()),
            }
        }
    });
    let a = about.clone();
    host.action("about.later", move |_| {
        a.prompt.borrow_mut().take();
        if let Some(desktop) = a.desktop.borrow().as_ref() {
            desktop.restart.set(false);
        }
        a.publish();
    });
    let a = about.clone();
    host.async_action("about.automatic", move |on| {
        let a = a.clone();
        async move {
            let desktop = a.desktop.borrow().clone().ok_or("unmanaged")?;
            if rexcode_update::desktop_auto_update_override().is_some() {
                return Err("fixed".to_string());
            }
            let on = on.truthy();
            record_automatic(&desktop.data_dir, on).map_err(|()| "failed")?;
            desktop.automatic.set(on);
            if on {
                desktop.download_if_needed();
            }
            a.publish();
            Ok(Value::Bool(on))
        }
    });
    let a = about.clone();
    host.action("about.channel", move |beta| {
        let Some(desktop) = a.desktop.borrow().clone() else { return };
        *desktop.note.borrow_mut() = None;
        match rexcode_update::desktop::choose_channel(&desktop.data_dir, beta.truthy()) {
            Ok(_) => {
                if matches!(*desktop.flow.borrow(), Flow::Ready { .. } | Flow::Failed { .. }) {
                    *desktop.flow.borrow_mut() = Flow::Idle;
                }
                *desktop.status.borrow_mut() = None;
                desktop.checker.check_now();
            }
            Err(why) => *desktop.note.borrow_mut() = Some(why),
        }
        a.publish();
    });
}

fn start(about: &Rc<About>) {
    if let Some(desktop) = Desktop::start() {
        let mut statuses = desktop.checker.watch();
        let (tx, mut heard) = zgx::task::latest::<UpdateStatus>();
        tokio().spawn(async move {
            while statuses.changed().await.is_ok() {
                let status = statuses.borrow_and_update().clone();
                if !tx.send(status) {
                    break;
                }
            }
        });
        let me = desktop.clone();
        engine::get().spawn(async move {
            while let Some(status) = heard.recv().await {
                me.status_heard(status);
            }
        });
        *about.desktop.borrow_mut() = Some(desktop);
    }
    let weak = Rc::downgrade(about);
    engine::get().on_connect(move |rpc| {
        let Some(about) = weak.upgrade() else { return };
        let heard = Rc::downgrade(&about);
        let watch = rpc.watch("UpdateStatus", json!({}), move |item| {
            if let Some(about) = heard.upgrade() {
                if let Some(version) = item["currentVersion"].as_str() {
                    crate::errors::set_engine_version(Some(version.to_owned()));
                }
                *about.status.borrow_mut() = item;
                about.publish();
                if about.engine_version().is_some() {
                    about.check_at_launch();
                }
            }
        });
        *about.watch.borrow_mut() = Some(watch);
        let (me, rpc) = (about.clone(), rpc.clone());
        engine::get().spawn(async move {
            if let Ok(info) = rpc.call("EngineInfo", json!({})).await {
                if let Some(version) = info["version"].as_str() {
                    crate::errors::set_engine_version(Some(version.to_owned()));
                }
                *me.build.borrow_mut() = info["build"].as_str().map(Into::into);
                me.publish();
            }
        });
    });
}

fn already_there(on_disk: &str, offered: &str, open: &str) -> bool {
    on_disk != open && !rexcode_update::version_newer(offered, on_disk)
}

fn moved_on_to(status: &Json, app_version: &str) -> Option<String> {
    let update = &status["update"];
    let target = update["targetVersion"].as_str()?;
    (update["state"].as_str() == Some("updated") && rexcode_update::version_newer(target, app_version))
        .then(|| target.to_owned())
}

impl About {
    async fn ask_feed(&self) -> Result<String, String> {
        let manifest = on_tokio(async { rexcode_update::fetch_latest_on(rexcode_cli::DEFAULT_EDGE_URL, Channel::Stable).await })
            .await
            .ok_or("failed")?
            .map_err(|err| feed_outcome(&format!("{err:#}")))?;
        *self.checked.borrow_mut() = Some((manifest.version.clone(), now_ms()));
        self.publish();
        Ok(manifest.version)
    }

    /// A build that can't replace itself has no checker of its own, and its
    /// engine may have been running for hours: ask once for this run.
    fn check_at_launch(self: &Rc<Self>) {
        if self.desktop.borrow().is_some() || self.launch_checked.replace(true) {
            return;
        }
        let me = self.clone();
        engine::get().spawn(async move {
            if me.ask_feed().await.is_ok() {
                me.look_once();
                me.publish();
            }
        });
    }

    fn look_once(&self) {
        if self.looked.replace(true) {
            return;
        }
        if self.available() && moved_on_to(&self.status.borrow(), APP_VERSION).is_none() {
            *self.prompt.borrow_mut() = self.latest();
        }
    }

    fn engine_version(&self) -> Option<String> {
        self.status.borrow()["currentVersion"].as_str().map(Into::into)
    }

    fn latest(&self) -> Option<String> {
        if let Some(desktop) = self.desktop.borrow().as_ref() {
            return desktop.status.borrow().as_ref().and_then(|s| s.latest_version.clone());
        }
        let theirs = self.status.borrow()["latestVersion"].as_str().map(String::from);
        let ours = self.checked.borrow().as_ref().map(|(v, _)| v.clone());
        match (theirs, ours) {
            (Some(a), Some(b)) => Some(if rexcode_update::version_newer(&b, &a) { b } else { a }),
            (a, b) => a.or(b),
        }
    }

    fn available(&self) -> bool {
        if let Some(desktop) = self.desktop.borrow().as_ref() {
            return desktop.available().is_some();
        }
        match (self.latest(), self.engine_version()) {
            (Some(latest), Some(current)) => rexcode_update::version_newer(&latest, &current),
            _ => self.status.borrow()["updateAvailable"].as_bool().unwrap_or(false),
        }
    }

    fn value(&self) -> Value {
        let status = self.status.borrow();
        let desktop = self.desktop.borrow().clone();
        let (theirs, ours, error) = match &desktop {
            Some(desktop) => {
                let s = desktop.status.borrow();
                (s.as_ref().and_then(|s| s.checked_at), None, s.as_ref().and_then(|s| s.error.clone()))
            }
            None => {
                let theirs = status["checkedAt"].as_i64();
                let ours = self.checked.borrow().as_ref().map(|(_, at)| *at);
                let error = status["error"]
                    .as_str()
                    .filter(|_| ours.is_none_or(|o| theirs.is_some_and(|t| t > o)))
                    .map(String::from);
                (theirs, ours, error)
            }
        };
        let checked_at = theirs.max(ours);
        let mut fields = vec![
            ("app_version", Value::from(APP_VERSION)),
            ("app_build", Value::from(app_build().as_str())),
            ("available", Value::Bool(self.available())),
            ("self_updating", Value::Bool(false)),
            ("channels", Value::Bool(false)),
            ("switch", Value::Bool(false)),
            ("flow", Value::from("idle")),
        ];
        if let Some(desktop) = &desktop {
            fields.retain(|(key, _)| !matches!(*key, "self_updating" | "channels" | "switch" | "flow"));
            desktop.fields(&mut fields);
            if matches!(desktop.install, InstallKind::MacApp { .. })
                && let Some(version) = moved_on_to(&status, APP_VERSION)
            {
                fields.push(("moved_on_to", Value::from(version.as_str())));
            }
        }
        if let Some(v) = self.engine_version() {
            fields.push(("engine_version", Value::from(v.as_str())));
        }
        if let Some(b) = self.build.borrow().as_deref() {
            fields.push(("engine_build", Value::from(b)));
        }
        if let Some(l) = self.latest() {
            fields.push(("latest", Value::from(l.as_str())));
        }
        if let Some(version) = self.prompt.borrow().as_deref() {
            fields.push(("prompt", Value::from(version)));
        }
        if let Some(at) = checked_at {
            fields.push(("checked_at", Value::from(at as f64)));
        }
        if let Some(e) = error {
            fields.push(("error", Value::from(e.as_str())));
        }
        Value::record(fields)
    }

    fn publish(&self) {
        let value = self.value();
        for shared in self.shared.borrow().iter() {
            shared.set(value.clone());
        }
    }
}

fn apply_outcome(error: &str) -> &'static str {
    let lower = error.to_ascii_lowercase();
    if lower.contains("not update-managed") {
        "unmanaged"
    } else if lower.contains("already up to date") {
        "current"
    } else {
        engine::outcome(error)
    }
}

fn feed_outcome(error: &str) -> String {
    let lower = error.to_ascii_lowercase();
    if lower.contains("error sending request") || lower.contains("dns") || lower.contains("connect") || lower.contains("timed out") {
        "offline".into()
    } else {
        "failed".into()
    }
}

fn app_build() -> String {
    std::env::current_exe()
        .and_then(std::fs::metadata)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or_else(String::new, |d| d.as_secs().to_string())
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_engine_s_refusals_say_what_happened() {
        assert_eq!(
            apply_outcome("this install is not update-managed — the desktop app updates from its UI"),
            "unmanaged"
        );
        assert_eq!(apply_outcome("already up to date (0.2.131)"), "current");
    }

    #[test]
    fn the_newest_known_version_is_the_engine_s_or_a_later_check() {
        let about = About::default();
        *about.status.borrow_mut() = json!({ "currentVersion": "0.2.130", "latestVersion": "0.2.130", "updateAvailable": false, "checkedAt": 5 });
        assert!(!about.available());
        *about.checked.borrow_mut() = Some(("0.2.131".into(), 10));
        assert_eq!(about.latest().as_deref(), Some("0.2.131"));
        assert!(about.available());
    }

    #[test]
    fn only_the_first_check_of_a_run_asks() {
        let about = About::default();
        *about.status.borrow_mut() = json!({ "currentVersion": "0.2.130" });
        *about.checked.borrow_mut() = Some(("0.2.131".into(), 10));
        assert!(about.value().field("prompt").is_none(), "nothing has been looked at yet");
        about.look_once();
        assert_eq!(about.prompt.borrow().as_deref(), Some("0.2.131"));
        about.prompt.borrow_mut().take();
        *about.checked.borrow_mut() = Some(("0.2.132".into(), 20));
        about.look_once();
        assert!(about.prompt.borrow().is_none(), "answered for this run");

        let current = About::default();
        *current.status.borrow_mut() = json!({ "currentVersion": "0.2.131" });
        *current.checked.borrow_mut() = Some(("0.2.131".into(), 10));
        current.look_once();
        assert!(current.prompt.borrow().is_none(), "nothing newer, nothing to ask");
    }

    #[test]
    fn updating_by_itself_is_off_until_turned_on_and_leaves_other_settings_alone() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!automatic_on_record(dir.path()));
        std::fs::write(dir.path().join(settings::UI_SETTINGS), r#"{"notificationsEnabled":false}"#).unwrap();
        record_automatic(dir.path(), true).unwrap();
        assert!(automatic_on_record(dir.path()));
        let prefs = settings::read_settings_at(&dir.path().join(settings::UI_SETTINGS)).unwrap().unwrap();
        assert_eq!(prefs["notificationsEnabled"], json!(false));
        record_automatic(dir.path(), false).unwrap();
        assert!(!automatic_on_record(dir.path()));
    }

    #[test]
    fn a_development_build_reports_without_updating_itself() {
        let about = About::default();
        let value = about.value();
        assert!(!value.field("self_updating").is_some_and(Value::truthy));
        assert!(!value.field("channels").is_some_and(Value::truthy));
        assert_eq!(value.field("app_version").map(|v| v.to_json()).as_deref(), Some(format!("\"{APP_VERSION}\"").as_str()));
    }

    #[test]
    fn what_another_device_already_installed_isn_t_offered_again() {
        assert!(already_there("0.3.0", "0.3.0", "0.2.0"));
        assert!(!already_there("0.3.0", "0.4.0", "0.2.0"));
        assert!(!already_there("0.2.0", "0.3.0", "0.2.0"));
        assert!(!already_there("0.3.0-beta.2", "0.2.9", "0.3.0-beta.2"));
    }

    #[test]
    fn an_app_is_behind_only_when_its_engine_finished_updating_past_it() {
        let status = |state: &str, target: &str| json!({ "currentVersion": target, "update": { "state": state, "targetVersion": target } });
        assert_eq!(moved_on_to(&status("updated", "0.3.0"), "0.2.0").as_deref(), Some("0.3.0"));
        assert_eq!(moved_on_to(&status("updated", "0.3.0"), "0.3.0"), None);
        assert_eq!(moved_on_to(&status("inProgress", "0.3.0"), "0.2.0"), None);
        assert_eq!(moved_on_to(&status("rolledBack", "0.3.0"), "0.2.0"), None);
        assert_eq!(moved_on_to(&json!({ "currentVersion": "0.3.0" }), "0.2.0"), None);
    }
}
