//! The Outis peer engine in a web page.
//!
//! A [`Device`] is this browser's identity: its libp2p and encryption keys,
//! made on first use and kept in `localStorage` under `outis/<profile>/`,
//! and the wallet delegation once a wallet signed one. [`Device::start`]
//! runs the engine and hands every event to a JavaScript callback as a plain
//! object; [`Peer`] sends.
//!
//! Only the keys a page needs to act stay here, as they do on disk for the
//! TUI: anyone who can run script on the page's origin can read them.

#![cfg(target_arch = "wasm32")]

use std::str::FromStr;

use alloy_primitives::Bytes;
use anyhow::{Context, Result, anyhow};
use libp2p::identity::Keypair;
use libp2p::{Multiaddr, PeerId};
use outis_core::{Address, Delegation, DelegationRequest, RatchetStore, StaticSecret};
use outis_peer::{Config, Event, MessageId, ReceiptKind, RelayConfig, Via};
use serde_json::{Value, json};
use wasm_bindgen::prelude::*;

#[wasm_bindgen(start)]
fn init() {
    console_error_panic_hook::set_once();
    tracing_wasm::set_as_global_default();
}

/// One profile's slice of `localStorage`.
#[derive(Clone)]
struct Storage {
    prefix: String,
}

impl Storage {
    fn new(profile: &str) -> Self {
        Self { prefix: format!("outis/{profile}/") }
    }

    fn local() -> Result<web_sys::Storage> {
        web_sys::window()
            .and_then(|w| w.local_storage().ok().flatten())
            .ok_or_else(|| anyhow!("this browser has no localStorage"))
    }

    fn get(&self, name: &str) -> Result<Option<String>> {
        Self::local()?.get_item(&format!("{}{name}", self.prefix)).map_err(js_error)
    }

    fn set(&self, name: &str, value: &str) -> Result<()> {
        Self::local()?.set_item(&format!("{}{name}", self.prefix), value).map_err(js_error)
    }

    fn remove(&self, name: &str) -> Result<()> {
        Self::local()?.remove_item(&format!("{}{name}", self.prefix)).map_err(js_error)
    }
}

/// The ratchet state in `localStorage`. Encrypted by the ratchet itself.
struct LocalRatchet(Storage);

impl RatchetStore for LocalRatchet {
    fn read(&self) -> Result<Option<String>> {
        self.0.get("ratchet.json")
    }

    fn write(&self, state: &str) -> Result<()> {
        self.0.set("ratchet.json", state)
    }
}

fn js_error(value: JsValue) -> anyhow::Error {
    anyhow!("{}", value.as_string().unwrap_or_else(|| format!("{value:?}")))
}

fn to_js(error: anyhow::Error) -> JsError {
    JsError::new(&format!("{error:#}"))
}

/// This browser as an Outis device.
#[wasm_bindgen]
pub struct Device {
    storage: Storage,
    keypair: Keypair,
    secret: StaticSecret,
}

#[wasm_bindgen]
impl Device {
    /// Opens profile `profile`, making its keys on first use.
    #[wasm_bindgen(constructor)]
    pub fn new(profile: &str) -> Result<Device, JsError> {
        Self::open(profile).map_err(to_js)
    }

    fn open(profile: &str) -> Result<Device> {
        let storage = Storage::new(profile);
        let keypair = match storage.get("device.key")? {
            Some(hex) => Keypair::from_protobuf_encoding(&hex::decode(hex)?)
                .context("device.key is not a libp2p keypair")?,
            None => {
                let keypair = Keypair::generate_ed25519();
                storage.set("device.key", &hex::encode(keypair.to_protobuf_encoding()?))?;
                keypair
            }
        };
        let secret = match storage.get("encryption.key")? {
            Some(hex) => {
                let bytes: [u8; 32] = hex::decode(hex)?
                    .try_into()
                    .map_err(|_| anyhow!("encryption.key is not a 32-byte key"))?;
                StaticSecret::from(bytes)
            }
            None => {
                let secret = outis_core::generate_encryption_secret();
                storage.set("encryption.key", &hex::encode(secret.as_bytes()))?;
                secret
            }
        };
        Ok(Device { storage, keypair, secret })
    }

    #[wasm_bindgen(getter, js_name = peerId)]
    pub fn peer_id(&self) -> String {
        self.keypair.public().to_peer_id().to_string()
    }

    /// The wallet this device acts for, once linked.
    #[wasm_bindgen(getter)]
    pub fn address(&self) -> Option<String> {
        self.delegation().ok().flatten().map(|d| d.address().to_string())
    }

    fn delegation(&self) -> Result<Option<Delegation>> {
        self.storage.get("delegation.json")?.map(|j| Ok(serde_json::from_str(&j)?)).transpose()
    }

    /// The message `address`'s wallet signs (EIP-191 `personal_sign`) to
    /// link this device. Kept until [`Device::link`] gets the signature.
    #[wasm_bindgen(js_name = linkMessage)]
    pub fn link_message(&self, address: &str) -> Result<String, JsError> {
        let run = || -> Result<String> {
            let address = Address::from_str(address).context("not a wallet address")?;
            let request = DelegationRequest::new(
                address,
                self.keypair.public().to_peer_id(),
                x25519_dalek::PublicKey::from(&self.secret).to_bytes(),
            );
            self.storage.set("delegation.pending.json", &serde_json::to_string(&request)?)?;
            Ok(request.message())
        };
        run().map_err(to_js)
    }

