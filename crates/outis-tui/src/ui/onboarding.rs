//! First run: bind this device to a wallet.
//!
//! The same three steps as `outis-peer delegate`, on one screen: the address,
//! the exact message for the wallet to sign (copied to the clipboard as soon
//! as it exists), and the signature pasted back. `DelegationRequest` builds
//! and verifies; this only collects. A pending request survives a restart, so
//! closing the app to go find the wallet loses nothing.

use std::cell::RefCell;
use std::rc::Rc;

use anyhow::{Context, Result};
use libp2p::PeerId;
use opentui::prelude::*;
use outis_core::{Address, Bytes, Delegation, DelegationRequest, Profile};

use crate::model::short_address;

pub struct Device {
    pub profile: Rc<Profile>,
    pub peer_id: PeerId,
    pub encryption_key: [u8; 32],
}

/// Called once the delegation is stored. It replaces the screen (clearing
/// the root) on success; on error the screen stays and shows it.
pub type OnLinked = Rc<dyn Fn(&mut Cx<'_>, Delegation) -> Result<()>>;

struct Screen {
    device: Device,
    request: RefCell<Option<DelegationRequest>>,
    address: Input,
    address_label: Text,
    message_label: Text,
    message: Text,
    message_box: View,
    signature_label: Text,
    signature: Input,
    status: Text,
    panel: View,
    theme: Theme,
}

pub fn mount(app: &App, device: Device, on_linked: OnLinked) -> Result<()> {
    let theme = app.theme();
    let pending = device.profile.pending_request()?;

    let header = View::new(app)
        .row()
        .height(1)
        .child(&Text::new(app, " outis ").fg(theme.accent).bold())
        .child(
            &Text::new(app, format!("device {}", device.peer_id))
                .fg(theme.muted)
                .truncate(true)
                .grow(1.0),
        );

    let intro = Text::new(
        app,
        "Outis has no accounts. Your wallet signs once to vouch for this device; \
         it never signs again, and never sees a message.",
    )
    .fg(theme.muted);
    let address_label = Text::new(app, "");
    let address = Input::new(app)
        .placeholder("0x… the wallet this device will act for")
        .margin_edge(Edge::Left, 3);
    let message_label = Text::new(app, "");
    let message = Text::new(app, "").selectable(true);
    let message_box = View::new(app)
        .border(BorderStyle::Single)
        .border_sides(Sides::LEFT)
        .border_color(theme.border)
        .padding_edge(Edge::Left, 1)
        .margin_edge(Edge::Left, 3)
        .child(&message);
    let signature_label = Text::new(app, "");
    let signature = Input::new(app).placeholder("0x… 65-byte signature").margin_edge(Edge::Left, 3);
    let status = Text::new(app, "");

    let panel = View::new(app)
        .border(BorderStyle::Rounded)
        .border_color(theme.border)
        .title(" Link this device to your wallet ")
        .bottom_title(" enter next · ctrl+y copy message · esc back · ctrl+q quit ")
        .padding_x(1)
        .width(96)
        .max_width(Length::percent(100.0))
        .child(&intro)
        .child(&Text::new(app, ""))
        .child(&address_label)
        .child(&address)
        .child(&Text::new(app, ""))
        .child(&message_label)
        .child(&message_box)
        .child(&Text::new(app, ""))
        .child(&signature_label)
        .child(&signature)
        .child(&Text::new(app, ""))
        .child(&status);

    app.root().add(&header).add(
        &View::new(app).grow(1.0).justify(Justify::Center).align_items(Align::Center).child(&panel),
    );

    let screen = Rc::new(Screen {
        device,
        request: RefCell::new(None),
        address,
        address_label,
        message_label,
        message,
        message_box,
        signature_label,
        signature,
        status,
        panel,
        theme,
    });

    match pending {
        Some(request) => {
            screen.address.set_value(request.address.to_string());
            screen.show_request(app, request, false);
        }
        None => screen.ask_address(),
    }

    let quit = app.on_key_capture(|cx, key| {
        if key.matches("ctrl+q") {
            cx.stop_propagation();
            cx.quit();
        }
    });

    screen.address.on_submit({
        let screen = screen.clone();
        move |cx, value| match value.trim().parse::<Address>() {
            Ok(address) => {
                let request = DelegationRequest::new(
                    address,
                    screen.device.peer_id,
                    screen.device.encryption_key,
                );
                if let Err(error) = screen.device.profile.save_pending_request(&request) {
                    return screen.error(format!("cannot save the request: {error:#}"));
                }
                screen.show_request(cx.app(), request, true);
            }
            Err(_) => screen.error("not a wallet address: expected 0x and 40 hex digits"),
        }
    });

    screen.signature.on_submit({
        let screen = screen.clone();
        move |cx, value| {
            let Some(request) = screen.request.borrow().clone() else { return };
            match link(&screen.device.profile, request, value) {
                // The next screen replaces this one, input included: build it
                // after this handler returns, not from inside it.
                Ok(delegation) => {
                    let (screen, on_linked) = (screen.clone(), on_linked.clone());
                    cx.app().defer(move |cx| match on_linked(cx, delegation) {
                        Ok(()) => {
                            cx.app().remove_handler(quit);
                        }
                        Err(error) => screen.error(format!("linked, but cannot start: {error:#}")),
                    });
                }
                Err(error) => screen.error(format!("{error:#}")),
            }
        }
    });

    for input in [&screen.address, &screen.signature] {
        input.on_key({
            let screen = screen.clone();
            move |cx, key| {
                if key.matches("ctrl+y") {
                    cx.stop_propagation();
                    screen.copy(cx.app());
                } else if key.matches("escape") && screen.request.borrow().is_some() {
                    cx.stop_propagation();
                    screen.ask_address();
                }
            }
        });
    }
    Ok(())
}

/// Verifies the pasted signature against the pending request and stores the
/// delegation; the pending request is removed by `save_delegation`.
fn link(profile: &Profile, request: DelegationRequest, signature: &str) -> Result<Delegation> {
    let signature: Bytes = signature.trim().parse().context("not a hex signature")?;
    let address = request.address;
    let delegation = request
        .complete(signature)
        .with_context(|| format!("that signature is not {address}'s over this message"))?;
    profile.save_delegation(&delegation).context("cannot save the delegation")?;
    Ok(delegation)
}

impl Screen {
    fn step(&self, label: &Text, n: &str, title: &str, state: Step) {
        let theme = &self.theme;
        let (mark, title_style) = match state {
            Step::Done => ("✓".fg(theme.success), title.to_owned().fg(theme.muted)),
            Step::Active => (n.fg(theme.accent).bold(), title.to_owned().bold()),
            Step::Waiting => (n.fg(theme.muted), title.to_owned().fg(theme.muted)),
        };
        label.set_text(vec![mark, "  ".into(), title_style]);
    }

    fn ask_address(&self) {
        *self.request.borrow_mut() = None;
        self.step(&self.address_label, "1", "Wallet address", Step::Active);
        self.step(
            &self.message_label,
            "2",
            "Sign this message with personal_sign (EIP-191)",
            Step::Waiting,
        );
        self.step(&self.signature_label, "3", "Paste the signature", Step::Waiting);
        self.message.set_text("appears once the address is in".fg(self.theme.muted));
        self.message_box.border_color(self.theme.border);
        self.signature.set_value("");
        self.status.set_text("");
        self.address.focus();
    }

    fn show_request(&self, app: &App, request: DelegationRequest, fresh: bool) {
        self.step(
            &self.address_label,
            "1",
            &format!("Wallet address  {}", short_address(&request.address)),
            Step::Done,
        );
        self.step(
            &self.message_label,
            "2",
            "Sign this message with personal_sign (EIP-191)",
            Step::Active,
        );
        self.step(&self.signature_label, "3", "Paste the signature", Step::Active);
        self.message.set_text(request.message());
        self.message_box.border_color(self.theme.accent);
        *self.request.borrow_mut() = Some(request);
        if fresh {
            self.copy(app);
        } else {
            self.status.set_text(vec![
                "Resumed the request from last time. ".fg(self.theme.muted),
                "ctrl+y".fg(self.theme.accent),
                " copies the message again, ".fg(self.theme.muted),
                "esc".fg(self.theme.accent),
                " starts over.".fg(self.theme.muted),
            ]);
        }
        self.signature.focus();
        self.panel.border_color(self.theme.border);
    }

    fn copy(&self, app: &App) {
        let Some(message) = self.request.borrow().as_ref().map(DelegationRequest::message) else {
            return;
        };
        let copied = app.copy_to_clipboard(&message);
        self.status.set_text(if copied {
            vec![
                "✓ ".fg(self.theme.success),
                "Message copied. Sign it in any EIP-191 wallet (MetaMask, Rabby, Frame, "
                    .fg(self.theme.muted),
                "cast wallet sign".fg(self.theme.foreground),
                ") and paste the signature.".fg(self.theme.muted),
            ]
        } else {
            vec![
                "Could not reach the clipboard: select the message with the mouse to copy it."
                    .fg(self.theme.warning),
            ]
        });
    }

    fn error(&self, text: impl Into<String>) {
        self.status.set_text(vec!["✗ ".fg(self.theme.error), text.into().fg(self.theme.error)]);
    }
}

#[derive(Clone, Copy)]
enum Step {
    Done,
    Active,
    Waiting,
}
