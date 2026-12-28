//! The compact list shown with Activity off: chats under the names of their
//! projects, then those of no listed project. Also keeps the choice between the
//! two lists.

use std::collections::BTreeMap;

use crownui::prelude::*;
use rexcode_protocol::ConversationId;
use serde::{Deserialize, Serialize};

use super::super::theme::tone;
use super::super::theme::typography::sized;
use super::super::{App, set};
use super::Row;
use crate::Controller;
use crate::index::Index;
use crate::present::ChatItem;

/// The sidecar of the chat list that keeps [`Choice`].
const CHOICE: &str = "activity";
/// The sidecar in which `sidebar_empty` notes the project of each chat.
const MEMBERS: &str = "folds";
const UNASSIGNED: &str = "No project";

/// The default is Activity on.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Choice {
    compact: bool,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Members {
    members: Vec<(ConversationId, u64)>,
}

/// What the compact list groups by.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Groups {
    /// IDs and names, in the order of the project list.
    projects: Vec<(u64, String)>,
    members: BTreeMap<ConversationId, u64>,
}

/// Arranges `chats`, given oldest first, with the newest first in each group.
/// Projects with none of them get no heading.
pub(super) fn arrange(chats: &[ChatItem], groups: &Groups) -> Vec<Row> {
    let places: BTreeMap<u64, usize> = groups
        .projects
        .iter()
        .enumerate()
        .map(|(at, (id, _))| (*id, at))
        .collect();
    // The last bucket is for the chats of no listed project.
    let mut buckets = vec![Vec::new(); groups.projects.len() + 1];
    for chat in chats.iter().rev() {
        let at = groups
            .members
            .get(&chat.id)
            .and_then(|project| places.get(project))
            .copied()
            .unwrap_or(groups.projects.len());
        buckets[at].push(chat);
    }
    let headings = groups
        .projects
        .iter()
        .map(|(id, name)| (Some(*id), name.as_str()))
        .chain([(None, UNASSIGNED)]);
    let mut rows = Vec::with_capacity(chats.len() + buckets.len());
    for ((project, name), bucket) in headings.zip(buckets) {
        if bucket.is_empty() {
            continue;
        }
        rows.push(Row::Heading {
            project,
            name: name.to_owned(),
        });
        rows.extend(bucket.into_iter().map(|chat| Row::Compact(chat.clone())));
    }
    rows
}

/// Follows the project list and the chats while `compact` is on.
pub(super) fn follow(cx: &mut Cx, app: &App, compact: Signal<bool>) -> Signal<Groups> {
    let ui = app.ui;
    let controller = app.controller.clone();
    let groups = cx.signal(Groups::default());
    // The chats for which the members were last read.
    let mut read_for: Option<Vec<ConversationId>> = None;
    let mut members = BTreeMap::new();
    cx.effect(move |runtime| {
        if !compact.get(runtime) {
            read_for = None;
            return;
        }
        // Changes with the screen, so a rename in Files shows on leaving it.
        ui.chrome.with(runtime, |_| ());
        let ids: Vec<_> = ui
            .chats
            .with(runtime, |chats| chats.iter().map(|chat| chat.id).collect());
        let Ok(controller) = controller.try_borrow() else {
            return;
        };
        let Some(controller) = controller.as_ref() else {
            return;
        };
        if read_for.as_ref() != Some(&ids) {
            members = controller.index().map(read_members).unwrap_or_default();
            read_for = Some(ids);
        }
        let projects = controller
            .projects()
            .projects
            .iter()
            .map(|project| (project.id, project.name.clone()))
            .collect();
        let found = Groups {
            projects,
            members: members.clone(),
        };
        set(runtime, groups, found);
    });
    groups
}

fn read_members(index: &Index) -> BTreeMap<ConversationId, u64> {
    match index.load_sidecar::<Members>(MEMBERS) {
        Ok(saved) => saved.members.into_iter().collect(),
        Err(error) => {
            eprintln!("cannot load the projects of the chats: {error:#}");
            BTreeMap::new()
        }
    }
}

/// Whether the compact list was chosen. It is read once the controller is
/// there, and kept by [`toggle`].
pub(super) fn choice(cx: &mut Cx, app: &App) -> (Signal<bool>, Signal<bool>) {
    let chrome = app.ui.chrome;
    let controller = app.controller.clone();
    let compact = cx.signal(false);
    let loaded = cx.signal(false);
    cx.effect(move |runtime| {
        if loaded.get(runtime) {
            return;
        }
        // The first publish after connecting changes it.
        chrome.with(runtime, |_| ());
        let Ok(controller) = controller.try_borrow() else {
            return;
        };
        let Some(controller) = controller.as_ref() else {
            return;
        };
        if let Some(index) = controller.index() {
            match index.load_sidecar::<Choice>(CHOICE) {
                Ok(saved) => set(runtime, compact, saved.compact),
                Err(error) => eprintln!("cannot load the sidebar list choice: {error:#}"),
            }
        }
        loaded.set(runtime, true);
    });
    (compact, loaded)
}

/// Turns Activity off and on, and saves which. A damaged file is left as it is.
pub(super) fn toggle(app: App, compact: Signal<bool>, loaded: Signal<bool>) -> impl View {
    let scheme = app.ui.scheme;
    button(bind(move |rt| {
        let tick = if compact.get(rt) { "" } else { "✓ " };
        format!("{tick}Activity")
    }))
    .label(bind(move |rt| {
        let state = if compact.get(rt) { "on" } else { "off" };
        format!("Turn Activity {state}")
    }))
    .text_size(sized(11.0))
    .shrink(0.0)
    .bg(tone(scheme, |p| p.sidebar))
    .text_color(tone(scheme, |p| p.muted))
    .on_click(move |cx, _| {
        let next = !compact.with_untracked(cx, |compact| *compact);
        compact.set(cx, next);
        set(cx, loaded, true);
        let controller = app.controller.borrow();
        if let Some(index) = controller.as_ref().and_then(Controller::index)
            && let Err(error) = index.update_sidecar::<Choice>(CHOICE, |c| c.compact = next)
        {
            eprintln!("cannot save the sidebar list choice: {error:#}");
        }
    })
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU128;

    use super::*;

    fn chat(n: u128) -> ChatItem {
        ChatItem {
            id: ConversationId::new(NonZeroU128::MIN.saturating_add(n)),
            title: n.to_string(),
            status: "",
            selected: false,
        }
    }

    #[test]
    fn groups_follow_the_project_list_with_unassigned_chats_last() {
        let chats: Vec<_> = (1..=5).map(chat).collect();
        let groups = Groups {
            projects: vec![
                (7, "Borealis".into()),
                (3, "Empty".into()),
                (1, "Atlas".into()),
            ],
            // Chat 4 is of a project that was removed.
            members: [(1, 1), (2, 7), (3, 1), (4, 9)]
                .map(|(n, project)| (chat(n).id, project))
                .into(),
        };
        let listed: Vec<_> = arrange(&chats, &groups)
            .into_iter()
            .map(|row| match row {
                Row::Heading { name, .. } => name,
                Row::Compact(chat) => chat.title,
                other => format!("{other:?}"),
            })
            .collect();
        assert_eq!(
            listed,
            ["Borealis", "2", "Atlas", "3", "1", "No project", "5", "4"]
        );
        assert!(arrange(&[], &groups).is_empty());
    }
}
