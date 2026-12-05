//! What the UI shows, independent of how it is drawn: contacts, their
//! conversations, the connection, and the delivery state of every message.
//!
//! Every message carries the engine's [`MessageId`], which is signed into the
//! letter, the same on each device's copy, and stable across restarts. Every
//! answer the engine gives (per-device outcomes, receipts) names it, so the
//! model matches them exactly, also to messages sent before a restart.

use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::Result;
use libp2p::PeerId;
use outis_core::Address;
use outis_peer::{Event, MessageId, ReceiptKind, Via};
use serde::{Deserialize, Serialize};

use crate::store::Store;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Contact {
    pub address: Address,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nickname: Option<String>,
}

impl Contact {
    pub fn name(&self) -> String {
        self.nickname.clone().unwrap_or_else(|| short_address(&self.address))
    }
}

/// `0xf39F…2266`: enough to tell contacts apart at a glance.
pub fn short_address(address: &Address) -> String {
    let full = address.to_string();
    format!("{}…{}", &full[..6], &full[full.len() - 4..])
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Dir {
    In,
    Out,
}

/// For a message sent, how far it got overall; for one received, how it
/// arrived. A sent message's is derived from its device outcomes.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Delivery {
    /// Handed to the engine; no device has answered yet. Also covers "queued
    /// until the relay is back".
    #[default]
    Sending,
    /// On a device of theirs: acked directly, or a delivery receipt came
    /// back from their mailbox. (Received: came straight from the sender.)
    Direct,
    /// Waiting in their mailbox on a relay: they were offline.
    Mailbox,
    /// A device of theirs reported it read.
    Read,
    /// Reached no device and no mailbox.
    Failed { reason: String },
    /// No outcome recorded: still sending when outis last stopped.
    Unconfirmed,
    /// Sent by another device of ours; its outcomes and receipts went there.
    Elsewhere,
}

/// What became of a sent message at one device when it was handed over.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Outcome {
    /// Acked by the device.
    Direct,
    /// Accepted by the device's relay.
    Mailbox,
    Failed {
        reason: String,
    },
}

/// Everything known about a sent message at one device. Times are Unix
/// seconds on our clock, when we learned it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceOutcome {
    /// The device's PeerId; `None` when the address had no device at all.
    pub device: Option<String>,
    pub outcome: Outcome,
    pub at: u64,
    /// A mailbox letter reached the device.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivered_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_at: Option<u64>,
}

impl DeviceOutcome {
    pub fn new(device: Option<String>, outcome: Outcome, at: u64) -> Self {
        Self { device, outcome, at, delivered_at: None, read_at: None }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    /// Ours, for history and the UI.
    pub id: u64,
    /// The engine's, shared with the other side. Absent only in history
    /// written before ids existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wire_id: Option<MessageId>,
    pub dir: Dir,
    pub text: String,
    /// Unix seconds when it was sent: ours for sent messages, the sender's
    /// (signed into the letter) for received ones.
    pub at: u64,
    /// Received, or a copy from another device of ours: when it reached
    /// us, our clock.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub received_at: Option<u64>,
    /// The device that sent it: theirs for a received message (a read
    /// receipt goes back to it), ours for a copy of one sent elsewhere.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_device: Option<String>,
    /// Received only: when we told the sender we read it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_at: Option<u64>,
    #[serde(default)]
    pub delivery: Delivery,
    /// Sent only: one entry per device that answered, in arrival order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub devices: Vec<DeviceOutcome>,
}

impl Message {
    pub fn outgoing(id: u64, wire_id: MessageId, text: String, at: u64) -> Self {
        Self {
            id,
            wire_id: Some(wire_id),
            dir: Dir::Out,
            text,
            at,
            received_at: None,
            from_device: None,
            read_at: None,
            delivery: Delivery::Sending,
            devices: Vec::new(),
        }
    }

    pub fn incoming(id: u64, received: Received, delivery: Delivery) -> Self {
        Self {
            id,
            wire_id: Some(received.id),
            dir: Dir::In,
            text: received.text,
            at: received.sent_at,
            received_at: Some(received.received_at),
            from_device: Some(received.device.to_string()),
            read_at: None,
            delivery,
            devices: Vec::new(),
        }
    }

