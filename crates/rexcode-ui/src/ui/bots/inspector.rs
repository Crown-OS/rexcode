//! The pane beside a bot's chats: its home, its other chats and its files.

use std::cell::Cell;

use crownui::prelude::*;
use rexcode_protocol::ConversationId;

use crate::Controller;
use crate::bots::Bot;
use crate::present::ChatItem;
use crate::ui::theme::typography::sized;
use crate::ui::theme::{self, Look, tone};
use crate::ui::{App, accented, set};

/// The whole pane, its divider included.
const WIDTH: f32 = 295.0;
const DIVIDER: f32 = 1.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Tab {
    #[default]
    Home,
    Chats,
    Files,
}

impl Tab {
    const ALL: [Self; 3] = [Self::Home, Self::Chats, Self::Files];

    const fn name(self) -> &'static str {
        match self {
            Self::Home => "Home",
            Self::Chats => "Chats",
            Self::Files => "Files",
        }
    }
}

/// The bot that the chat `selected` belongs to, as its home or another chat.
fn owner(bots: &[Bot], selected: Option<ConversationId>) -> Option<&Bot> {
    let id = selected?;
    bots.iter()
        .find(|bot| bot.home == Some(id))
        .or_else(|| bots.iter().find(|bot| bot.chats.contains(&id)))
}

/// The bot's chats other than its home, in the bot's order. A chat that the
/// list does not have yet is left out until it does.
fn related(bot: &Bot, chats: &[ChatItem]) -> Vec<ChatItem> {
    if bot.chats.is_empty() {
        return Vec::new();
    }
    // Index only this bot's children, even in a large conversation history.
    let order: std::collections::HashMap<_, _> = bot
        .chats
        .iter()
        .copied()
        .enumerate()
        .filter(|(_, id)| Some(*id) != bot.home)
        .map(|(position, id)| (id, position))
        .collect();
    let mut rows = vec![None; bot.chats.len()];
    for chat in chats {
        if let Some(&position) = order.get(&chat.id) {
            rows[position] = Some(chat);
        }
    }
    rows.into_iter().flatten().cloned().collect()
}

/// Reads from the shown bot, or the default while there is none.
fn read<T: Default>(
    shown: Signal<Option<Bot>>,
    runtime: &mut Runtime,
    pick: impl FnOnce(&Bot) -> T,
) -> T {
    shown.with(runtime, |bot| bot.as_ref().map(pick).unwrap_or_default())
}

/// Runs a fallible bot action and reports its failure in the banner.
fn attempt(
    app: &App,
    cx: &mut Cx,
    action: impl FnOnce(&mut Controller) -> anyhow::Result<()>,
) -> bool {
    let mut result = Ok(());
    app.act(cx, |controller| result = action(controller));
    let succeeded = result.is_ok();
    let status = result
        .err()
        .map(|error| format!("{error:#}"))
        .unwrap_or_default();
    set(cx, app.ui.bot_status, status);
    succeeded
}

pub(in crate::ui) fn view(app: App) -> impl View {
    component(move |cx| {
        let ui = app.ui;
        let shown = cx.signal(None::<Bot>);
        let chats = cx.signal(Vec::<ChatItem>::new());
        // Held above the panel, so that a chat switch keeps them.
        let tab = cx.signal(Tab::default());
        let title = cx.signal(String::new());

        let selection = cx.memo(move |rt| ui.chrome.with(rt, |chrome| chrome.selected));
        cx.effect(move |runtime| {
            let selected = selection.get(runtime);
            let next = ui.bots.with(runtime, |bots| owner(bots, selected).cloned());
            set(runtime, shown, next);
        });
        cx.effect(move |runtime| {
            let ids = shown.with(runtime, |profile| {
                profile.as_ref().map(|bot| Bot {
                    home: bot.home,
                    chats: bot.chats.clone(),
                    ..Default::default()
                })
            });
            let next = ids.map_or_else(Vec::new, |bot| {
                ui.chats.with(runtime, |all| related(&bot, all))
            });
            set(runtime, chats, next);
        });

        let titled_for = Cell::new(None);
        keyed(
            move |runtime| shown.with(runtime, |bot| bot.as_ref().map(|bot| bot.id)),
            move |cx, id| {
                let Some(id) = id else {
                    return vstack(()).display_none().boxed();
                };
                // A title typed for one bot must not create another's chat.
                if titled_for.replace(Some(id)).is_some_and(|last| last != id) {
                    title.set(cx, String::new());
                }
                panel(app.clone(), id, shown, chats, tab, title).boxed()
            },
        )
        .flex_col()
        .items_stretch()
        .h_full()
        .shrink(0.0)
        .min_h(0.0)
    })
}

