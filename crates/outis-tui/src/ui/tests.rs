//! Headless layout and interaction tests: the screens that matter, drawn by
//! the real renderer into a virtual terminal.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::OnceLock;

use chrono::TimeZone;

use alloy_signer::SignerSync;
use alloy_signer_local::PrivateKeySigner;
use libp2p::PeerId;
use opentui::testing::TestApp;
use outis_core::{Address, Profile};
use outis_peer::{Event, MessageId, ReceiptKind, Via};

use super::app_options;
use super::chat::Chat;
use super::onboarding::{self, Device};
use crate::model::{Model, Seen, now_secs, wire};
use crate::store::Store;

const W: u16 = 140;
const H: u16 = 30;

fn bob() -> Address {
    "0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266".parse().unwrap()
}

fn me() -> Address {
    "0x70997970C51812dc3A010C7d01b50e0d17dc79C8".parse().unwrap()
}

/// One `XDG_DATA_HOME` for the whole test binary, set before any test opens
/// a profile; each test then uses its own profile name.
fn data_home() -> &'static std::path::Path {
    static DIR: OnceLock<tempfile::TempDir> = OnceLock::new();
    DIR.get_or_init(|| {
        let dir = tempfile::tempdir().unwrap();
        // SAFETY: runs once, inside the OnceLock, before any profile is
        // opened; nothing else in this binary reads XDG_DATA_HOME.
        unsafe { std::env::set_var("XDG_DATA_HOME", dir.path()) };
        dir
    })
    .path()
}

struct Harness {
    app: TestApp,
    model: Rc<RefCell<Model>>,
    chat: Rc<Chat>,
    /// What was handed to the engine, with the id it answered.
    sent: Rc<RefCell<Vec<(Address, String, MessageId)>>>,
    receipts: Rc<RefCell<Vec<Seen>>>,
    _dir: tempfile::TempDir,
}

impl Harness {
    fn new(setup: impl FnOnce(&mut Model)) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut model = Model::load(me(), Store::new(dir.path()).unwrap()).unwrap();
        setup(&mut model);
        let model = Rc::new(RefCell::new(model));
        let app = TestApp::with_options(W, H, app_options());
        let sent = Rc::new(RefCell::new(Vec::new()));
        let receipts = Rc::new(RefCell::new(Vec::new()));
        let chat = Chat::mount(
            &app,
            model.clone(),
            Rc::new({
                let sent = sent.clone();
                move |to, text| {
                    let id = wire(sent.borrow().len() as u8 + 1);
                    sent.borrow_mut().push((to, text, id.clone()));
                    id
                }
            }),
            Rc::new({
                let receipts = receipts.clone();
                move |seen| receipts.borrow_mut().push(seen)
            }),
            "relay.test:8104".into(),
        );
        Self { app, model, chat, sent, receipts, _dir: dir }
    }

    fn event(&self, event: Event) {
        let changes = self.model.borrow_mut().on_event(event);
        self.chat.apply(changes);
    }

    fn screen(&self) -> String {
        self.app.render().text()
    }

    /// The rendered line containing `needle`.
    fn line(&self, needle: &str) -> String {
        let screen = self.screen();
        screen
            .lines()
            .find(|l| l.contains(needle))
            .unwrap_or_else(|| panic!("no line with {needle:?} in\n{screen}"))
            .to_owned()
    }
}

#[test]
fn empty_state_points_at_the_first_steps() {
    let h = Harness::new(|_| {});
    let screen = h.screen();
    assert!(screen.contains("no contacts yet"), "{screen}");
    assert!(screen.contains("No conversations yet."), "{screen}");
    assert!(screen.contains(&me().to_string()), "own address offered for sharing\n{screen}");
    assert!(screen.contains("◌ connecting"), "{screen}");
    assert!(screen.contains("ctrl+n new") && screen.contains("f1 help"), "footer hints\n{screen}");
}

