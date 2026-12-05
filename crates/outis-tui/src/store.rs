//! Local persistence in the profile directory, next to the device keys:
//!
//! - `contacts.json`: the address book, `[{ "address", "nickname" }]`;
//! - `history/<address>.jsonl`: one conversation, append-only. A line is
//!   either a message, the latest state of one device for a sent message, or
//!   a read mark on a received one, so a crash loses at
//!   most the line being written and nothing is ever rewritten.

use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use outis_core::Address;
use serde::{Deserialize, Serialize};

use crate::model::{Contact, Delivery, DeviceOutcome, Dir, Message};

pub struct Store {
    dir: PathBuf,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Line {
    Message(Message),
    /// The latest of what is known about one device; replaces earlier lines.
    Outcome {
        id: u64,
        outcome: DeviceOutcome,
    },
    /// A received message was shown and receipted.
    Read {
        id: u64,
        at: u64,
    },
}

impl Store {
    pub fn new(dir: &Path) -> Result<Self> {
        let history = dir.join("history");
        fs::create_dir_all(&history).with_context(|| format!("creating {}", history.display()))?;
        Ok(Self { dir: dir.to_owned() })
    }

    pub fn contacts(&self) -> Result<Vec<Contact>> {
        let path = self.dir.join("contacts.json");
        if !path.exists() {
            return Ok(Vec::new());
        }
        let text =
            fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
        serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))
    }

    pub fn save_contacts(&self, contacts: &[Contact]) -> Result<()> {
        let path = self.dir.join("contacts.json");
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, serde_json::to_string_pretty(contacts)?)
            .with_context(|| format!("writing {}", tmp.display()))?;
        fs::rename(&tmp, &path).with_context(|| format!("writing {}", path.display()))
    }

    /// The conversation with `address`, device outcomes folded into
    /// their messages. Sorted by sent time: a copy or a mailbox letter can arrive
    /// after messages sent later. A message still `Sending` when the app last stopped never
    /// got an answer from the engine, so it becomes `Unconfirmed`.
    pub fn history(&self, address: &Address) -> Result<Vec<Message>> {
        let path = self.history_path(address);
        if !path.exists() {
            return Ok(Vec::new());
        }
        let file = fs::File::open(&path).with_context(|| format!("reading {}", path.display()))?;
        let mut messages: Vec<Message> = Vec::new();
        let mut index: HashMap<u64, usize> = HashMap::new();
        for line in BufReader::new(file).lines() {
            let line = line?;
            // A torn last line from a crash is skipped, not fatal.
            let Ok(line) = serde_json::from_str::<Line>(&line) else { continue };
            match line {
                Line::Message(message) => {
                    index.insert(message.id, messages.len());
                    messages.push(message);
                }
                Line::Outcome { id, outcome } => {
                    if let Some(&i) = index.get(&id) {
                        messages[i].record(outcome);
                    }
                }
                Line::Read { id, at } => {
                    if let Some(&i) = index.get(&id) {
                        messages[i].read_at = Some(at);
                    }
                }
            }
        }
        for message in &mut messages {
            if message.dir == Dir::Out && message.delivery == Delivery::Sending {
                message.delivery = Delivery::Unconfirmed;
            }
        }
        // Written in arrival order, shown in sending order (stable for ties).
        messages.sort_by_key(|m| m.at);
        Ok(messages)
    }

    pub fn append_message(&self, address: &Address, message: &Message) -> Result<()> {
        self.append(address, &Line::Message(message.clone()))
    }

    pub fn append_read(&self, address: &Address, id: u64, at: u64) -> Result<()> {
        self.append(address, &Line::Read { id, at })
    }

    pub fn append_outcome(
        &self,
        address: &Address,
        id: u64,
        outcome: &DeviceOutcome,
    ) -> Result<()> {
        self.append(address, &Line::Outcome { id, outcome: outcome.clone() })
    }

    fn append(&self, address: &Address, line: &Line) -> Result<()> {
        let path = self.history_path(address);
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .with_context(|| format!("opening {}", path.display()))?;
        let mut text = serde_json::to_string(line)?;
        text.push('\n');
        file.write_all(text.as_bytes()).with_context(|| format!("writing {}", path.display()))
    }

    fn history_path(&self, address: &Address) -> PathBuf {
        self.dir.join("history").join(format!("{}.jsonl", format!("{address:#x}").to_lowercase()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Outcome, Received, wire};

    fn bob() -> Address {
        "0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266".parse().unwrap()
    }

    #[test]
    fn contacts_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path()).unwrap();
        assert!(store.contacts().unwrap().is_empty());
        let contacts = vec![Contact { address: bob(), nickname: Some("bob".into()) }];
        store.save_contacts(&contacts).unwrap();
        assert_eq!(store.contacts().unwrap(), contacts);
    }

    #[test]
    fn history_folds_device_outcomes_and_survives_a_torn_line() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path()).unwrap();
        let out = Message::outgoing(1, wire(1), "hi".into(), 100);
        let lost = Message::outgoing(2, wire(2), "anyone?".into(), 101);
        store.append_message(&bob(), &out).unwrap();
        store.append_message(&bob(), &lost).unwrap();
        let phone = DeviceOutcome::new(Some("phone".into()), Outcome::Mailbox, 101);
        let laptop = DeviceOutcome::new(Some("laptop".into()), Outcome::Direct, 102);
        store.append_outcome(&bob(), 1, &phone).unwrap();
        store.append_outcome(&bob(), 1, &laptop).unwrap();
        store
            .append_message(
                &bob(),
                &Message::incoming(
                    3,
                    Received {
                        id: wire(3),
                        device: libp2p::PeerId::random(),
                        text: "echo: hi".into(),
                        sent_at: 102,
                        received_at: 105,
                    },
                    Delivery::Mailbox,
                ),
            )
            .unwrap();
        let path = dir
            .path()
            .join("history")
            .join(format!("{}.jsonl", format!("{:#x}", bob()).to_lowercase()));
        OpenOptions::new().append(true).open(path).unwrap().write_all(b"{\"kind\":\"mess").unwrap();

        let history = store.history(&bob()).unwrap();
        assert_eq!(history.len(), 3);
        assert_eq!(history[0].delivery, Delivery::Direct, "one device has it");
        assert_eq!(history[0].devices, vec![phone, laptop]);
        assert_eq!(history[1].delivery, Delivery::Unconfirmed, "never answered before the restart");
        assert_eq!(history[2].delivery, Delivery::Mailbox);
        assert_eq!((history[2].at, history[2].received_at), (102, Some(105)));
    }
}
