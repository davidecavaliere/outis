//! Drawing: the onboarding screen and the chat screen, plus the few visual
//! conventions they share.

pub mod chat;
pub mod onboarding;

use opentui::prelude::*;

use chrono::{Local, NaiveDate, TimeZone};

use crate::model::{Delivery, Dir, Message, Outcome};

/// A key hint for a footer or a border: the key in the accent color, what it
/// does muted, separated from the next hint by two spaces.
pub fn hints(theme: &Theme, pairs: &[(&str, &str)]) -> Content {
    let mut spans: Vec<Span<'static>> = vec![" ".into()];
    for (i, (key, what)) in pairs.iter().enumerate() {
        if i > 0 {
            spans.push("  ".into());
        }
        spans.push(key.to_string().fg(theme.accent));
        spans.push(format!(" {what}").fg(theme.muted));
    }
    spans.into()
}

/// The delivery mark at the end of a message line. The circle fills as the
/// message gets closer to the other person: hollow while sending, half in
/// their mailbox, full on their device, ringed once read. Only what deserves a
/// look is coloured.
pub fn delivery_mark(theme: &Theme, dir: Dir, delivery: &Delivery) -> Span<'static> {
    match (dir, delivery) {
        (Dir::Out, Delivery::Sending) => "○".fg(theme.muted),
        (Dir::Out, Delivery::Direct) => "●".fg(theme.success),
        (Dir::Out, Delivery::Read) => "◉".fg(theme.success),
        (Dir::Out, Delivery::Mailbox) => "◐".fg(theme.warning),
        (Dir::Out, Delivery::Failed { .. }) => "✗".fg(theme.error),
        (Dir::Out, Delivery::Unconfirmed) => "?".fg(theme.muted),
        // Ours, from another device: its fate is known there, not here.
        (Dir::Out, Delivery::Elsewhere) => "◇".fg(theme.muted),
        // Received: only a mailbox arrival is worth marking (it waited for you).
        (Dir::In, Delivery::Mailbox) => "◐".fg(theme.muted),
        (Dir::In, _) => " ".into(),
    }
}

/// The metadata line under a message, shown with details on:
///
/// ```text
/// sent 22:53:04 · ● direct 22:53:04 · read 22:53:20
/// sent 22:54:10 · ◐ mailbox 22:54:11 · delivered 22:58:02 · read 22:58:30
/// sent 22:54:10 · ◐ …ybL2Q mailbox 22:54:11 · ● …Kf9aZ direct 22:54:10
/// sent 22:53:01 · received 22:53:04 · via mailbox
/// sent 22:53:04 from …ybL2Q · received 22:53:05
/// ```
///
/// Seconds, because the gaps are the point; the date only when not `today`.
/// One device answering needs no name; several are told apart by the end of
/// their PeerId; each device's receipts then follow it after commas.
pub fn detail_line(theme: &Theme, message: &Message, today: NaiveDate) -> Content {
    let muted = |s: String| s.fg(theme.muted);
    let sep = || " · ".fg(theme.muted);
    let mut spans = vec![muted(format!("sent {}", stamp(message.at, today)))];
    match message.dir {
        Dir::In => {
            if let Some(received) = message.received_at {
                spans.push(sep());
                spans.push(muted(format!("received {}", stamp(received, today))));
            }
            let via = match message.delivery {
                Delivery::Mailbox => "via mailbox",
                _ => "direct",
            };
            spans.push(sep());
            spans.push(muted(via.to_owned()));
        }
        Dir::Out if message.delivery == Delivery::Elsewhere => {
            let device = message.from_device.as_deref().unwrap_or_default();
            spans[0] = muted(format!(
                "sent {} from …{}",
                stamp(message.at, today),
                &device[device.len().saturating_sub(5)..]
            ));
            if let Some(received) = message.received_at {
                spans.push(sep());
                spans.push(muted(format!("received {}", stamp(received, today))));
            }
        }
        Dir::Out if message.devices.is_empty() => {
            spans.push(sep());
            spans.push(muted(
                match message.delivery {
                    Delivery::Unconfirmed => "no outcome recorded",
                    _ => "waiting for a device",
                }
                .to_owned(),
            ));
        }
        Dir::Out => {
            let named = message.devices.len() > 1;
            for d in &message.devices {
                let (mark, what) = match (&d.outcome, &d.device) {
                    (Outcome::Direct, _) => ("●".fg(theme.success), "direct"),
                    (Outcome::Mailbox, _) => ("◐".fg(theme.warning), "mailbox"),
                    (Outcome::Failed { .. }, None) => ("✗".fg(theme.error), "no devices"),
                    (Outcome::Failed { .. }, Some(_)) => ("✗".fg(theme.error), "failed"),
                };
                let device = match (&d.device, named) {
                    (Some(peer), true) => format!(" …{}", &peer[peer.len().saturating_sub(5)..]),
                    _ => String::new(),
                };
                spans.push(sep());
                spans.push(mark);
                spans.push(muted(format!("{device} {what} {}", stamp(d.at, today))));
                let join = if named { ", " } else { " · " };
                for (label, at) in [("delivered", d.delivered_at), ("read", d.read_at)] {
                    if let Some(at) = at {
                        spans.push(muted(format!("{join}{label} {}", stamp(at, today))));
                    }
                }
            }
        }
    }
    spans.into()
}

