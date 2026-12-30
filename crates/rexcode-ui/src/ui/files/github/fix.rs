//! Opening an issue fetches text only. Creating a checkout and sending the
//! reviewed text to a local Claude Code process are separate user actions.

use super::{App, Permit, State, identity, work};
use crownui::prelude::*;
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Clone, Copy)]
struct Form {
    draft: Signal<String>,
    path: Signal<Option<PathBuf>>,
    busy: Signal<bool>,
    loaded: Signal<bool>,
    note: Signal<String>,
}

fn run<T: Send + 'static>(
    cx: &mut Cx,
    form: Form,
    job: impl FnOnce() -> Result<T, String> + Send + 'static,
    done: impl FnOnce(&mut Cx, T) + 'static,
) {
    if form.busy.get(cx) {
        return;
    }
    let Some(permit) = Permit::take() else {
        form.note
            .set(cx, "GitHub is busy. Try again shortly.".into());
        return;
    };
    form.busy.set(cx, true);
    cx.spawn(
        async move {
            tokio::task::spawn_blocking(move || {
                let _permit = permit;
                job()
            })
            .await
            .unwrap_or_else(|_| Err("The issue task stopped.".into()))
        },
        move |cx, result| {
            form.busy.set(cx, false);
            match result {
                Ok(value) => done(cx, value),
                Err(error) => form.note.set(cx, error),
            }
        },
    );
}

pub(super) fn view(
    app: App,
    state: State,
    root: PathBuf,
    repo: Arc<str>,
    number: u64,
) -> impl View {
    component(move |cx| {
        let form = Form {
            draft: cx.signal(String::new()),
            path: cx.signal(None),
            busy: cx.signal(false),
            loaded: cx.signal(false),
            note: cx.signal("Loading issue…".to_owned()),
        };
        let project = root.clone();
        let scope = repo.clone();
        run(
            cx,
            form,
            move || identity::issue(&project, &scope, number),
            move |cx, draft| {
                form.draft.set(cx, draft);
                form.loaded.set(cx, true);
                form.note.set(
                    cx,
                    format!(
                        "Create branch rexcode/issue-{number} from local HEAD in a sibling folder."
                    ),
                );
            },
        );
        let ready = cx.memo(move |rt| form.path.with(rt, Option::is_some));
        let label = bind(move |rt| {
            if form.busy.get(rt) {
                "Working…"
            } else if ready.get(rt) {
                "Start Claude Code"
            } else {
                "Create worktree"
            }
            .to_owned()
        });
        let disabled = bind(move |rt| {
            !form.loaded.get(rt)
                || form.busy.get(rt)
                || form.draft.with(rt, |draft| {
                    draft.trim().is_empty()
                        || draft.len() > rexcode_terminal::MAX_INPUT_BYTES
                        || draft.contains('\0')
                })
        });
        let action = button(label).disabled(disabled).on_click({
            let repo = repo.clone();
            move |cx, _| {
                let project = root.clone();
                let scope = repo.clone();
                let app = app.clone();
                let existing = form.path.get(cx);
                let launching = existing.is_some();
                let original = project.clone();
                form.note.set(cx, "Checking the project repository…".into());
                run(
                    cx,
                    form,
                    move || {
                        if !identity::resolve(&project)?.eq_ignore_ascii_case(&scope) {
                            let message = "The repository changed. Go back and refresh GitHub.";
                            return Err(message.into());
                        }
                        match existing {
                            Some(path) => Ok(path),
                            None => work::create(&project, number),
                        }
                    },
                    move |cx, path| {
                        if !launching {
                            let message = format!(
                                "Ready at {}. Claude will send the prompt to your provider.",
                                path.display(),
                            );
                            form.note.set(cx, message);
                            form.path.set(cx, Some(path));
                            return;
                        }
                        let draft = form.draft.get(cx);
                        match work::launch(cx, &app, &original, &path, &draft) {
                            Ok(()) => state.fixing.set(cx, None),
                            Err(error) => form.note.set(cx, error),
                        }
                    },
                );
            }
        });
        vstack((
            hstack((
                button("Back to issues")
                    .disabled(form.busy)
                    .on_click(move |cx, _| state.fixing.set(cx, None)),
                text(format!("{repo} · Issue #{number}"))
                    .truncate()
                    .min_w(0.)
                    .flex_1(),
            ))
            .items_center()
            .gap(10.),
            text("Check the issue text first. Terminal session details include this prompt.")
                .text_size(12.),
            text_area(form.draft, "Issue fix prompt")
                .label("Issue fix prompt")
                .disabled(bind(move |rt| !form.loaded.get(rt) || form.busy.get(rt)))
                .flex_1()
                .min_h(0.)
                .w_full(),
            text(form.note).text_size(12.),
            hstack((
                action,
                button("Copy prompt")
                    .disabled(bind(move |rt| !form.loaded.get(rt)))
                    .on_click(move |cx, _| {
                        let value = form.draft.get(cx);
                        cx.copy_to_clipboard(value);
                    }),
                button("Copy path")
                    .hidden(bind(move |rt| !ready.get(rt)))
                    .on_click(move |cx, _| {
                        if let Some(path) = form.path.get(cx) {
                            cx.copy_to_clipboard(path.display().to_string());
                        }
                    }),
            ))
            .gap(8.),
        ))
        .items_stretch()
        .gap(8.)
        .flex_1()
        .min_h(0.)
        .min_w(0.)
    })
}
