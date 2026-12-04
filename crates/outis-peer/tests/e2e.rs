//! End to end: a real relay and real peers over loopback TCP, in-process.
//!
//! Each test drives peers through the same `Handle` a frontend uses and
//! asserts on the `Event`s they emit — the observable contract, not the
//! internals.

use std::path::Path;
use std::time::Duration;

use alloy_signer::SignerSync;
use alloy_signer_local::PrivateKeySigner;
use libp2p::identity::Keypair;
use outis_core::{Address, Bytes, Delegation, DelegationRequest, StaticSecret};
use outis_peer::{Config, Event, Handle, Via};
use outis_relay::Relay;

const TIMEOUT: Duration = Duration::from_secs(15);

/// A device's keys and delegation, kept so the same device can go offline
/// and come back.
#[derive(Clone)]
struct Device {
    keypair: Keypair,
    secret: StaticSecret,
    delegation: Delegation,
}

impl Device {
    fn of(wallet: &PrivateKeySigner) -> Self {
        let keypair = Keypair::generate_ed25519();
        let secret = outis_core::generate_encryption_secret();
        let request = DelegationRequest::new(
            wallet.address(),
            keypair.public().to_peer_id(),
            x25519_dalek::PublicKey::from(&secret).to_bytes(),
        );
        let signature = wallet.sign_message_sync(request.message().as_bytes()).unwrap();
        let delegation = request.complete(Bytes::from(signature.as_bytes().to_vec())).unwrap();
        Self { keypair, secret, delegation }
    }

    /// Starts the device against `relay` and waits until others can reach it.
    async fn online(&self, relay: &Relay) -> Handle {
        let mut config = Config::new(
            self.keypair.clone(),
            self.secret.clone(),
            self.delegation.clone(),
            relay.addrs()[0].clone(),
        );
        config.listen = vec!["/ip4/127.0.0.1/tcp/0".parse().unwrap()];
        config.mailbox_poll = Duration::from_millis(300);
        let mut handle = outis_peer::spawn(config).unwrap();
        expect(&mut handle, |e| matches!(e, Event::Reachable)).await;
        handle
    }

    fn peer_id(&self) -> libp2p::PeerId {
        self.keypair.public().to_peer_id()
    }
}



async fn relay(dir: &Path, keypair: Keypair) -> Relay {
    outis_relay::spawn(outis_relay::Config {
        keypair,
        listen: vec!["/ip4/127.0.0.1/tcp/0".parse().unwrap()],
        external: Vec::new(),
        data_dir: dir.to_owned(),
    })
    .await
    .unwrap()
}

/// Waits for the first event matching `predicate`, skipping others.
async fn expect(handle: &mut Handle, predicate: impl Fn(&Event) -> bool) -> Event {
    tokio::time::timeout(TIMEOUT, async {
        loop {
            let event = handle.next_event().await.expect("peer stopped");
            if predicate(&event) {
                return event;
            }
        }
    })
    .await
    .expect("timed out waiting for event")
}

/// Every event emitted during `window`.
async fn drain(handle: &mut Handle, window: Duration) -> Vec<Event> {
    let mut events = Vec::new();
    let _ = tokio::time::timeout(window, async {
        while let Some(event) = handle.next_event().await {
            events.push(event);
        }
    })
    .await;
    events
}

fn received(handle_events: &[Event]) -> Vec<&Event> {
    handle_events.iter().filter(|e| matches!(e, Event::Received { .. })).collect()
}

fn address(wallet: &PrivateKeySigner) -> Address {
    wallet.address()
}

#[tokio::test]
async fn delivers_directly_when_both_are_online() {
    let dir = tempfile::tempdir().unwrap();
    let relay = relay(dir.path(), Keypair::generate_ed25519()).await;
    let (alice_wallet, bob_wallet) = (PrivateKeySigner::random(), PrivateKeySigner::random());
    let mut alice = Device::of(&alice_wallet).online(&relay).await;
    let bob_device = Device::of(&bob_wallet);
    let mut bob = bob_device.online(&relay).await;

    alice.send(address(&bob_wallet), "hello nobody");

    let sent = expect(&mut alice, |e| matches!(e, Event::Sent { .. })).await;
    assert_eq!(
        sent,
        Event::Sent { to: address(&bob_wallet), device: bob_device.peer_id(), via: Via::Direct }
    );
    match expect(&mut bob, |e| matches!(e, Event::Received { .. })).await {
        Event::Received { from, text, via, .. } => {
            assert_eq!(from, address(&alice_wallet));
            assert_eq!(text, "hello nobody");
            assert_eq!(via, Via::Direct);
        }
        _ => unreachable!(),
    }
}