fn stamp(at: u64, today: NaiveDate) -> String {
    match Local.timestamp_opt(at as i64, 0).single() {
        Some(t) if t.date_naive() == today => t.format("%H:%M:%S").to_string(),
        Some(t) => t.format("%-d %b %H:%M:%S").to_string(),
        None => at.to_string(),
    }
}

/// The legend for [`delivery_mark`], for the footer.
pub fn delivery_legend(theme: &Theme) -> Content {
    vec![
        " ".into(),
        "○".fg(theme.muted),
        " sending ".fg(theme.muted),
        "◐".fg(theme.warning),
        " mailbox ".fg(theme.muted),
        "●".fg(theme.success),
        " delivered ".fg(theme.muted),
        "◉".fg(theme.success),
        " read ".fg(theme.muted),
        "✗".fg(theme.error),
        " failed ".fg(theme.muted),
        "◇".fg(theme.muted),
        " copy".fg(theme.muted),
    ]
    .into()
}

/// `relay.outis.outis.localhost:8104` from a relay multiaddr, for the header.
pub fn relay_label(relay: &libp2p::Multiaddr) -> String {
    use libp2p::multiaddr::Protocol;
    let mut host = None;
    let mut port = None;
    for protocol in relay.iter() {
        match protocol {
            Protocol::Dns(h) | Protocol::Dns4(h) | Protocol::Dns6(h) | Protocol::Dnsaddr(h) => {
                host = Some(h.to_string())
            }
            Protocol::Ip4(ip) => host = Some(ip.to_string()),
            Protocol::Ip6(ip) => host = Some(ip.to_string()),
            Protocol::Tcp(p) | Protocol::Udp(p) => port = Some(p),
            _ => {}
        }
    }
    match (host, port) {
        (Some(h), Some(p)) => format!("{h}:{p}"),
        (Some(h), None) => h,
        _ => relay.to_string(),
    }
}

/// The app's options, shared by `main` and the headless tests.
///
/// The terminal's own palette, as lazygit and htop do: outis looks like the
/// rest of the user's terminal rather than bringing a scheme of its own. Tab
/// is ours (contacts ↔ composer), not a walk through every widget.
pub fn app_options() -> AppOptions {
    AppOptions {
        tab_focus: false,
        capture_stderr: true,
        ..AppOptions::default().with_theme(Theme::terminal())
    }
    .with_title("outis")
}

#[cfg(test)]
mod tests;
