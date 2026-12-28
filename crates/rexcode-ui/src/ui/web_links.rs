//! Web links in assistant replies, listed below the reply. A click opens the
//! page in the default browser. The context menu (right click, the Menu key or
//! Shift+F10) also copies the address.
//!
//! Replies are untrusted. Only Markdown links to plain `http` and `https`
//! addresses are listed, each button shows the real address, and nothing is
//! opened or fetched until the user asks.

use std::collections::HashSet;
use std::ffi::OsString;
use std::io::ErrorKind;
use std::net::Ipv6Addr;
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::Duration;

use crownui::ext::{Key, Modifiers, NamedKey};
use crownui::kit::{context_menu_at, menu_item};
use crownui::prelude::*;

use super::file_links::{prose, scan};
use super::markdown::mounted;
use super::set;
use super::theme::{Look, tone};
use crate::present::Entry;

/// The program that hands an address to the default browser.
const OPENER: &str = "xdg-open";
/// The most links listed for one reply.
const MAX_LINKS: usize = 32;
/// The most characters of a label, and of an address, that a button shows.
/// The host of an address is always shown in full.
const SHOWN: usize = 80;
const POLL: Duration = Duration::from_millis(100);
/// An opener still running after this many polls has started a browser which
/// it waits for. That is not a failure.
const MAX_POLLS: u32 = 300;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Link {
    title: String,
    url: String,
}

/// Where the authority of `url` ends, if `url` is safe to hand to a browser.
///
/// Browsers reinterpret backslashes, whitespace and non-ASCII hosts, and a user
/// name before the host can pass for the host, so none of these are accepted.
fn authority_end(url: &str) -> Option<usize> {
    if !url.bytes().all(|b| b.is_ascii_graphic() && b != b'\\') {
        return None;
    }
    let (scheme, rest) = url.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return None;
    }
    let authority = rest.split(['/', '?', '#']).next()?;
    let port = if let Some(bracketed) = authority.strip_prefix('[') {
        let (host, after) = bracketed.split_once(']')?;
        host.parse::<Ipv6Addr>().ok()?;
        match after {
            "" => None,
            after => Some(after.strip_prefix(':')?),
        }
    } else {
        let (host, port) = match authority.split_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (authority, None),
        };
        let plain = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_');
        if host.is_empty() || !host.bytes().all(plain) {
            return None;
        }
        port
    };
    if let Some(port) = port
        && !(port.bytes().all(|b| b.is_ascii_digit()) && port.parse::<u16>().is_ok())
    {
        return None;
    }
    Some(scheme.len() + 3 + authority.len())
}

fn title(label: &str, url: &str, host_end: usize) -> String {
    let label: String = label
        .chars()
        .filter(|&c| !matches!(c, '`' | '*' | '\\') && !c.is_control())
        .take(SHOWN)
        .collect();
    // An accepted address is ASCII, so any byte index is a boundary.
    let end = url.len().min(SHOWN.max(host_end));
    let mut shown = url[..end].to_owned();
    if end < url.len() {
        shown.push('…');
    }
    match label.trim() {
        "" => shown,
        label if label == url => shown,
        label => format!("{label} · {shown}"),
    }
}

/// The web pages a reply links to, in order, each address once.
fn links(source: &str, hide_emails: bool) -> Vec<Link> {
    let mut links = Vec::new();
    // Only the list is bounded. The reply is shown in full.
    let source = &source[..source.floor_char_boundary(128 * 1024)];
    let mut budget = 1024;
    if !source.contains("](") {
        return links;
    }
    let mut seen = HashSet::new();
    prose(source, |paragraph| {
        scan(paragraph, &mut budget, &mut |label, url| {
            let Some(host_end) = authority_end(url) else {
                return true;
            };
            if !seen.insert(url) {
                return true;
            }
            let mut title = title(label, url, host_end);
            if hide_emails {
                super::private::hide(&mut title, &Default::default(), &mut Vec::new());
            }
            links.push(Link {
                title,
                url: url.to_owned(),
            });
            links.len() < MAX_LINKS
        })
    });
    links
}