#[test]
fn conversation_shows_each_delivery_state() {
    let device = PeerId::random();
    let h = Harness::new(|m| m.add_contact(bob(), Some("bob".into())).unwrap());
    h.event(Event::Reachable);

    for text in ["went direct", "left in mailbox", "bounced", "still going", "read it"] {
        h.app.type_text(text);
        h.app.press("enter");
    }
    assert_eq!(h.sent.borrow().len(), 5);
    assert_eq!((h.sent.borrow()[0].0, h.sent.borrow()[0].1.as_str()), (bob(), "went direct"));

    // Answers out of send order: each lands on its own message by id.
    let now = now_secs();
    h.event(Event::Undeliverable {
        id: wire(3),
        to: bob(),
        device,
        reason: "relay refused".into(),
        at: now,
    });
    h.event(Event::Sent { id: wire(2), to: bob(), device, via: Via::Mailbox, at: now });
    h.event(Event::Sent { id: wire(1), to: bob(), device, via: Via::Direct, at: now });
    h.event(Event::Sent { id: wire(5), to: bob(), device, via: Via::Mailbox, at: now });
    h.event(Event::Receipt {
        id: wire(5),
        from: bob(),
        device,
        kind: ReceiptKind::Delivered,
        at: now,
    });
    h.event(Event::Receipt { id: wire(5), from: bob(), device, kind: ReceiptKind::Read, at: now });
    h.event(Event::Received {
        id: wire(42),
        from: bob(),
        device,
        text: "echo: went direct".into(),
        sent_at: now,
        received_at: now,
        via: Via::Mailbox,
    });

    let screen = h.screen();
    println!("{screen}");
    assert_eq!(mark(&h, "went direct"), '●', "{screen}");
    assert_eq!(mark(&h, "left in mailbox"), '◐', "{screen}");
    assert_eq!(mark(&h, "bounced"), '✗', "{screen}");
    assert_eq!(mark(&h, "still going"), '○', "{screen}");
    assert_eq!(mark(&h, "read it"), '◉', "{screen}");
    assert!(screen.contains("not delivered: relay refused"), "{screen}");
    assert!(h.line("echo: went direct").contains(" bob │ echo"), "{screen}");
    assert!(h.line(" bob · 0xf39F").contains("Contacts"), "title names the contact\n{screen}");
    assert!(!screen.contains("sent "), "details are off by default\n{screen}");
    assert_eq!(
        *h.receipts.borrow(),
        vec![Seen { from: bob(), device, id: wire(42) }],
        "shown, so receipted"
    );

    h.app.press("alt+i");
    let screen = h.screen();
    println!("{screen}");
    let t = chrono::Local.timestamp_opt(now as i64, 0).unwrap().format("%H:%M:%S").to_string();
    assert!(screen.contains(&format!("sent {t} · ● direct {t}")), "{screen}");
    assert!(screen.contains(&format!("sent {t} · ◐ mailbox {t}")), "{screen}");
    assert!(screen.contains(&format!("◐ mailbox {t} · delivered {t} · read {t}")), "{screen}");
    assert!(screen.contains("sent ") && screen.contains("waiting for a device"), "{screen}");
    assert!(screen.contains(&format!("sent {t} · received {t} · via mailbox")), "{screen}");
    h.app.press("alt+i");
    assert!(!h.screen().contains("waiting for a device"));
}

#[test]
fn offline_banner_appears_and_clears() {
    let h = Harness::new(|m| m.add_contact(bob(), None).unwrap());
    h.event(Event::Reachable);
    assert!(!h.screen().contains("lost the relay"));
    assert!(h.screen().contains("● online"));

    h.event(Event::Offline);
    let screen = h.screen();
    println!("{screen}");
    assert!(screen.contains("lost the relay, reconnecting"), "{screen}");
    assert!(screen.contains("◌ reconnecting"), "{screen}");

    h.event(Event::Reachable);
    assert!(!h.screen().contains("lost the relay"));
}

#[test]
fn new_conversation_rename_and_switch_from_the_keyboard() {
    let h = Harness::new(|m| m.add_contact(Address::repeat_byte(7), Some("carol".into())).unwrap());

    h.app.press("ctrl+n");
    assert!(h.screen().contains("new conversation"));
    h.app.type_text("not-an-address");
    h.app.press("enter");
    assert!(h.screen().contains("not a wallet address"), "{}", h.screen());
    h.app.press("ctrl+u");
    h.app.type_text(&format!("{} bob", bob()));
    h.app.press("enter");
    assert!(h.screen().contains(&format!(" bob · {} ", bob())), "{}", h.screen());

    h.app.press("ctrl+r");
    h.app.press("ctrl+u");
    h.app.type_text("Bobby");
    h.app.press("enter");
    assert!(h.screen().contains("Bobby · 0xf39F"), "{}", h.screen());

    h.app.press("alt+down");
    assert!(contact_row(&h, "carol").contains('▌'), "selection moved to carol");
    h.app.press("alt+up");
    assert!(contact_row(&h, "Bobby").contains('▌'));

    h.app.press("tab");
    h.app.press("j");
    assert!(contact_row(&h, "carol").contains('▌'), "j moves in the list");

    h.app.press("f1");
    assert!(h.screen().contains("in their mailbox on the relay"), "help lists the delivery marks");
    h.app.press("escape");
    assert!(!h.screen().contains("in their mailbox on the relay"));

    let reloaded = Model::load(me(), Store::new(h._dir.path()).unwrap()).unwrap();
    assert_eq!(reloaded.conversation(&bob()).unwrap().contact.nickname.as_deref(), Some("Bobby"));
}

