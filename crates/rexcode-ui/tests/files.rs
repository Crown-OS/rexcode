//! The Files view's state against a real temporary project.

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{bail, ensure};
use rexcode_protocol::{Request, Response};
use rexcode_ui::Controller;
use rexcode_ui::files::Files;
use rexcode_ui::index::Index;
use rexcode_ui::model::Screen;
use rexcode_ui::worker::Transport;

struct Offline;

impl Transport for Offline {
    fn send(&self, _request: &Request) -> anyhow::Result<Response> {
        bail!("daemon offline")
    }
}

fn wait(controller: &mut Controller, done: impl Fn(&Files) -> bool) -> anyhow::Result<()> {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !done(controller.files()) {
        ensure!(Instant::now() < deadline, "{:?}", controller.files());
        std::thread::sleep(Duration::from_millis(2));
        controller.tick();
    }
    Ok(())
}

fn start(state: &Path, project: &Path) -> anyhow::Result<Controller> {
    let index = Index::new(state.join("list.json"));
    let mut controller = Controller::new(Offline, index, None)?.with_project(project);
    controller.show(Screen::Files);
    Ok(controller)
}

fn open(controller: &mut Controller, path: &str) -> anyhow::Result<()> {
    controller.files_mut().select(path);
    wait(controller, |files| {
        !files.loading() && files.path() == Some(path)
    })
}

fn save(controller: &mut Controller) -> anyhow::Result<()> {
    controller.files_mut().save();
    wait(controller, |files| !files.saving())
}

#[test]
fn browses_directories_first_and_saves_edits() -> anyhow::Result<()> {
    let state = tempfile::tempdir()?;
    let project = tempfile::tempdir()?;
    fs::write(project.path().join("a.txt"), "one")?;
    fs::create_dir(project.path().join("src"))?;
    fs::write(project.path().join("src/b.txt"), "two")?;
    let mut controller = start(state.path(), project.path())?;
    wait(&mut controller, |files| files.rows().len() == 2)?;
    let names: Vec<_> = controller.files().rows().iter().map(|r| &r.name).collect();
    assert_eq!(names, ["src/", "a.txt"]);

    controller.files_mut().enter("src");
    wait(&mut controller, |files| files.rows().len() == 1)?;
    open(&mut controller, "src/b.txt")?;
    controller.files_mut().edit("changed".into());
    assert!(controller.files().dirty());
    save(&mut controller)?;
    assert!(!controller.files().dirty());
    assert_eq!(
        fs::read_to_string(project.path().join("src/b.txt"))?,
        "changed"
    );

    controller.files_mut().up();
    assert_eq!(controller.files().directory(), "");
    Ok(())
}

fn visible(files: &Files) -> Vec<&str> {
    files.rows().iter().map(|row| row.path.as_str()).collect()
}

#[test]
fn folders_expand_on_their_own_and_load_when_asked() -> anyhow::Result<()> {
    let state = tempfile::tempdir()?;
    let project = tempfile::tempdir()?;
    fs::create_dir_all(project.path().join("a/deep"))?;
    fs::create_dir(project.path().join("b"))?;
    fs::write(project.path().join("a/deep/x"), "")?;
    fs::write(project.path().join("b/y"), "")?;
    let mut controller = start(state.path(), project.path())?;
    wait(&mut controller, |files| visible(files) == ["a", "b"])?;

    controller.files_mut().toggle("a");
    assert_eq!(controller.files().rows()[0].note, "Loading…");
    wait(&mut controller, |files| {
        visible(files) == ["a", "a/deep", "b"]
    })?;
    controller.files_mut().toggle("a/deep");
    controller.files_mut().toggle("b");
    wait(&mut controller, |files| {
        visible(files) == ["a", "a/deep", "a/deep/x", "b", "b/y"]
    })?;
    let rows = controller.files().rows();
    assert_eq!(rows[2].depth, 2);
    assert!(rows[3].selected && rows.iter().filter(|r| r.selected).count() == 1);

    // Collapsing one leaves the other, and what was open inside it.
    controller.files_mut().toggle("a");
    assert_eq!(visible(controller.files()), ["a", "b", "b/y"]);
    controller.files_mut().toggle("a");
    wait(&mut controller, |files| files.rows().len() == 5)?;

    // Entering and leaving a folder keeps the choices.
    controller.files_mut().enter("a");
    wait(&mut controller, |files| {
        visible(files) == ["a/deep", "a/deep/x"]
    })?;
    controller.files_mut().up();
    wait(&mut controller, |files| files.rows().len() == 5)?;
    Ok(())
}