/// Runs `opener` with `url` on its own thread, which also reaps it. The result
/// arrives on the returned channel.
fn launch(opener: impl Into<OsString>, url: &str) -> Result<Receiver<Result<(), String>>, String> {
    if authority_end(url).is_none() {
        return Err("only http and https addresses can be opened".to_owned());
    }
    let mut command = Command::new(opener.into());
    command
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let (sender, receiver) = mpsc::channel();
    std::thread::Builder::new()
        .name("open-link".to_owned())
        .spawn(move || {
            let program = command.get_program().to_string_lossy().into_owned();
            let result = match command.status() {
                Ok(status) if status.success() => Ok(()),
                Ok(status) => Err(format!("{program} failed ({status})")),
                Err(error) if error.kind() == ErrorKind::NotFound => {
                    Err(format!("{program} is not installed"))
                }
                Err(error) => Err(format!("cannot run {program}: {error}")),
            };
            // Nobody listens once the reply is gone.
            let _ = sender.send(result);
        })
        .map_err(|error| format!("cannot start the browser: {error}"))?;
    Ok(receiver)
}

fn failure(reason: &str) -> String {
    format!("Could not open the link: {reason}. Use Copy link instead.")
}

fn wait(cx: &mut Cx, result: Receiver<Result<(), String>>, status: Signal<String>, polls: u32) {
    cx.spawn(
        async { tokio::time::sleep(POLL).await },
        move |cx, ()| match result.try_recv() {
            Ok(Ok(())) => {}
            Ok(Err(reason)) => set(cx, status, failure(&reason)),
            Err(TryRecvError::Empty) if polls < MAX_POLLS => wait(cx, result, status, polls + 1),
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => {
                set(cx, status, failure("the opener stopped unexpectedly"));
            }
        },
    );
}

/// Opens `url` in the browser and reports a failure in `status`.
pub(super) fn open(cx: &mut Cx, url: &str, status: Signal<String>) {
    set(cx, status, String::new());
    match launch(OPENER, url) {
        Ok(result) => wait(cx, result, status, 0),
        Err(reason) => set(cx, status, failure(&reason)),
    }
}

