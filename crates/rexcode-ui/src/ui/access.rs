//! The composer's lock chip: what the selected provider's adapter allows.
//!
//! It only informs and changes nothing. The wording follows the adapters in
//! `rexcode-agents`, so update it when they change.

use crownui::kit::{dialog, icon_colored, icons};
use crownui::prelude::*;

use crate::new_chat::Agent;
use crate::ui::theme::tone;
use crate::ui::theme::typography::sized;

/// The chip's text. `None` is the daemon's default provider.
fn mode(agent: Option<Agent>) -> &'static str {
    match agent {
        Some(Agent::Claude) => "No tools",
        Some(Agent::Codex) => "Read-only",
        Some(Agent::Acp) => "External agent",
        Some(Agent::Mock) => "Local mock",
        None => "Agent access",
    }
}

fn title(agent: Option<Agent>) -> String {
    match agent {
        Some(agent) => format!("{} access", agent.name()),
        None => "Agent access".to_owned(),
    }
}

fn details(agent: Option<Agent>) -> &'static str {
    match agent {
        Some(Agent::Claude) => {
            "Claude runs with no tools, MCP servers or hooks. Project and local \
             settings are not loaded."
        }
        Some(Agent::Codex) => {
            "Codex uses a read-only sandbox, and approval requests are declined. \
             It may still run commands that need no approval, and it loads your \
             own Codex configuration."
        }
        Some(Agent::Acp) => {
            "No file or terminal access or MCP servers are offered to the ACP \
             agent, and permission requests are rejected. This is not a sandbox: \
             what the agent does without asking is up to the agent."
        }
        Some(Agent::Mock) => "Replies come from a local mock, for testing and offline use.",
        None => {
            "No provider is selected, so the daemon's default applies. Its access \
             policy is not known here."
        }
    }
}

pub(super) fn chip(
    ui: super::Signals,
    agent: impl Fn(&mut Runtime) -> Option<crate::new_chat::Agent> + Copy + 'static,
) -> impl View {
    component(move |cx| {
        let open = cx.signal(false);
        let scheme = ui.scheme;

        hstack((
            hstack((
                icon_colored(icons::LOCK, 1.8, |t| t.text.icon_muted)
                    .size(11.0)
                    .shrink(0.0),
                text(bind(move |rt| mode(agent(rt)).to_owned()))
                    .text_size(sized(12.0))
                    .text_color(tone(scheme, |p| p.tertiary))
                    .truncate()
                    .min_w(0.0),
            ))
            .role(Role::Button)
            .label(bind(move |rt| {
                let agent = agent(rt);
                match agent {
                    Some(_) => format!("{}: {}. Show details", title(agent), mode(agent)),
                    None => "Agent access. Show details".to_owned(),
                }
            }))
            .focusable(true)
            .items_center()
            .h(24.0)
            .px(6.0)
            .gap(6.0)
            .rounded(8.0)
            .min_w(0.0)
            .on_click(move |cx, event| {
                event.stop_propagation();
                open.set(cx, true);
            }),
            // Escape closes the dialog by itself.
            dialog(open, move || {
                vstack((
                    text(bind(move |rt| title(agent(rt))))
                        .role(Role::Heading)
                        .font_semibold(),
                    vstack(
                        text(bind(move |rt| details(agent(rt)).to_owned()))
                            .text_size(sized(12.0))
                            .text_color(tone(scheme, |p| p.tertiary)),
                    )
                    .items_stretch()
                    .role(Role::Group)
                    .label(bind(move |rt| details(agent(rt)).to_owned()))
                    .focusable(true),
                    hstack((
                        spacer(),
                        button("Close")
                            .label("Close access details")
                            .bg(tone(scheme, |p| p.raised))
                            .on_click(move |cx, event| {
                                event.stop_propagation();
                                open.set(cx, false);
                            }),
                    )),
                ))
                .items_stretch()
                .w(360.0)
                .gap(8.0)
                // A press in the card is not a press on what lies behind it.
                .on_click(|_, event| event.stop_propagation())
                .focusable(false)
            }),
        ))
        .min_w(0.0)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_provider_shows_its_own_mode() {
        assert_eq!(mode(Some(Agent::Claude)), "No tools");
        assert_eq!(mode(Some(Agent::Codex)), "Read-only");
        assert_eq!(mode(Some(Agent::Acp)), "External agent");
        assert_eq!(mode(Some(Agent::Mock)), "Local mock");
        assert_eq!(mode(None), "Agent access");
    }

    #[test]
    fn titles_name_the_selected_provider() {
        for agent in Agent::ALL {
            assert_eq!(title(Some(agent)), format!("{} access", agent.name()));
        }
        assert_eq!(title(None), "Agent access");
    }

    #[test]
    fn details_do_not_overstate_the_limits() {
        assert!(details(Some(Agent::Claude)).contains("no tools"));
        assert!(details(Some(Agent::Codex)).contains("may still run commands"));
        assert!(details(Some(Agent::Acp)).contains("not a sandbox"));
        assert!(details(None).contains("not known"));
    }
}
