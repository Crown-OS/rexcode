//! Project navigation and the shared workspace frame.

use super::sidebar_layout::SidebarLayout;
use super::*;
use crownui::kit::{dialog, icon_colored, icons};

pub(super) fn blank(cx: &mut Cx, app: &App) {
    set(cx, app.ui.more, false);
    app.act(cx, |c| {
        c.deselect();
        c.show(Screen::Chats);
    });
}

pub(super) fn panel_button(workspace: bool, left: bool) -> Element<impl crownui::ext::Kind> {
    let mark = if left {
        icons::PANEL_LEFT
    } else {
        icons::PANEL_RIGHT
    };
    let content = if workspace {
        icon_colored(mark, 1.5, |t| t.text.icon_muted)
            .size(16.0)
            .boxed()
    } else {
        text(if left { "☰" } else { ">_" }).boxed()
    };
    hstack(content)
        .role(Role::Button)
        .focusable(true)
        .items_center()
        .justify_center()
}

fn github(ui: Signals, dismissed: Signal<bool>) -> impl View {
    component(move |cx| {
        let error = cx.signal(String::new());
        let tint = || {
            tone(ui.scheme, |p| {
                if p.window == rgb(0x0e0e10) {
                    rgb(0xbda7e0)
                } else {
                    p.accent
                }
            })
        };
        vstack((
            hstack((
                hstack((
                    icon_colored(icons::STAR, 1.8, |t| t.text.icon_muted).size(12.0),
                    text("Star on GitHub")
                        .text_color(tint())
                        .text_size(sized(10.0)),
                ))
                .items_center()
                .gap(6.0)
                .flex_1()
                .h(30.0)
                .role(Role::Button)
                .label("Star on GitHub")
                .focusable(true)
                .on_click(move |cx, _| {
                    web_links::open(cx, "https://github.com/Crown-OS/rexcode", error)
                }),
                hstack(icon_colored(icons::X, 1.6, |t| t.text.icon_muted).size(12.0))
                    .size(30.0)
                    .items_center()
                    .justify_center()
                    .role(Role::Button)
                    .label("Dismiss GitHub link")
                    .focusable(true)
                    .on_click(move |cx, _| dismissed.set(cx, true)),
            ))
            .items_center()
            .pl(9.0)
            .h(30.0)
            .rounded(8.0)
            .bg(Color::new(0.65, 0.51, 0.78, 0.15)),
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
    hstack((
        icon_colored(mark, 1.7, |t| t.text.icon_muted).size(15.0),
        text(name).text_size(sized(12.0)),
        spacer(),
        text(keys)
            .text_size(sized(10.0))
            .text_color(tone(ui.scheme, |p| p.tertiary)),
    ))
    .role(Role::Button)
    .label(name)
    .focusable(true)
    .items_center()
    .gap(8.0)
    .h(32.0)
    .px(7.0)
    .rounded(8.0)
    .hover(|s| s.bg(Color::new(0.5, 0.5, 0.5, 0.12)))
    .on_click(move |cx, _| activate(cx))
}

fn rail(app: App, settings: Settings, layout: SidebarLayout) -> impl View {
    component(move |cx| {
        let ui = app.ui;
        let search = cx.signal(false);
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
                        text("Local").text_size(sized(12.5)).pl(30.0),
                        spacer(),
                        hstack(
                            icon_colored(icons::SETTINGS, 1.6, |t| t.text.icon_muted).size(15.0),
                        )
                        .role(Role::Button)
                        .label("Settings")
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
                .py(8.0)
                .flex_1()
                .min_h(0.0)
                .boxed()
            },
        )
        .flex_col()
        .items_stretch()
        .flex_1()
        .min_h(0.0);
        let palette = app.clone();
        vstack((
            body,
            button("Search workspace")
                .shortcut(palette::TOGGLE)
                .hidden(true)
                .h(0.0)
                .w(0.0)
                .p(0.0)
                .on_click(move |cx, _| {
                    ui.jumps.release(cx);
                    search.set(cx, true);
                }),
            dialog(search, move || palette::body(palette.clone(), search)),
        ))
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
            window_controls(),
            layout.toggle(&app),
            history::bar(app.clone()),
            button("···")
                .label("Workspace menu")
                .text_size(sized(15.0))
                .bg(tone(ui.scheme, |p| p.window))
                .size(26.0)
                .p(0.0)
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
        .px(6.0)
        .gap(3.0)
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
        let content = hstack((layout.column(rail(app.clone(), settings, layout)), body))
            .items_stretch()
            .gap(4.0)
            .px(5.0)
            .pb(5.0)
            .flex_1()
            .min_h(0.0);
        let shell = vstack((header, content))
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