    /// A copy of a message another device of ours sent.
    pub fn elsewhere(id: u64, copy: Received) -> Self {
        Self { dir: Dir::Out, ..Self::incoming(id, copy, Delivery::Elsewhere) }
    }

    /// Replaces what is known about one device (or adds it) and recomputes
    /// the overall state.
    pub fn record(&mut self, outcome: DeviceOutcome) {
        match self.devices.iter_mut().find(|d| d.device.is_some() && d.device == outcome.device) {
            Some(existing) => *existing = outcome,
            None => self.devices.push(outcome),
        }
        self.delivery = aggregate(&self.devices);
    }

    fn device(&self, device: &str) -> Option<&DeviceOutcome> {
        self.devices.iter().find(|d| d.device.as_deref() == Some(device))
    }
}

/// A received letter, as the engine reported it.
pub struct Received {
    pub id: MessageId,
    pub device: PeerId,
    pub text: String,
    pub sent_at: u64,
    pub received_at: u64,
}

/// One message, several devices: read once any device read it; arrived once
/// any device has it; otherwise waiting in a mailbox if any relay took it;
/// failed only if every device failed.
fn aggregate(devices: &[DeviceOutcome]) -> Delivery {
    if devices.iter().any(|d| d.read_at.is_some()) {
        return Delivery::Read;
    }
    if devices.iter().any(|d| d.outcome == Outcome::Direct || d.delivered_at.is_some()) {
        return Delivery::Direct;
    }
    if devices.iter().any(|d| d.outcome == Outcome::Mailbox) {
        return Delivery::Mailbox;
    }
    match devices.iter().find_map(|d| match &d.outcome {
        Outcome::Failed { reason } => Some(reason.clone()),
        _ => None,
    }) {
        Some(reason) => Delivery::Failed { reason },
        None => Delivery::Sending,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Conn {
    /// Started, not yet reserved on the relay.
    Connecting,
    /// Reserved and inbox record published: others can reach this device.
    Online,
    /// Lost the relay; the engine is redialling.
    Reconnecting,
}

pub struct Conversation {
    pub contact: Contact,
    pub messages: Vec<Message>,
    pub unread: usize,
}

impl Conversation {
    fn last_activity(&self) -> u64 {
        self.messages.last().map(|m| m.received_at.unwrap_or(m.at)).unwrap_or(0)
    }
}

/// What changed, so the UI redraws only that.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    Conn,
    /// The list itself: a contact added, renamed, reordered, or unread.
    Contacts,
    /// A message appended to this conversation.
    Message {
        address: Address,
        id: u64,
    },
    Delivery {
        address: Address,
        id: u64,
    },
    /// Persisting failed; the state in memory is still right.
    Error(String),
}

/// A received message shown to the user, owed a read receipt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seen {
    pub from: Address,
    pub device: PeerId,
    pub id: MessageId,
}

pub struct Model {
    me: Address,
    store: Store,
    conn: Conn,
    /// Most recent activity first.
    conversations: Vec<Conversation>,
    next_id: u64,
}

impl Model {
    pub fn load(me: Address, store: Store) -> Result<Self> {
        let mut conversations = Vec::new();
        let mut max_id = 0;
        for contact in store.contacts()? {
            let messages = store.history(&contact.address)?;
            max_id = messages.iter().map(|m| m.id).max().unwrap_or(0).max(max_id);
            conversations.push(Conversation { contact, messages, unread: 0 });
        }
        let mut model = Self {
            me,
            store,
            conn: Conn::Connecting,
            conversations,
            next_id: max_id.max(now_micros()) + 1,
        };
        model.sort();
        Ok(model)
    }

    pub fn me(&self) -> Address {
        self.me
    }

    pub fn conn(&self) -> Conn {
        self.conn
    }

    pub fn conversations(&self) -> &[Conversation] {
        &self.conversations
    }

    pub fn conversation(&self, address: &Address) -> Option<&Conversation> {
        self.conversations.iter().find(|c| c.contact.address == *address)
    }