fn panel(
    app: App,
    id: u64,
    shown: Signal<Option<Bot>>,
    chats: Signal<Vec<ChatItem>>,
    tab: Signal<Tab>,
    title: Signal<String>,
) -> impl View {
    let scheme = app.ui.scheme;
    let header = vstack((
        text(bind(move |rt| read(shown, rt, |bot| bot.name.clone())))
            .text_size(sized(16.0))
            .font_semibold()
            .truncate()
            .min_w(0.0),
        text(bind(move |rt| {
            if read(shown, rt, |bot| bot.paused) {
                "Paused".to_owned()
            } else {
                "Ready".to_owned()
            }
        }))
        .text_size(sized(11.0))
        .text_color(tone(scheme, |p| p.muted)),
    ))
    .items_stretch()
    .gap(2.0)
    .shrink(0.0);

    let body = keyed(
        move |rt| tab.get(rt),
        move |_, tab| match tab {
            Tab::Home => home(app.clone(), id, shown).boxed(),
            Tab::Chats => chat_list(app.clone(), id, chats, title).boxed(),
            Tab::Files => files(app.clone(), id, shown).boxed(),
        },
    )
    .flex_col()
    .items_stretch()
    .shrink(0.0);

    hstack((
        vstack(())
            .w(DIVIDER)
            .shrink(0.0)
            .bg(tone(scheme, |p| p.border)),
        vstack((
            header,
            tabs(scheme, tab),
            scroll_view(body).flex_1().min_h(0.0),
        ))
        .items_stretch()
        .w(WIDTH - DIVIDER)
        .p(12.0)
        .gap(10.0)
        .min_h(0.0),
    ))
    .role(Role::Group)
    .label("Bot inspector")
    .items_stretch()
    .w(WIDTH)
    .flex_1()
    .min_h(0.0)
    .overflow_hidden()
}

fn tabs(scheme: Signal<Look>, shown: Signal<Tab>) -> impl View {
    let [home, chats, files] = Tab::ALL.map(|tab| {
        button(tab.name())
            .role(Role::Tab)
            .value(bind(move |rt| {
                if shown.get(rt) == tab {
                    "selected".to_owned()
                } else {
                    String::new()
                }
            }))
            .flex_1()
            .bg(bind(move |rt| {
                let palette = theme::palette(scheme.get(rt));
                if shown.get(rt) == tab {
                    palette.raised
                } else {
                    palette.window
                }
            }))
            .on_click(move |cx, _| shown.set(cx, tab))
    });
    hstack((home, chats, files))
        .role(Role::TabList)
        .label("Bot sections")
        .gap(4.0)
        .shrink(0.0)
}

fn home(app: App, id: u64, shown: Signal<Option<Bot>>) -> impl View {
    let ui = app.ui;
    let open = app.clone();
    let at_home = move |rt: &mut Runtime| {
        let home = read(shown, rt, |bot| bot.home);
        home.is_some() && ui.chrome.with(rt, |c| c.selected) == home
    };
    vstack((
        text(bind(move |rt| {
            let Some(home) = read(shown, rt, |bot| bot.home) else {
                return "No home chat yet.".to_owned();
            };
            ui.chats.with(rt, |chats| {
                chats.iter().find(|chat| chat.id == home).map_or_else(
                    || "Waiting for the home chat…".to_owned(),
                    |chat| match chat.status {
                        "" => chat.title.clone(),
                        status => format!("{} · {status}", chat.title),
                    },
                )
            })
        })),
        accented(
            button(bind(move |rt| {
                if at_home(rt) {
                    "Home chat is open".to_owned()
                } else {
                    "Open home chat".to_owned()
                }
            })),
            ui.scheme,
        )
        .disabled(bind(at_home))
        .on_click(move |cx, _| {
            attempt(&open, cx, |controller| controller.open_bot(id));
        }),
        edit_button(app, id),
    ))
    .items_stretch()
    .gap(8.0)
}