#[test]
fn onboarding_links_the_device_with_a_wallet_signature() {
    data_home();
    let profile = Rc::new(Profile::open("onboarding-test").unwrap());
    let keypair = profile.keypair().unwrap();
    let secret = profile.encryption_secret().unwrap();
    let wallet = PrivateKeySigner::random();

    let app = TestApp::with_options(W, 34, app_options());
    let linked = Rc::new(Cell::new(None));
    onboarding::mount(
        &app,
        Device {
            profile: profile.clone(),
            peer_id: keypair.public().to_peer_id(),
            encryption_key: x25519_dalek::PublicKey::from(&secret).to_bytes(),
        },
        Rc::new({
            let linked = linked.clone();
            move |_cx, delegation| {
                linked.set(Some(delegation.address()));
                Ok(())
            }
        }),
    )
    .unwrap();

    let screen = app.render().text();
    assert!(screen.contains("Link this device to your wallet"), "{screen}");
    assert!(screen.contains("appears once the address is in"), "{screen}");

    app.type_text("0x123");
    app.press("enter");
    assert!(app.render().text().contains("not a wallet address"));

    app.press("ctrl+u");
    app.type_text(&wallet.address().to_string());
    app.press("enter");
    let screen = app.render().text();
    println!("{screen}");
    assert!(screen.contains("Outis device delegation"), "{screen}");
    let request = profile.pending_request().unwrap().expect("pending request saved");
    assert_eq!(request.address, wallet.address());

    // A signature by some other wallet is refused and nothing is stored.
    let stranger =
        PrivateKeySigner::random().sign_message_sync(request.message().as_bytes()).unwrap();
    app.paste(&format!("0x{}", alloy_primitives_hex(&stranger.as_bytes())));
    app.press("enter");
    assert!(app.render().text().contains("is not"), "{}", app.render().text());
    assert!(profile.delegation().unwrap().is_none());

    app.press("ctrl+u");
    let signature = wallet.sign_message_sync(request.message().as_bytes()).unwrap();
    app.paste(&format!("0x{}", alloy_primitives_hex(&signature.as_bytes())));
    app.press("enter");
    assert_eq!(linked.get(), Some(wallet.address()));
    assert_eq!(profile.delegation().unwrap().unwrap().address(), wallet.address());
    assert!(profile.pending_request().unwrap().is_none());
}

fn alloy_primitives_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The delivery mark of the message line containing `needle`: the last
/// non-blank cell before the panel's right border.
fn mark(h: &Harness, needle: &str) -> char {
    let line = h.line(needle);
    line.trim_end().trim_end_matches('│').trim_end().chars().last().unwrap()
}

/// The contacts-list cell (left panel only) that names `name`.
fn contact_row(h: &Harness, name: &str) -> String {
    let screen = h.screen();
    screen
        .lines()
        .skip(2)
        .map(|l| l.chars().take(28).collect::<String>())
        .find(|l| l.contains(name))
        .unwrap_or_else(|| panic!("{name:?} not in the contacts list\n{screen}"))
}

#[test]
fn a_copy_from_another_device_shows_as_ours_in_its_place() {
    let device = PeerId::random();
    let h = Harness::new(|m| m.add_contact(bob(), Some("bob".into())).unwrap());
    let now = now_secs();
    h.app.type_text("typed here");
    h.app.press("enter");
    // Sent on the laptop a minute earlier, its copy arriving only now.
    h.event(Event::SentElsewhere {
        id: wire(77),
        to: bob(),
        device,
        text: "typed on the laptop".into(),
        sent_at: now - 60,
        received_at: now,
    });

    let screen = h.screen();
    println!("{screen}");
    assert!(h.line("typed on the laptop").contains(" you │ typed on the laptop"), "{screen}");
    assert_eq!(mark(&h, "typed on the laptop"), '◇', "{screen}");
    let (laptop, here) =
        (screen.find("typed on the laptop").unwrap(), screen.find("typed here").unwrap());
    assert!(laptop < here, "in sent order\n{screen}");
    assert!(h.receipts.borrow().is_empty(), "no read receipts for our own messages");

    h.app.press("alt+i");
    let peer = device.to_string();
    let screen = h.screen();
    let t =
        |at: u64| chrono::Local.timestamp_opt(at as i64, 0).unwrap().format("%H:%M:%S").to_string();
    let detail =
        format!("sent {} from …{} · received {}", t(now - 60), &peer[peer.len() - 5..], t(now));
    assert!(screen.contains(&detail), "{detail}\n{screen}");
}