    fn conversation_mut(&mut self, address: &Address) -> Option<&mut Conversation> {
        self.conversations.iter_mut().find(|c| c.contact.address == *address)
    }

    /// Adds a contact, or sets the nickname of an existing one when given.
    pub fn add_contact(&mut self, address: Address, nickname: Option<String>) -> Result<()> {
        match self.conversation_mut(&address) {
            Some(conversation) => {
                if nickname.is_some() {
                    conversation.contact.nickname = nickname;
                }
            }
            None => self.conversations.push(Conversation {
                contact: Contact { address, nickname },
                messages: self.store.history(&address)?,
                unread: 0,
            }),
        }
        self.sort();
        self.save_contacts()
    }

    pub fn rename(&mut self, address: &Address, nickname: Option<String>) -> Result<()> {
        if let Some(conversation) = self.conversation_mut(address) {
            conversation.contact.nickname = nickname.filter(|n| !n.trim().is_empty());
        }
        self.save_contacts()
    }

    pub fn mark_read(&mut self, address: &Address) -> bool {
        match self.conversation_mut(address) {
            Some(c) if c.unread > 0 => {
                c.unread = 0;
                true
            }
            _ => false,
        }
    }

    /// The received messages of a conversation now on screen that have not
    /// been receipted yet; each is marked (and saved) as read here, so a
    /// receipt goes out once per message, restarts included.
    pub fn take_unreceipted(&mut self, address: &Address) -> Vec<Seen> {
        let now = now_secs();
        let Some(conversation) = self.conversation_mut(address) else { return Vec::new() };
        let mut seen = Vec::new();
        let mut marked = Vec::new();
        for message in &mut conversation.messages {
            if message.dir != Dir::In || message.read_at.is_some() {
                continue;
            }
            message.read_at = Some(now);
            marked.push(message.id);
            let device = message.from_device.as_deref().and_then(|d| d.parse::<PeerId>().ok());
            if let (Some(id), Some(device)) = (message.wire_id.clone(), device) {
                seen.push(Seen { from: *address, device, id });
            }
        }
        for id in marked {
            // Losing this line only means a duplicate receipt next run.
            let _ = self.store.append_read(address, id, now);
        }
        seen
    }

    /// Records a message just handed to the engine as `sent`. It is in memory
    /// even if saving it fails; the error says so.
    pub fn compose(&mut self, to: Address, text: String, sent: MessageId) -> Result<u64> {
        if self.conversation(&to).is_none() {
            self.add_contact(to, None)?;
        }
        let id = self.take_id();
        let message = Message::outgoing(id, sent, text, now_secs());
        let saved = self.store.append_message(&to, &message);
        if let Some(c) = self.conversation_mut(&to) {
            c.messages.push(message);
        }
        self.sort();
        saved.map(|()| id)
    }

    pub fn on_event(&mut self, event: Event) -> Vec<Change> {
        match event {
            Event::Reachable => self.set_conn(Conn::Online),
            Event::Offline => self.set_conn(Conn::Reconnecting),
            Event::Received { id, from, device, text, sent_at, received_at, via } => {
                self.receive(from, Received { id, device, text, sent_at, received_at }, via)
            }
            Event::SentElsewhere { id, to, device, text, sent_at, received_at } => {
                self.copy(to, Received { id, device, text, sent_at, received_at })
            }
            Event::Sent { id, to, device, via, at } => {
                let outcome = match via {
                    Via::Direct => Outcome::Direct,
                    Via::Mailbox => Outcome::Mailbox,
                };
                self.update(&to, &id, |m| {
                    let device = device.to_string();
                    // Keep receipts that may already have come in.
                    let mut entry = m
                        .device(&device)
                        .cloned()
                        .unwrap_or_else(|| DeviceOutcome::new(None, outcome.clone(), at));
                    entry.device = Some(device);
                    entry.outcome = outcome;
                    entry.at = at;
                    entry
                })
            }
            Event::Undeliverable { id, to, device, reason, at } => self.update(&to, &id, |_| {
                DeviceOutcome::new(Some(device.to_string()), Outcome::Failed { reason }, at)
            }),
            Event::NoDevices { id, to, at } => self.update(&to, &id, |_| {
                DeviceOutcome::new(
                    None,
                    Outcome::Failed { reason: "no device has registered this address".into() },
                    at,
                )
            }),
            Event::Receipt { id, from, device, kind, at } => self.update(&from, &id, |m| {
                let device = device.to_string();
                // A receipt with no handover on record (it came in after a
                // restart): a delivery receipt only exists for mailbox
                // letters; a read one says nothing about the route.
                let route = match kind {
                    ReceiptKind::Delivered => Outcome::Mailbox,
                    ReceiptKind::Read => Outcome::Direct,
                };
                let mut entry = m
                    .device(&device)
                    .cloned()
                    .unwrap_or_else(|| DeviceOutcome::new(Some(device), route, at));
                match kind {
                    ReceiptKind::Delivered => entry.delivered_at = entry.delivered_at.or(Some(at)),
                    ReceiptKind::Read => entry.read_at = entry.read_at.or(Some(at)),
                }
                entry
            }),
        }
    }