fn chat_list(app: App, id: u64, chats: Signal<Vec<ChatItem>>, title: Signal<String>) -> impl View {
    let ui = app.ui;
    let create = {
        let app = app.clone();
        move |cx: &mut Cx| {
            let name = title.with_untracked(cx, |title| title.trim().to_owned());
            if !name.is_empty()
                && attempt(&app, cx, |controller| controller.new_bot_chat(id, &name))
            {
                title.set(cx, String::new());
            }
        }
    };
    let submit = create.clone();
    vstack((
        text_field(title, "New chat title")
            .label("Bot chat title")
            .w_full()
            .on_submit(move |cx, _| submit(cx)),
        accented(button("New bot chat"), ui.scheme)
            .disabled(bind(move |rt| {
                title.with(rt, |title| title.trim().is_empty())
            }))
            .on_click(move |cx, _| create(cx)),
        keyed(
            move |rt| chats.with(rt, Vec::is_empty),
            move |_, empty| {
                if empty {
                    text("No other chats yet.")
                        .text_color(tone(ui.scheme, |p| p.muted))
                        .boxed()
                } else {
                    vstack(()).display_none().boxed()
                }
            },
        ),
        for_each(
            chats,
            |chat: &ChatItem| chat.id,
            move |_, item| chat_row(app.clone(), item),
        )
        .flex_col()
        .items_stretch()
        .gap(4.0),
    ))
    .items_stretch()
    .gap(8.0)
}

fn chat_row(app: App, item: Signal<ChatItem>) -> impl View {
    let scheme = app.ui.scheme;
    button(bind(move |rt| {
        item.with(rt, |chat| match chat.status {
            "" => chat.title.clone(),
            status => format!("{} · {status}", chat.title),
        })
    }))
    .value(bind(move |rt| {
        if item.with(rt, |chat| chat.selected) {
            "selected".to_owned()
        } else {
            String::new()
        }
    }))
    .justify_start()
    .truncate()
    .min_w(0.0)
    .bg(bind(move |rt| {
        let palette = theme::palette(scheme.get(rt));
        if item.with(rt, |chat| chat.selected) {
            palette.raised
        } else {
            palette.window
        }
    }))
    .on_click(move |cx, _| {
        let id = item.with_untracked(cx, |chat| chat.id);
        app.act(cx, |controller| controller.open(id));
    })
}

fn files(app: App, id: u64, shown: Signal<Option<Bot>>) -> impl View {
    let scheme = app.ui.scheme;
    vstack((edit_button(app, id), documents(scheme, shown)))
        .items_stretch()
        .gap(10.0)
}

/// SOUL.md and MEMORY.md, read only.
fn documents(scheme: Signal<Look>, shown: Signal<Option<Bot>>) -> impl View {
    vstack((
        document(scheme, shown, "SOUL.md", |bot| &bot.soul),
        divider(),
        document(scheme, shown, "MEMORY.md", |bot| &bot.memory),
    ))
    .items_stretch()
    .gap(10.0)
}

fn document(
    scheme: Signal<Look>,
    shown: Signal<Option<Bot>>,
    name: &'static str,
    content: fn(&Bot) -> &String,
) -> impl View {
    vstack((
        text(name).font_semibold(),
        text(bind(move |rt| {
            let written = read(shown, rt, |bot| content(bot).clone());
            if written.is_empty() {
                format!("{name} is empty.")
            } else {
                written
            }
        }))
        .text_size(sized(12.0))
        .text_color(tone(scheme, |p| p.muted)),
    ))
    .items_stretch()
    .gap(4.0)
}