    /// Completes the link with the wallet's signature of
    /// [`Device::link_message`]; returns the address now linked.
    pub fn link(&self, signature: &str) -> Result<String, JsError> {
        let run = || -> Result<String> {
            let pending = self
                .storage
                .get("delegation.pending.json")?
                .context("no link under way: ask for the message first")?;
            let request: DelegationRequest = serde_json::from_str(&pending)?;
            let signature = Bytes::from_str(signature.trim()).context("not a hex signature")?;
            let delegation = request.complete(signature).context("the signature does not match")?;
            self.storage.set("delegation.json", &serde_json::to_string(&delegation)?)?;
            self.storage.remove("delegation.pending.json")?;
            Ok(delegation.address().to_string())
        };
        run().map_err(to_js)
    }

    /// Starts the engine on `relays` (multiaddrs, the first preferred).
    /// `on_event` gets every engine event as a plain object with a `type`.
    pub fn start(&self, relays: Vec<String>, on_event: js_sys::Function) -> Result<Peer, JsError> {
        let run = || -> Result<Peer> {
            let delegation = self.delegation()?.context("link the device to a wallet first")?;
            let relays = relays
                .iter()
                .map(|r| Ok(RelayConfig::from(Multiaddr::from_str(r)?)))
                .collect::<Result<Vec<_>>>()
                .context("not a relay address")?;
            let ratchet: Box<dyn RatchetStore> = Box::new(LocalRatchet(self.storage.clone()));
            let config =
                Config::new(self.keypair.clone(), self.secret.clone(), delegation, ratchet, relays);
            let (sender, mut events) = outis_peer::spawn(config)?.into_parts();
            wasm_bindgen_futures::spawn_local(async move {
                while let Some(event) = events.recv().await {
                    let object = js_sys::JSON::parse(&event_json(event).to_string())
                        .expect("serde_json writes JSON");
                    if let Err(error) = on_event.call1(&JsValue::NULL, &object) {
                        tracing::warn!(?error, "event handler threw");
                    }
                }
            });
            Ok(Peer { sender })
        };
        run().map_err(to_js)
    }
}

/// A running engine.
#[wasm_bindgen]
pub struct Peer {
    sender: outis_peer::Sender,
}

#[wasm_bindgen]
impl Peer {
    /// Queues `text` to every device of `to`; returns the message id its
    /// outcome events carry.
    pub fn send(&self, to: &str, text: &str) -> Result<String, JsError> {
        let to = Address::from_str(to).map_err(|_| JsError::new("not a wallet address"))?;
        Ok(self.sender.send(to, text).to_string())
    }

    /// Tells `device` of `from` that message `id` has been seen.
    #[wasm_bindgen(js_name = markRead)]
    pub fn mark_read(&self, from: &str, device: &str, id: &str) -> Result<(), JsError> {
        let from = Address::from_str(from).map_err(|_| JsError::new("not a wallet address"))?;
        let device = PeerId::from_str(device).map_err(|_| JsError::new("not a device id"))?;
        self.sender.mark_read(from, device, MessageId(id.to_owned()));
        Ok(())
    }

    pub fn shutdown(&self) {
        self.sender.shutdown();
    }
}

fn via(via: Via) -> &'static str {
    match via {
        Via::Direct => "direct",
        Via::Mailbox => "mailbox",
    }
}

/// An engine event as the page sees it: camelCase, ids and addresses as
/// strings, times in Unix seconds.
fn event_json(event: Event) -> Value {
    match event {
        Event::Reachable => json!({ "type": "reachable" }),
        Event::Offline => json!({ "type": "offline" }),
        Event::Received { id, from, device, text, sent_at, received_at, via: v } => json!({
            "type": "received", "id": id.0, "from": from.to_string(), "device": device.to_string(),
            "text": text, "sentAt": sent_at, "receivedAt": received_at, "via": via(v),
        }),
        Event::Sent { id, to, device, via: v, at } => json!({
            "type": "sent", "id": id.0, "to": to.to_string(), "device": device.to_string(),
            "via": via(v), "at": at,
        }),
        Event::NoDevices { id, to, at } => json!({
            "type": "noDevices", "id": id.0, "to": to.to_string(), "at": at,
        }),
        Event::Undeliverable { id, to, device, reason, at } => json!({
            "type": "undeliverable", "id": id.0, "to": to.to_string(),
            "device": device.to_string(), "reason": reason, "at": at,
        }),
        Event::Receipt { id, from, device, kind, at } => json!({
            "type": "receipt", "id": id.0, "from": from.to_string(), "device": device.to_string(),
            "kind": match kind { ReceiptKind::Delivered => "delivered", ReceiptKind::Read => "read" },
            "at": at,
        }),
        Event::SentElsewhere { id, to, device, text, sent_at, received_at } => json!({
            "type": "sentElsewhere", "id": id.0, "to": to.to_string(), "device": device.to_string(),
            "text": text, "sentAt": sent_at, "receivedAt": received_at,
        }),
    }
}