    fn set_conn(&mut self, conn: Conn) -> Vec<Change> {
        if self.conn == conn {
            return Vec::new();
        }
        self.conn = conn;
        vec![Change::Conn]
    }

    fn receive(&mut self, from: Address, received: Received, via: Via) -> Vec<Change> {
        let delivery = match via {
            Via::Direct => Delivery::Direct,
            Via::Mailbox => Delivery::Mailbox,
        };
        self.arrive(from, true, |id| Message::incoming(id, received, delivery))
    }

    fn copy(&mut self, to: Address, copy: Received) -> Vec<Change> {
        self.arrive(to, false, |id| Message::elsewhere(id, copy))
    }

    /// Files a message that reached this device (theirs, or a copy of ours)
    /// under `peer`, creating the contact if needed, in sent order. One whose
    /// wire id is already there is dropped: nothing shows twice.
    fn arrive(
        &mut self,
        peer: Address,
        unread: bool,
        message: impl FnOnce(u64) -> Message,
    ) -> Vec<Change> {
        let mut changes = Vec::new();
        if self.conversation(&peer).is_none()
            && let Err(error) = self.add_contact(peer, None)
        {
            changes.push(Change::Error(format!("saving contacts: {error:#}")));
        }
        let id = self.take_id();
        let message = message(id);
        let Some(c) = self.conversation_mut(&peer) else { return changes };
        if c.messages.iter().any(|m| m.wire_id.is_some() && m.wire_id == message.wire_id) {
            return changes;
        }
        let at = c.messages.partition_point(|m| m.at <= message.at);
        c.messages.insert(at, message.clone());
        if unread {
            c.unread += 1;
        }
        if let Err(error) = self.store.append_message(&peer, &message) {
            changes.push(Change::Error(format!("saving history: {error:#}")));
        }
        self.sort();
        changes.push(Change::Contacts);
        changes.push(Change::Message { address: peer, id });
        changes
    }

    /// Finds the sent message `wire_id` to `peer`, records the device entry
    /// `entry` builds from it, and saves that entry.
    fn update(
        &mut self,
        peer: &Address,
        wire_id: &MessageId,
        entry: impl FnOnce(&Message) -> DeviceOutcome,
    ) -> Vec<Change> {
        let Some(message) = self.conversation_mut(peer).and_then(|c| {
            c.messages
                .iter_mut()
                .rev()
                .find(|m| m.dir == Dir::Out && m.wire_id.as_ref() == Some(wire_id))
        }) else {
            return Vec::new();
        };
        let outcome = entry(message);
        message.record(outcome.clone());
        let id = message.id;
        let mut changes = vec![Change::Delivery { address: *peer, id }];
        if let Err(error) = self.store.append_outcome(peer, id, &outcome) {
            changes.push(Change::Error(format!("saving history: {error:#}")));
        }
        changes
    }

    fn take_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    fn sort(&mut self) {
        self.conversations.sort_by(|a, b| {
            b.last_activity()
                .cmp(&a.last_activity())
                .then_with(|| a.contact.name().cmp(&b.contact.name()))
        });
    }