#[tokio::test]
async fn offline_recipient_gets_mail_exactly_once_when_back() {
    let dir = tempfile::tempdir().unwrap();
    let relay = relay(dir.path(), Keypair::generate_ed25519()).await;
    let (alice_wallet, bob_wallet) = (PrivateKeySigner::random(), PrivateKeySigner::random());
    let bob_device = Device::of(&bob_wallet);

    // Bob has been online once, so the relay knows where he receives.
    bob_device.online(&relay).await.shutdown();

    let mut alice = Device::of(&alice_wallet).online(&relay).await;
    alice.send(address(&bob_wallet), "written while you were away");
    let sent = expect(&mut alice, |e| matches!(e, Event::Sent { .. } | Event::Undeliverable { .. })).await;
    assert_eq!(
        sent,
        Event::Sent { to: address(&bob_wallet), device: bob_device.peer_id(), via: Via::Mailbox }
    );

    let mut bob = bob_device.online(&relay).await;
    // Several 300ms polls: a duplicate would surface here.
    let events = drain(&mut bob, Duration::from_secs(2)).await;
    let mail = received(&events);
    assert_eq!(mail.len(), 1, "expected exactly one delivery, got {events:?}");
    match mail[0] {
        Event::Received { from, text, via, .. } => {
            assert_eq!(*from, address(&alice_wallet));
            assert_eq!(text, "written while you were away");
            assert_eq!(*via, Via::Mailbox);
        }
        _ => unreachable!(),
    }
}

#[tokio::test]
async fn relay_stores_only_ciphertext() {
    let dir = tempfile::tempdir().unwrap();
    let relay = relay(dir.path(), Keypair::generate_ed25519()).await;
    let bob_wallet = PrivateKeySigner::random();
    Device::of(&bob_wallet).online(&relay).await.shutdown();

    let mut alice = Device::of(&PrivateKeySigner::random()).online(&relay).await;
    alice.send(address(&bob_wallet), "the secret is 4242");
    expect(&mut alice, |e| matches!(e, Event::Sent { via: Via::Mailbox, .. })).await;

    let mut files = 0;
    for entry in walk(&dir.path().join("mailbox")) {
        files += 1;
        let bytes = std::fs::read(&entry).unwrap();
        assert!(
            !String::from_utf8_lossy(&bytes).contains("4242"),
            "plaintext on the relay in {}",
            entry.display()
        );
    }
    assert_eq!(files, 1);
}

#[tokio::test]
async fn mail_survives_a_relay_restart() {
    let dir = tempfile::tempdir().unwrap();
    let relay_key = Keypair::generate_ed25519();
    let first = relay(dir.path(), relay_key.clone()).await;
    let (alice_wallet, bob_wallet) = (PrivateKeySigner::random(), PrivateKeySigner::random());
    let bob_device = Device::of(&bob_wallet);
    bob_device.online(&first).await.shutdown();

    let mut alice = Device::of(&alice_wallet).online(&first).await;
    alice.send(address(&bob_wallet), "still here?");
    expect(&mut alice, |e| matches!(e, Event::Sent { via: Via::Mailbox, .. })).await;
    alice.shutdown();
    first.shutdown();

    let second = relay(dir.path(), relay_key).await;
    let mut bob = bob_device.online(&second).await;
    match expect(&mut bob, |e| matches!(e, Event::Received { .. })).await {
        Event::Received { text, via, .. } => {
            assert_eq!(text, "still here?");
            assert_eq!(via, Via::Mailbox);
        }
        _ => unreachable!(),
    }
}

#[tokio::test]
async fn every_device_of_an_address_receives() {
    let dir = tempfile::tempdir().unwrap();
    let relay = relay(dir.path(), Keypair::generate_ed25519()).await;
    let (alice_wallet, bob_wallet) = (PrivateKeySigner::random(), PrivateKeySigner::random());
    let mut laptop = Device::of(&alice_wallet).online(&relay).await;
    let mut phone = Device::of(&alice_wallet).online(&relay).await;
    let mut bob = Device::of(&bob_wallet).online(&relay).await;

    bob.send(address(&alice_wallet), "to all of you");

    for device in [&mut laptop, &mut phone] {
        match expect(device, |e| matches!(e, Event::Received { .. })).await {
            Event::Received { from, text, .. } => {
                assert_eq!(from, address(&bob_wallet));
                assert_eq!(text, "to all of you");
            }
            _ => unreachable!(),
        }
    }
    let first = expect(&mut bob, |e| matches!(e, Event::Sent { .. })).await;
    let second = expect(&mut bob, |e| matches!(e, Event::Sent { .. })).await;
    assert_ne!(first, second, "both devices should be acked separately");
}

#[tokio::test]
async fn unknown_address_has_no_devices() {
    let dir = tempfile::tempdir().unwrap();
    let relay = relay(dir.path(), Keypair::generate_ed25519()).await;
    let mut alice = Device::of(&PrivateKeySigner::random()).online(&relay).await;
    let nobody = address(&PrivateKeySigner::random());

    alice.send(nobody, "anyone there?");
    assert_eq!(
        expect(&mut alice, |e| matches!(e, Event::NoDevices { .. })).await,
        Event::NoDevices { to: nobody }
    );
}

#[tokio::test]
async fn refuses_to_start_with_a_delegation_for_another_device() {
    let dir = tempfile::tempdir().unwrap();
    let relay = relay(dir.path(), Keypair::generate_ed25519()).await;
    let wallet = PrivateKeySigner::random();
    let mut device = Device::of(&wallet);
    device.delegation = Device::of(&wallet).delegation;

    let config = Config::new(device.keypair, device.secret, device.delegation, relay.addrs()[0].clone());
    assert!(outis_peer::spawn(config).is_err());
}

fn walk(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            out.extend(walk(&path));
        } else {
            out.push(path);
        }
    }
    out
}
