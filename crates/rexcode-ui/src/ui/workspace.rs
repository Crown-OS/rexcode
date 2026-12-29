//! Project navigation and the shared workspace frame.

use super::sidebar_layout::SidebarLayout;
use super::*;
use crownui::kit::{icon_colored, icons};

pub(super) fn blank(cx: &mut Cx, app: &App) {
    set(cx, app.ui.more, false);
    app.act(cx, |c| {
        c.deselect();
        c.show(Screen::Chats);
    });
}

// Zeron lays out each title action on a 24px square, with a wider space
// between groups than between the two history controls.
pub(super) const BAR_CONTROL: f32 = 24.0;
pub(super) const BAR_GROUP_GAP: f32 = 8.0;
pub(super) const BAR_GAP: f32 = 2.0;
const BAR_HOVER: Color = Color::from_rgba8(235, 235, 235, 28);
const BAR_PRESSED: Color = Color::from_rgba8(235, 235, 235, 41);

fn bar_ink(theme: &Theme) -> Color {
    if theme.mode.is_dark() {
        rgb(0x949496)
    } else {
        rgb(0x6a6a6b)
    }
}

pub(super) fn bar_button(
    mark: &'static str,
    size: f32,
    classic: Option<&'static str>,
) -> Element<impl crownui::ext::Kind> {
    let content = match classic {
        Some(label) => text(label).boxed(),
        None => icon_colored(mark, 1.5, bar_ink).size(size).boxed(),
    };
    hstack(content)
        .role(Role::Button)
        .focusable(true)
        .cursor(CursorIcon::Pointer)
        .items_center()
        .justify_center()
        .rounded(6.0)
        .hover(|style| style.bg(BAR_HOVER))
        .active(|style| style.bg(BAR_PRESSED))
}

pub(super) fn panel_button(workspace: bool, left: bool) -> Element<impl crownui::ext::Kind> {
    // The panel buttons have 5px padding from the caller on each side.
    // The inset bar distinguishes the two panes even at small sizes.
    let (mark, label) = if left {
        (
            r##"<rect x="2" y="3" width="20" height="18" rx="4"/><rect x="6" y="7" width="6" height="10" rx="1" fill="#000" stroke="none"/>"##,
            "☰",
        )
    } else {
        (
            r#"<rect x="2" y="3" width="20" height="18" rx="4"/><path d="M17 8v8"/>"#,
            ">_",
        )
    };
    bar_button(mark, BAR_CONTROL - 10.0, (!workspace).then_some(label))
}

fn github(ui: Signals, dismissed: Signal<bool>) -> impl View {
    component(move |cx| {
        let error = cx.signal(String::new());
        let tint = || {
            tone(ui.scheme, |p| {
                if p.window == rgb(0x0e0e10) {
                    rgb(0xc4b5fd)
                } else {
                    p.accent
                }
            })
        };
        vstack((
            hstack((
                hstack((
                    icon(
                        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill="#000" d="M12 2l3.1 6.5 7.1 1-5.2 5 1.2 7-6.2-3.3-6.2 3.3 1.2-7-5.2-5 7.1-1Z"/></svg>"##,
                        tint(),
                    ).size(12.0),
                    text("Star on GitHub")
                        .text_color(tint())
                        .font_medium()
                        .text_size(sized(11.0)),
                ))
                .items_center()
                .gap(6.0)
                .flex_1()
                .h(30.0)
                .cursor(CursorIcon::Pointer)
                .role(Role::Button)
                .label("Star on GitHub")
                .focusable(true)
                .on_click(move |cx, _| {
                    web_links::open(cx, "https://github.com/Crown-OS/rexcode", error)
                }),
                hstack(icon_colored(icons::X, 1.8, bar_ink).size(12.0))
                    .size(22.0)
                    .rounded(4.0)
                    .cursor(CursorIcon::Pointer)
                    .hover(|style| style.bg(BAR_HOVER))
                    .items_center()
                    .justify_center()
                    .role(Role::Button)
                    .label("Dismiss GitHub link")
                    .focusable(true)
                    .on_click(move |cx, _| dismissed.set(cx, true)),
            ))
            .items_center()
            .pl(8.0)
            .pr(4.0)
            .h(30.0)
            .rounded(8.0)
            .bg(tone(ui.scheme, |p| Color { a: 0.2, ..p.accent }))
            .hover(|style| style.bg(Color::from_rgba8(146, 119, 176, 102))),
            text(bind(move |rt| error.get(rt)))
                .text_size(sized(11.0))
                .hidden(bind(move |rt| error.with(rt, String::is_empty)))
                .h(bind(move |rt| {
                    if error.with(rt, String::is_empty) {
                        0.0
                    } else {
                        42.0
                    }
                })),
        ))
        .items_stretch()
        .mb(1.0)
    })
}

fn action(
    ui: Signals,
    mark: &'static str,
    name: &'static str,
    keys: &'static str,
    activate: impl Fn(&mut Cx) + 'static,
) -> impl View {
    let label = text(name).text_size(sized(13.0));
    hstack((
        icon_colored(mark, 1.7, bar_ink).size(16.0),
        if mark == icons::PLUS {
            label.font_medium()
        } else {
            label
        },
        spacer(),
        text(keys)
            .text_size(sized(11.0))
            .text_color(tone(ui.scheme, |p| p.tertiary)),
    ))
    .role(Role::Button)
    .label(name)
    .cursor(CursorIcon::Pointer)
    .focusable(true)
    .items_center()
    .gap(8.0)
    .h(30.0)
    .mb(2.0)
    .px(6.0)
    .rounded(8.0)
    .hover(|s| s.bg(Color::new(0.5, 0.5, 0.5, 0.10)))
    .active(|s| s.bg(Color::new(0.5, 0.5, 0.5, 0.18)))
    .on_click(move |cx, _| activate(cx))
}