    fn save_contacts(&self) -> Result<()> {
        let contacts: Vec<Contact> = self.conversations.iter().map(|c| c.contact.clone()).collect();
        self.store.save_contacts(&contacts)
    }
}

pub fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or_default()
}

fn now_micros() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_micros() as u64).unwrap_or_default()
}

#[cfg(test)]
pub fn wire(n: u8) -> MessageId {
    MessageId(format!("{n:032x}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn address(n: u8) -> Address {
        Address::repeat_byte(n)
    }

    fn model() -> (Model, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path()).unwrap();
        (Model::load(address(0xaa), store).unwrap(), dir)
    }

    fn message(model: &Model, to: Address, id: u64) -> Message {
        model.conversation(&to).unwrap().messages.iter().find(|m| m.id == id).unwrap().clone()
    }

    #[test]
    fn outcomes_match_their_send_even_out_of_order() {
        let (mut model, dir) = model();
        let bob = address(1);
        let device = PeerId::random();
        let first = model.compose(bob, "one".into(), wire(1)).unwrap();
        let second = model.compose(bob, "two".into(), wire(2)).unwrap();

        // Both in flight; the second gets through directly while the first,
        // whose direct dial failed, lands in the mailbox later.
        model.on_event(Event::Sent { id: wire(2), to: bob, device, via: Via::Direct, at: 10 });
        assert_eq!(message(&model, bob, first).delivery, Delivery::Sending);
        assert_eq!(message(&model, bob, second).delivery, Delivery::Direct);
        model.on_event(Event::Sent { id: wire(1), to: bob, device, via: Via::Mailbox, at: 12 });
        assert_eq!(message(&model, bob, first).delivery, Delivery::Mailbox);
        assert_eq!(message(&model, bob, first).devices[0].at, 12);
        assert_eq!(message(&model, bob, second).delivery, Delivery::Direct);

        let reloaded = Model::load(address(0xaa), Store::new(dir.path()).unwrap()).unwrap();
        assert_eq!(message(&reloaded, bob, first).delivery, Delivery::Mailbox);
        assert_eq!(message(&reloaded, bob, second).devices, message(&model, bob, second).devices);
    }

    #[test]
    fn receipts_advance_a_mailbox_message_also_after_a_restart() {
        let (mut model, dir) = model();
        let bob = address(1);
        let device = PeerId::random();
        let id = model.compose(bob, "while you were out".into(), wire(5)).unwrap();
        model.on_event(Event::Sent { id: wire(5), to: bob, device, via: Via::Mailbox, at: 10 });

        let mut model = Model::load(address(0xaa), Store::new(dir.path()).unwrap()).unwrap();
        model.on_event(Event::Receipt {
            id: wire(5),
            from: bob,
            device,
            kind: ReceiptKind::Delivered,
            at: 20,
        });
        assert_eq!(message(&model, bob, id).delivery, Delivery::Direct, "on the device now");
        model.on_event(Event::Receipt {
            id: wire(5),
            from: bob,
            device,
            kind: ReceiptKind::Read,
            at: 30,
        });

        let reloaded = Model::load(address(0xaa), Store::new(dir.path()).unwrap()).unwrap();
        let sent = message(&reloaded, bob, id);
        assert_eq!(sent.delivery, Delivery::Read);
        let entry = &sent.devices[0];
        assert_eq!(
            (entry.outcome.clone(), entry.at, entry.delivered_at, entry.read_at),
            (Outcome::Mailbox, 10, Some(20), Some(30))
        );
    }

    #[test]
    fn one_device_direct_is_enough_and_failure_needs_all() {
        let (mut model, _dir) = model();
        let bob = address(1);
        let (laptop, phone) = (PeerId::random(), PeerId::random());
        let id = model.compose(bob, "hi".into(), wire(7)).unwrap();

        model.on_event(Event::Undeliverable {
            id: wire(7),
            to: bob,
            device: laptop,
            reason: "gone".into(),
            at: 1,
        });
        assert_eq!(message(&model, bob, id).delivery, Delivery::Failed { reason: "gone".into() });
        model.on_event(Event::Sent {
            id: wire(7),
            to: bob,
            device: phone,
            via: Via::Mailbox,
            at: 2,
        });
        assert_eq!(message(&model, bob, id).delivery, Delivery::Mailbox);
        assert_eq!(message(&model, bob, id).devices.len(), 2);
    }

    #[test]
    fn no_devices_fails_the_send_and_unknown_ids_are_ignored() {
        let (mut model, _dir) = model();
        let nobody = address(9);
        let id = model.compose(nobody, "hello?".into(), wire(3)).unwrap();
        assert!(model.on_event(Event::NoDevices { id: wire(99), to: nobody, at: 1 }).is_empty());
        model.on_event(Event::NoDevices { id: wire(3), to: nobody, at: 1 });
        assert!(matches!(message(&model, nobody, id).delivery, Delivery::Failed { .. }));
    }

    #[test]
    fn a_stranger_writing_becomes_a_contact_and_is_receipted_once() {
        let (mut model, dir) = model();
        let carol = address(3);
        let device = PeerId::random();
        let changes = model.on_event(Event::Received {
            id: wire(8),
            from: carol,
            device,
            text: "hey".into(),
            sent_at: 5,
            received_at: 9,
            via: Via::Mailbox,
        });
        assert!(changes.contains(&Change::Contacts));
        let conversation = model.conversation(&carol).unwrap();
        assert_eq!(conversation.unread, 1);
        assert_eq!(conversation.messages[0].delivery, Delivery::Mailbox);

        assert_eq!(model.take_unreceipted(&carol), vec![Seen { from: carol, device, id: wire(8) }]);
        assert!(model.take_unreceipted(&carol).is_empty());

        let mut reloaded = Model::load(address(0xaa), Store::new(dir.path()).unwrap()).unwrap();
        let received = &reloaded.conversation(&carol).unwrap().messages[0];
        assert_eq!(
            (received.text.as_str(), received.at, received.received_at),
            ("hey", 5, Some(9))
        );
        assert!(reloaded.take_unreceipted(&carol).is_empty(), "no second receipt after a restart");
    }

    #[test]
    fn most_recent_conversation_first() {
        let (mut model, _dir) = model();
        model.add_contact(address(1), Some("bob".into())).unwrap();
        model.add_contact(address(2), Some("carol".into())).unwrap();
        model.compose(address(2), "hi".into(), wire(1)).unwrap();
        assert_eq!(model.conversations()[0].contact.name(), "carol");
    }

    #[test]
    fn a_copy_from_another_device_is_ours_once_and_in_sent_order() {
        let (mut model, dir) = model();
        let dave = address(4);
        let laptop = PeerId::random();
        let copy = |id: u8, text: &str, sent_at: u64| Event::SentElsewhere {
            id: wire(id),
            to: dave,
            device: laptop,
            text: text.into(),
            sent_at,
            received_at: sent_at + 1,
        };
        model.on_event(copy(1, "later", 20));
        model.on_event(copy(2, "earlier", 10));
        assert!(model.on_event(copy(1, "later", 20)).is_empty(), "same id twice shows once");

        let conversation = model.conversation(&dave).expect("contact created");
        let texts: Vec<&str> = conversation.messages.iter().map(|m| m.text.as_str()).collect();
        assert_eq!(texts, ["earlier", "later"]);
        let later = &conversation.messages[1];
        assert_eq!((later.dir, &later.delivery), (Dir::Out, &Delivery::Elsewhere));
        assert_eq!(later.from_device, Some(laptop.to_string()));
        assert_eq!(conversation.unread, 0);
        assert!(model.take_unreceipted(&dave).is_empty(), "no read receipts to ourselves");

        let mut reloaded = Model::load(address(0xaa), Store::new(dir.path()).unwrap()).unwrap();
        let texts: Vec<String> =
            reloaded.conversation(&dave).unwrap().messages.iter().map(|m| m.text.clone()).collect();
        assert_eq!(texts, ["earlier", "later"]);
        assert_eq!(reloaded.conversation(&dave).unwrap().messages[1].delivery, Delivery::Elsewhere);
        assert!(
            reloaded.on_event(copy(2, "earlier", 10)).is_empty(),
            "still deduped after a restart"
        );
    }
}