/// The buttons for the web pages an assistant reply links to.
pub(super) fn view(cx: &mut Cx, scheme: Signal<Look>, item: Signal<Entry>) -> impl View + use<> {
    let shown = cx.signal(Vec::new());
    cx.effect(move |runtime| {
        let hide_emails = scheme.with(runtime, |look| look.hide_emails);
        let found = item.with(runtime, |entry| links(&entry.text, hide_emails));
        set(runtime, shown, found);
    });
    // What the last action on a link of this reply has to say.
    let status = cx.signal(String::new());
    let menu: Signal<Option<Point>> = cx.signal(None);
    let target = cx.signal(String::new());
    let pointer = cx.signal(Point::ZERO);
    let list = for_each(shown, Link::clone, move |cx, link| {
        let link = link.with_untracked(cx, Link::clone);
        let url = link.url.clone();
        let choose = link.url.clone();
        let keys = link.url;
        // Where the button is, for a menu opened from the keyboard.
        let place: Signal<Option<Signal<Rect>>> = cx.signal(None);
        let button = button(link.title)
            .role(Role::Link)
            .self_start()
            .text_size(12.0)
            .bg(tone(scheme, |p| p.raised))
            .on_click(move |cx, _| open(cx, &url, status))
            .on_pointer_down(move |cx, event| pointer.set(cx, event.position))
            .on_context_menu(move |cx, event| {
                event.stop_propagation();
                target.set(cx, choose.clone());
                let at = pointer.with_untracked(cx, |at| *at);
                menu.set(cx, Some(at));
            })
            .on_key_down(move |cx, event| {
                let asked = match event.key {
                    Key::Named(NamedKey::ContextMenu) => event.modifiers == Modifiers::NONE,
                    Key::Named(NamedKey::F(10)) => {
                        event.modifiers
                            == Modifiers {
                                shift_key: true,
                                ..Modifiers::NONE
                            }
                    }
                    _ => false,
                };
                if !asked {
                    return;
                }
                event.prevent_default();
                target.set(cx, keys.clone());
                let at = place.with_untracked(cx, |place| *place);
                let at = at.map_or(Point::ZERO, |rect| rect.with_untracked(cx, |r| r.origin));
                menu.set(cx, Some(at));
            });
        vstack(mounted(button, move |cx, node| {
            let rect = cx.observe_rect(node);
            place.set(cx, Some(rect));
        }))
        .items_stretch()
        .pt(4.0)
    })
    .flex_col()
    .items_stretch();
    let choices = move || {
        (
            menu_item("Open").on_click(move |cx, _| {
                let url = target.with_untracked(cx, String::clone);
                open(cx, &url, status);
            }),
            menu_item("Copy link").on_click(move |cx, _| {
                let url = target.with_untracked(cx, String::clone);
                cx.copy_to_clipboard(url);
                set(cx, status, "Link copied.".to_owned());
            }),
        )
    };
    let feedback = keyed(
        move |rt| status.with(rt, |status| !status.is_empty()),
        move |_, said| {
            if !said {
                return vstack(()).display_none().boxed();
            }
            text(bind(move |rt| status.get(rt)))
                .text_size(12.0)
                .text_color(tone(scheme, |p| p.muted))
                .pt(4.0)
                .boxed()
        },
    );
    vstack((list, feedback, context_menu_at(menu, choices))).items_stretch()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_plain_web_addresses() {
        for url in [
            "http://example.com",
            "HTTPS://example.com/a?b=c@d#e",
            "http://localhost:8080/x",
            "https://[::1]:3000/",
        ] {
            assert!(authority_end(url).is_some(), "{url}");
        }
        for url in [
            "example.com",
            "//example.com",
            "file:///etc/passwd",
            "javascript://alert(1)",
            "mailto:a@example.com",
            "https://",
            "https:///path",
            "https://good.com@evil.com/",
            "https://exa%6dple.com/",
            "https://exämple.com/",
            "https://example.com\\@evil.com",
            "https://example.com/a b",
            "https://example.com/\n",
            "https://example.com:port/",
            "https://example.com:70000/",
            "https://[nope]/",
            "-https://example.com",
        ] {
            assert_eq!(authority_end(url), None, "{url}");
        }
    }

    #[test]
    fn lists_markdown_web_links_outside_code_once() {
        let source = "[docs](https://example.com/a \"t\") [again](https://example.com/a)\n\
                      ![image](https://example.com/i.png) `[code](https://example.com/c)`\n\
                      ```\n[fenced](https://example.com/f)\n```\n\
                      [file](src/a.rs) [bad](javascript:alert(1)) \
                      [wiki](https://example.com/a_(b)) [](<http://example.com/e>)";
        let found = links(source, false);
        let titles: Vec<_> = found.iter().map(|link| link.title.as_str()).collect();
        assert_eq!(
            titles,
            [
                "docs · https://example.com/a",
                "wiki · https://example.com/a_(b)",
                "http://example.com/e"
            ]
        );
    }

    #[test]
    fn long_addresses_are_shortened_but_never_the_host() {
        let host = format!("https://{}.example.com", "a".repeat(100));
        let url = format!("{host}/path");
        let found = links(&format!("[x]({url})"), false);
        assert_eq!(found[0].title, format!("x · {host}…"));
        assert_eq!(found[0].url, url);
        let many: String = (0..50)
            .map(|n| format!("[l](https://example.com/{n}) "))
            .collect();
        assert_eq!(links(&many, false).len(), MAX_LINKS);
    }

    #[test]
    fn opening_reports_why_it_failed() -> Result<(), String> {
        let run = |opener: &str| -> Result<Result<(), String>, String> {
            launch(opener, "https://example.com/")?
                .recv_timeout(Duration::from_secs(5))
                .map_err(|error| error.to_string())
        };
        assert_eq!(run("true")?, Ok(()));
        assert!(run("false")?.is_err_and(|e| e.starts_with("false failed")));
        assert_eq!(
            run("/no/such/opener")?,
            Err("/no/such/opener is not installed".to_owned())
        );
        assert!(launch("true", "file:///etc/passwd").is_err());
        Ok(())
    }
}