fn rail(app: App, settings: Settings, layout: SidebarLayout, search: Signal<bool>) -> impl View {
    component(move |cx| {
        let ui = app.ui;

        let dismissed = cx.signal(false);
        let new = app.clone();
        let open = app.clone();
        let links = app.clone();
        let body = keyed(
            move |rt| ui.more.get(rt),
            move |_, more| {
                if more {
                    return sidebar(open.clone(), settings.clone(), layout).boxed();
                }
                let new = new.clone();
                vstack((
                    action(ui, icons::PLUS, "New chat", "Ctrl+N", move |cx| {
                        blank(cx, &new)
                    }),
                    action(ui, icons::SEARCH, "Search", "Ctrl+K", move |cx| {
                        search.set(cx, true)
                    }),
                    vstack(project_rail::list(links.clone()))
                        .items_stretch()
                        .flex_1()
                        .min_h(0.0)
                        .pt(18.0),
                    show(
                        bind(move |rt| !dismissed.get(rt)),
                        move || github(ui, dismissed),
                        || vstack(()).display_none(),
                    ),
                    hstack((
                        text("Local").text_size(sized(13.0)).pl(30.0),
                        spacer(),
                        hstack(icon_colored(icons::SETTINGS, 1.6, bar_ink).size(16.0))
                            .role(Role::Button)
                            .label("Settings")
                            .cursor(CursorIcon::Pointer)
                            .rounded(8.0)
                            .hover(|style| style.bg(BAR_HOVER))
                            .active(|style| style.bg(BAR_PRESSED))
                            .focusable(true)
                            .size(30.0)
                            .justify_center()
                            .items_center()
                            .on_click(move |cx, _| ui.more.set(cx, true)),
                    ))
                    .items_center()
                    .h(32.0),
                ))
                .items_stretch()
                .px(9.0)
                .pt(9.0)
                .pb(8.0)
                .flex_1()
                .min_h(0.0)
                .boxed()
            },
        )
        .flex_col()
        .items_stretch()
        .flex_1()
        .min_h(0.0);
        vstack(body)
            .items_stretch()
            .w(bind(move |rt| layout.width(rt)))
            .h_full()
            .rounded(12.0)
            .overflow_hidden()
            .bg(tone(ui.scheme, |p| p.sidebar))
    })
}

pub(super) fn window(app: App, settings: Settings) -> impl View {
    component(move |cx| {
        let ui = app.ui;
        let search = cx.signal(false);
        let mut layout = SidebarLayout::new(cx);
        layout.workspace = true;
        layout.follow(cx, move |rt| {
            if ui.chrome.with(rt, |c| c.screen == Screen::Chats) {
                let panes = ui.panes.least_width(rt);
                ui.dock.required(rt, panes)
            } else {
                0.0
            }
        });
        let header = hstack((
            window_controls().self_center(),
            layout.toggle(&app),
            history::bar(app.clone()),
            bar_button(icons::ELLIPSIS, 16.0, None)
                .label("Workspace menu")
                .size(BAR_CONTROL)
                .on_click(move |cx, _| {
                    layout.reveal(cx);
                    ui.more.update(cx, |more| *more = !*more);
                }),
            title_bar_spacer(),
            running::toggle(ui),
            shortcuts::view(app.clone()),
            terminal_dock::toggle(app.clone()),
        ))
        .h(42.0)
        .items_center()
        // Three 28px native controls plus 4px put the first toggle at x=88.
        .pl(4.0)
        .pr(10.0)
        .shrink(0.0);
        let notice = app.clone();
        let body = vstack((
            banner(ui, |c| c.error.clone()),
            show(
                bind(move |rt| ui.bot_status.with(rt, |s| !s.is_empty())),
                move || bots::status(ui),
                || vstack(()).display_none(),
            ),
            bots::editor::view(app.clone()),
            running::panel(app.clone()),
            page(app.clone(), layout),
            toasts::view(notice),
        ))
        .items_stretch()
        .flex_1()
        .min_w(0.0)
        .min_h(0.0)
        .rounded(12.0)
        .overflow_hidden()
        .bg(tone(ui.scheme, |p| p.surface));
        let content = hstack((
            layout.column(rail(app.clone(), settings, layout, search)),
            body,
        ))
        .items_stretch()
        .gap(4.0)
        .px(5.0)
        .pb(5.0)
        .flex_1()
        .min_h(0.0);
        let shell = vstack((
            header,
            content,
            button("Search workspace")
                .shortcut(palette::TOGGLE)
                .hidden(true)
                .absolute()
                .h(0.0)
                .w(0.0)
                .p(0.0)
                .on_click(move |cx, _| {
                    ui.jumps.release(cx);
                    search.set(cx, true);
                }),
            palette::sheet::view(app.clone(), search, layout),
        ))
        .items_stretch()
        .flex_1()
        .min_w(0.0)
        .bg(tone(ui.scheme, |p| p.window))
        .text_color(tone(ui.scheme, |p| p.text))
        .modifier(controls::text_weight(ui.scheme))
        .modifier(typography::interface_font("Geist"))
        .text_size(sized(13.0));
        layout.measure(sidebar_activity::listen(app, shell), ui.composer_limit)
    })
}
