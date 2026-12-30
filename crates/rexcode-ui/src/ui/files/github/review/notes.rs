//! Session-only drafts. Keep them across Back and project changes, like local
//! diff comments. A different remote in the same checkout gets a fresh key.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use super::{Key, Look, NamedKey, State, Target, note, sized, tone};
use crownui::prelude::*;

const MAX_BYTES: usize = 16 * 1024;
const MAX_DRAFTS: usize = 64;

#[derive(Clone, Eq, Ord, PartialEq, PartialOrd)]
struct Review {
    root: PathBuf,
    repo: Arc<str>,
    number: u64,
}

thread_local! {
    static DRAFTS: RefCell<BTreeMap<Review, String>> = const { RefCell::new(BTreeMap::new()) };
}

impl Review {
    fn read(&self) -> String {
        DRAFTS.with_borrow(|drafts| drafts.get(self).cloned().unwrap_or_default())
    }

    // Never evict another review to make room for this one.
    fn save(&self, body: &str) -> Result<(), &'static str> {
        if body.len() > MAX_BYTES {
            return Err("Local notes are limited to 16 KiB. The last edit was not applied.");
        }
        DRAFTS.with_borrow_mut(|drafts| {
            if body.is_empty() {
                drafts.remove(self);
            } else if let Some(held) = drafts.get_mut(self) {
                body.clone_into(held);
            } else if drafts.len() < MAX_DRAFTS {
                drafts.insert(self.clone(), body.to_owned());
            } else {
                return Err("Clear a draft to add another review. The last edit was not applied.");
            }
            Ok(())
        })
    }
}

pub(super) fn view(scheme: Signal<Look>, state: State, target: &Target) -> impl View + use<> {
    let review = Rc::new(Review {
        root: target.root.clone(),
        repo: target.repo.clone(),
        number: target.number,
    });
    keyed(
        move |rt| state.details.with(rt, Option::is_some),
        move |cx, loaded| {
            if !loaded {
                return text("Load the pull request to edit local notes.").boxed();
            }
            let draft = cx.signal(review.read());
            let status = cx.signal(String::new());
            let confirm = cx.signal(false);
            let review = review.clone();
            let save = move |cx: &mut Cx| {
                confirm.set(cx, false);
                match draft.with_untracked(cx, |body| review.save(body)) {
                    Ok(()) => status.set(cx, String::new()),
                    Err(message) => {
                        draft.set(cx, review.read());
                        status.set(cx, message.to_owned());
                    }
                }
            };
            let edit = save.clone();
            let insert = save.clone();
            vstack((
                text("Local notes · Kept until you quit Rexcode. Nothing is posted.")
                    .text_size(sized(12.0))
                    .text_color(tone(scheme, |p| p.muted)),
                text_area(draft, "Write a review…")
                    .label("Local review notes")
                    .flex_1()
                    .min_h(0.0)
                    .w_full()
                    .on_input(move |cx, _| edit(cx))
                    .on_key_down(|_, event| {
                        // The review's tab and refresh shortcuts are ordinary
                        // text and caret keys while this field has focus.
                        if event.key != Key::Named(NamedKey::Escape) {
                            event.stop_propagation();
                        }
                    }),
                note(scheme, status),
                hstack((
                    button("Add file name")
                        .disabled(bind(move |rt| state.chosen.with(rt, Option::is_none)))
                        .on_click(move |cx, _| {
                            if let Some(file) = state.chosen.get(cx) {
                                draft.update(cx, |body| {
                                    if !body.is_empty() && !body.ends_with('\n') {
                                        body.push('\n');
                                    }
                                    body.extend(file.chars().flat_map(char::escape_debug));
                                    body.push_str(": ");
                                });
                                insert(cx);
                            }
                        }),
                    button("Copy notes")
                        .disabled(bind(move |rt| {
                            draft.with(rt, |body| body.trim().is_empty())
                        }))
                        .on_click(move |cx, _| {
                            let body = draft.get(cx);
                            cx.copy_to_clipboard(body);
                            confirm.set(cx, false);
                            status.set(cx, "Copied notes.".to_owned());
                        }),
                    button(bind(move |rt| {
                        if confirm.get(rt) {
                            "Confirm clear"
                        } else {
                            "Clear notes"
                        }
                        .to_owned()
                    }))
                    .disabled(bind(move |rt| draft.with(rt, String::is_empty)))
                    .on_click(move |cx, _| {
                        if confirm.get(cx) {
                            draft.set(cx, String::new());
                            save(cx);
                        } else {
                            confirm.set(cx, true);
                        }
                    }),
                ))
                .gap(6.0),
            ))
            .gap(6.0)
            .items_stretch()
            .flex_1()
            .min_h(0.0)
            .boxed()
        },
    )
    .flex_col()
    .items_stretch()
    .flex_1()
    .min_h(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drafts_belong_to_one_project_remote_and_pull() -> Result<(), &'static str> {
        let review = Review {
            root: "/work/atlas".into(),
            repo: "github.com/team/app".into(),
            number: 23,
        };
        review.save("check fallback")?;
        for other in [
            Review {
                root: "/work/other".into(),
                ..review.clone()
            },
            Review {
                repo: "github.com/team/other".into(),
                ..review.clone()
            },
            Review {
                number: 24,
                ..review.clone()
            },
        ] {
            assert!(other.read().is_empty());
        }
        assert!(review.save(&"x".repeat(MAX_BYTES + 1)).is_err());
        assert_eq!(review.read(), "check fallback");
        review.save("")?;
        assert!(review.read().is_empty());
        Ok(())
    }
}