fn edit_button(app: App, id: u64) -> impl View {
    let editor = app.ui.bot_editor;
    button("Edit profile")
        .bg(tone(app.ui.scheme, |p| p.raised))
        .on_click(move |cx, _| editor.set(cx, Some(id)))
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU128;

    use ::semantics::{Role, SemanticId, UiAction};
    use crownui::ext::Ui;

    use super::*;

    fn chat_id(value: u128) -> ConversationId {
        ConversationId::new(NonZeroU128::MIN.saturating_add(value))
    }

    fn item(value: u128) -> ChatItem {
        ChatItem {
            id: chat_id(value),
            title: format!("Chat {value}"),
            status: "",
            selected: false,
        }
    }

    fn bot(id: u64, home: u128, chats: &[u128]) -> Bot {
        Bot {
            id,
            home: Some(chat_id(home)),
            chats: chats.iter().copied().map(chat_id).collect(),
            ..Bot::default()
        }
    }

    #[test]
    fn only_a_bots_own_chats_have_an_owner() {
        let bots = [bot(1, 1, &[2]), bot(2, 3, &[4])];
        let found = |value| owner(&bots, Some(chat_id(value))).map(|bot| bot.id);
        assert_eq!(found(1), Some(1));
        assert_eq!(found(2), Some(1));
        assert_eq!(found(4), Some(2));
        assert_eq!(found(9), None);
        assert_eq!(owner(&bots, None), None);
    }

    #[test]
    fn related_chats_skip_home_and_unknown_chats_in_bot_order() {
        let chats = [item(1), item(2), item(3), item(5)];
        let shown: Vec<ConversationId> = related(&bot(1, 1, &[3, 1, 4, 2]), &chats)
            .iter()
            .map(|chat| chat.id)
            .collect();
        assert_eq!(shown, [chat_id(3), chat_id(2)]);
    }

    /// The semantic tree as text. Without frames, a resize marks it stale.
    fn tree(ui: &mut Ui) -> String {
        for size in [800.0, 801.0] {
            ui.set_viewport(Size::new(size, size));
        }
        ui.semantic_tree().to_string()
    }

    fn find_tab(ui: &mut Ui, name: &str) -> anyhow::Result<SemanticId> {
        tree(ui);
        let tree = ui.semantic_tree();
        let mut stack: Vec<SemanticId> = tree.root().into_iter().collect();
        while let Some(id) = stack.pop() {
            if let Some(node) = tree.get(id) {
                if node.role == Role::Tab && node.name.as_deref() == Some(name) {
                    return Ok(id);
                }
                stack.extend(node.children.iter().copied());
            }
        }
        Err(anyhow::anyhow!("no {name} tab: {tree}"))
    }

    fn look(cx: &mut Cx) -> Signal<Look> {
        cx.signal(Look {
            hide_emails: false,
            scheme: ColorScheme::Light,
            accent: None,
            weight: Default::default(),
        })
    }

    #[test]
    fn choosing_a_tab_marks_only_that_tab() -> anyhow::Result<()> {
        let mut ui = Ui::new(component(|cx| {
            let scheme = look(cx);
            let shown = cx.signal(Tab::default());
            tabs(scheme, shown)
        }));
        let files = find_tab(&mut ui, "Files")?;
        ui.perform(files, &UiAction::Click)?;
        tree(&mut ui);
        for (name, selected) in [("Home", false), ("Chats", false), ("Files", true)] {
            let id = find_tab(&mut ui, name)?;
            let value = ui
                .semantic_tree()
                .get(id)
                .and_then(|node| node.value.clone())
                .unwrap_or_default();
            assert_eq!(value == "selected", selected, "{name}");
        }
        Ok(())
    }

    #[test]
    fn documents_show_the_saved_text_or_say_it_is_empty() {
        let mut ui = Ui::new(component(|cx| {
            let scheme = look(cx);
            let shown = cx.signal(Some(Bot {
                soul: "Reviews with care".into(),
                ..Bot::default()
            }));
            documents(scheme, shown)
        }));
        let shown = tree(&mut ui);
        assert!(shown.contains("Reviews with care"), "{shown}");
        assert!(shown.contains("MEMORY.md is empty."), "{shown}");
    }
}