#[test]
fn expanded_folders_follow_the_disk() -> anyhow::Result<()> {
    let state = tempfile::tempdir()?;
    let project = tempfile::tempdir()?;
    fs::create_dir(project.path().join("a"))?;
    let mut controller = start(state.path(), project.path())?;
    wait(&mut controller, |files| files.rows().len() == 1)?;
    controller.files_mut().toggle("a");
    wait(&mut controller, |files| {
        files.rows()[0].note == "This directory is empty."
    })?;

    fs::write(project.path().join("a/new"), "")?;
    wait(&mut controller, |files| visible(files) == ["a", "a/new"])?;
    fs::remove_dir_all(project.path().join("a"))?;
    wait(&mut controller, |files| files.rows().is_empty())?;

    // A folder made again under the same name starts collapsed.
    fs::create_dir(project.path().join("a"))?;
    wait(&mut controller, |files| files.rows().len() == 1)?;
    assert!(!controller.files().rows()[0].expanded);
    Ok(())
}

#[test]
fn unsaved_edits_are_replaced_only_after_agreement() -> anyhow::Result<()> {
    let state = tempfile::tempdir()?;
    let project = tempfile::tempdir()?;
    fs::write(project.path().join("a"), "a")?;
    fs::write(project.path().join("b"), "b")?;
    let mut controller = start(state.path(), project.path())?;
    open(&mut controller, "a")?;
    controller.files_mut().edit("mine".into());

    controller.files_mut().select("b");
    assert_eq!(controller.files().confirm(), Some("b"));
    controller.files_mut().keep();
    controller.show(Screen::Chats);
    controller.show(Screen::Files);
    assert_eq!(controller.files().text(), "mine");

    controller.files_mut().reload();
    assert_eq!(controller.files().confirm(), Some("a"));
    controller.files_mut().discard();
    wait(&mut controller, |files| !files.loading())?;
    assert_eq!(controller.files().text(), "a");
    Ok(())
}

#[test]
fn typing_while_another_file_loads_asks_again() -> anyhow::Result<()> {
    let state = tempfile::tempdir()?;
    let project = tempfile::tempdir()?;
    fs::write(project.path().join("a"), "a")?;
    fs::write(project.path().join("b"), "b")?;
    let mut controller = start(state.path(), project.path())?;
    open(&mut controller, "a")?;

    controller.files_mut().select("b");
    controller.files_mut().edit("late".into());
    wait(&mut controller, |files| !files.loading())?;
    assert_eq!(controller.files().path(), Some("a"));
    assert_eq!(controller.files().text(), "late");
    assert_eq!(controller.files().confirm(), Some("b"));
    Ok(())
}

#[test]
fn a_conflict_keeps_both_versions_until_overwritten() -> anyhow::Result<()> {
    let state = tempfile::tempdir()?;
    let project = tempfile::tempdir()?;
    let file = project.path().join("a");
    fs::write(&file, "old")?;
    let mut controller = start(state.path(), project.path())?;
    open(&mut controller, "a")?;
    controller.files_mut().edit("mine".into());
    fs::write(&file, "theirs")?;

    save(&mut controller)?;
    assert!(controller.files().conflicted());
    assert!(controller.files().dirty());
    assert_eq!(fs::read_to_string(&file)?, "theirs");

    controller.files_mut().overwrite();
    wait(&mut controller, |files| !files.saving())?;
    assert!(!controller.files().conflicted());
    assert_eq!(fs::read_to_string(&file)?, "mine");

    // A removed file is also a conflict, and overwriting recreates it.
    controller.files_mut().edit("again".into());
    fs::remove_file(&file)?;
    save(&mut controller)?;
    assert!(controller.files().conflicted());
    assert!(!file.exists());
    controller.files_mut().overwrite();
    wait(&mut controller, |files| !files.saving())?;
    assert_eq!(fs::read_to_string(&file)?, "again");
    Ok(())
}

#[test]
fn a_file_that_is_not_text_leaves_the_editor_alone() -> anyhow::Result<()> {
    let state = tempfile::tempdir()?;
    let project = tempfile::tempdir()?;
    fs::write(project.path().join("a"), "a")?;
    fs::write(project.path().join("binary"), [0xff, 0xfe])?;
    let mut controller = start(state.path(), project.path())?;
    open(&mut controller, "a")?;

    controller.files_mut().select("binary");
    wait(&mut controller, |files| !files.loading())?;
    assert_eq!(controller.files().path(), Some("a"));
    assert!(controller.files().message().contains("not UTF-8"));
    Ok(())
}

/// Keeps ticking for long enough for several watch checks.
fn linger(controller: &mut Controller) {
    let deadline = Instant::now() + Duration::from_millis(1500);
    while Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
        controller.tick();
    }
}

#[test]
fn outside_changes_reach_the_listing() -> anyhow::Result<()> {
    let state = tempfile::tempdir()?;
    let project = tempfile::tempdir()?;
    fs::create_dir(project.path().join("src"))?;
    let mut controller = start(state.path(), project.path())?;
    controller.files_mut().enter("src");
    wait(&mut controller, |files| {
        files.listing_note() == "This directory is empty."
    })?;

    fs::write(project.path().join("src/new"), "")?;
    wait(&mut controller, |files| files.rows().len() == 1)?;
    fs::rename(
        project.path().join("src/new"),
        project.path().join("src/renamed"),
    )?;
    wait(&mut controller, |files| {
        files.rows().first().is_some_and(|r| r.name == "renamed")
    })?;
    fs::remove_file(project.path().join("src/renamed"))?;
    wait(&mut controller, |files| files.rows().is_empty())?;
    Ok(())
}

#[test]
fn an_unedited_file_follows_the_disk() -> anyhow::Result<()> {
    let state = tempfile::tempdir()?;
    let project = tempfile::tempdir()?;
    let file = project.path().join("a");
    fs::write(&file, "old")?;
    let mut controller = start(state.path(), project.path())?;
    open(&mut controller, "a")?;
    let version = controller.files().text_version();

    // The same size, soon after the first write.
    fs::write(&file, "new")?;
    wait(&mut controller, |files| files.text() == "new")?;
    assert!(controller.files().text_version() > version);
    assert!(!controller.files().dirty());
    assert!(!controller.files().conflicted());

    // Replaced by renaming over it, as many editors do.
    fs::write(project.path().join("tmp"), "renamed")?;
    fs::rename(project.path().join("tmp"), &file)?;
    wait(&mut controller, |files| files.text() == "renamed")?;
    Ok(())
}

#[test]
fn an_outside_change_under_edits_keeps_them_and_conflicts() -> anyhow::Result<()> {
    let state = tempfile::tempdir()?;
    let project = tempfile::tempdir()?;
    let file = project.path().join("a");
    fs::write(&file, "old")?;
    let mut controller = start(state.path(), project.path())?;
    open(&mut controller, "a")?;
    controller.files_mut().edit("mine".into());
    let version = controller.files().text_version();

    fs::write(&file, "theirs")?;
    wait(&mut controller, Files::conflicted)?;
    assert_eq!(controller.files().text(), "mine");
    assert_eq!(controller.files().text_version(), version);
    assert!(controller.files().message().contains("changed on disk"));

    // Putting the file back settles the question.
    fs::write(&file, "old")?;
    wait(&mut controller, |files| !files.conflicted())?;
    assert!(controller.files().dirty());

    fs::write(&file, "theirs")?;
    wait(&mut controller, Files::conflicted)?;
    fs::write(&file, "newer")?;
    linger(&mut controller);
    controller.files_mut().overwrite();
    wait(&mut controller, |files| !files.saving())?;
    assert!(controller.files().conflicted());
    assert_eq!(fs::read_to_string(&file)?, "newer");
    assert_eq!(controller.files().text(), "mine");
    controller.files_mut().overwrite();
    wait(&mut controller, |files| !files.saving())?;
    assert!(!controller.files().conflicted());
    assert_eq!(fs::read_to_string(&file)?, "mine");
    Ok(())
}

#[test]
fn a_removed_file_keeps_its_text_and_can_be_made_again() -> anyhow::Result<()> {
    let state = tempfile::tempdir()?;
    let project = tempfile::tempdir()?;
    let file = project.path().join("a");
    fs::write(&file, "kept")?;
    let mut controller = start(state.path(), project.path())?;
    open(&mut controller, "a")?;

    fs::remove_file(&file)?;
    wait(&mut controller, Files::conflicted)?;
    assert_eq!(controller.files().text(), "kept");
    assert!(controller.files().message().contains("removed"));
    assert!(!file.exists());

    controller.files_mut().overwrite();
    wait(&mut controller, |files| !files.saving())?;
    assert!(!controller.files().conflicted());
    assert_eq!(fs::read_to_string(&file)?, "kept");
    Ok(())
}

#[test]
fn nothing_is_published_again_while_the_disk_is_unchanged() -> anyhow::Result<()> {
    let state = tempfile::tempdir()?;
    let project = tempfile::tempdir()?;
    fs::write(project.path().join("a"), "a")?;
    let mut controller = start(state.path(), project.path())?;
    open(&mut controller, "a")?;
    controller.files_mut().edit("mine".into());
    save(&mut controller)?;
    linger(&mut controller);
    let files = controller.files();
    let versions = (files.rows_version(), files.text_version());
    let message = files.message().to_owned();

    linger(&mut controller);
    let files = controller.files();
    assert_eq!((files.rows_version(), files.text_version()), versions);
    assert_eq!(files.message(), message);
    assert!(message.starts_with("Saved"));
    assert!(!files.conflicted());
    Ok(())
}

#[test]
fn autosave_is_opt_in_and_waits_for_typing_to_stop() -> anyhow::Result<()> {
    let state = tempfile::tempdir()?;
    let project = tempfile::tempdir()?;
    let file = project.path().join("a");
    fs::write(&file, "old")?;
    let mut controller = start(state.path(), project.path())?;
    open(&mut controller, "a")?;

    controller.files_mut().edit("by hand".into());
    linger(&mut controller);
    assert_eq!(fs::read_to_string(&file)?, "old");

    controller.files_mut().set_autosave(true);
    linger(&mut controller);
    assert_eq!(fs::read_to_string(&file)?, "old", "nothing typed since");

    controller.files_mut().edit("typed".into());
    controller.tick();
    assert!(!controller.files().saving());
    wait(&mut controller, |files| !files.dirty() && !files.saving())?;
    assert_eq!(fs::read_to_string(&file)?, "typed");
    Ok(())
}

#[test]
fn autosave_never_overwrites_an_outside_change() -> anyhow::Result<()> {
    let state = tempfile::tempdir()?;
    let project = tempfile::tempdir()?;
    let file = project.path().join("a");
    fs::write(&file, "old")?;
    let mut controller = start(state.path(), project.path())?;
    open(&mut controller, "a")?;
    controller.files_mut().set_autosave(true);
    controller.files_mut().edit("mine".into());
    fs::write(&file, "theirs")?;

    wait(&mut controller, Files::conflicted)?;
    linger(&mut controller);
    assert_eq!(fs::read_to_string(&file)?, "theirs");
    assert!(controller.files().dirty());

    // Putting the file back does not revive the cancelled save.
    fs::write(&file, "old")?;
    wait(&mut controller, |files| !files.conflicted())?;
    linger(&mut controller);
    assert_eq!(fs::read_to_string(&file)?, "old");
    Ok(())
}

#[test]
fn autosave_leaves_switching_to_the_user() -> anyhow::Result<()> {
    let state = tempfile::tempdir()?;
    let project = tempfile::tempdir()?;
    let file = project.path().join("a");
    fs::write(&file, "a")?;
    fs::write(project.path().join("b"), "b")?;
    let mut controller = start(state.path(), project.path())?;
    open(&mut controller, "a")?;
    controller.files_mut().set_autosave(true);

    controller.files_mut().edit("unwanted".into());
    controller.files_mut().select("b");
    linger(&mut controller);
    assert_eq!(controller.files().confirm(), Some("b"));
    assert_eq!(fs::read_to_string(&file)?, "a");

    controller.files_mut().discard();
    wait(&mut controller, |files| files.path() == Some("b"))?;
    linger(&mut controller);
    assert_eq!(fs::read_to_string(&file)?, "a");
    assert_eq!(fs::read_to_string(project.path().join("b"))?, "b");
    Ok(())
}

#[test]
fn many_short_lines_never_reach_the_editor() -> anyhow::Result<()> {
    let state = tempfile::tempdir()?;
    let project = tempfile::tempdir()?;
    fs::write(project.path().join("huge"), "x\n".repeat(100_000))?;
    let mut controller = start(state.path(), project.path())?;
    controller.files_mut().select("huge");
    wait(&mut controller, |files| !files.loading())?;
    assert!(controller.files().path().is_none());
    assert!(controller.files().message().contains("Editor limit"));
    Ok(())
}
