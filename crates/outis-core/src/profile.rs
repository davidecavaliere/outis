use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use libp2p::identity::Keypair;

use x25519_dalek::StaticSecret;

use crate::{Delegation, DelegationRequest};

/// A device's on-disk state under `$XDG_DATA_HOME/outis/<name>/`:
/// `device.key`, `delegation.json`, and `delegation.pending.json` while a
/// wallet signature is outstanding.
pub struct Profile {
    dir: PathBuf,
}

impl Profile {
    pub fn open(name: &str) -> Result<Self> {
        let dir = data_dir()?.join("outis").join(name);
        fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
        Ok(Self { dir })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn keypair(&self) -> Result<Keypair> {
        load_or_create_keypair(&self.dir.join("device.key"))
    }

    /// The device's X25519 secret, created on first use.
    pub fn encryption_secret(&self) -> Result<StaticSecret> {
        let path = self.dir.join("encryption.key");
        if path.exists() {
            let bytes: [u8; 32] = fs::read(&path)
                .with_context(|| format!("reading {}", path.display()))?
                .try_into()
                .map_err(|_| anyhow::anyhow!("{} is not a 32-byte key", path.display()))?;
            return Ok(StaticSecret::from(bytes));
        }
        let secret = crate::generate_encryption_secret();
        write_secret(&path, secret.as_bytes())?;
        Ok(secret)
    }

    /// Where the double ratchet keeps its sessions.
    pub fn ratchet_path(&self) -> PathBuf {
        self.dir.join("ratchet.json")
    }

    pub fn delegation(&self) -> Result<Option<Delegation>> {
        read_json(&self.dir.join("delegation.json"))
    }

    pub fn save_delegation(&self, delegation: &Delegation) -> Result<()> {
        write_json(&self.dir.join("delegation.json"), delegation)?;
        let _ = fs::remove_file(self.dir.join("delegation.pending.json"));
        Ok(())
    }

    pub fn pending_request(&self) -> Result<Option<DelegationRequest>> {
        read_json(&self.dir.join("delegation.pending.json"))
    }

    pub fn save_pending_request(&self, request: &DelegationRequest) -> Result<()> {
        write_json(&self.dir.join("delegation.pending.json"), request)
    }
}

/// Reads a protobuf-encoded libp2p keypair at `path`, or generates an ed25519
/// one and writes it there with mode 0600.
pub fn load_or_create_keypair(path: &Path) -> Result<Keypair> {
    if path.exists() {
        let bytes = fs::read(path).with_context(|| format!("reading {}", path.display()))?;
        return Keypair::from_protobuf_encoding(&bytes)
            .with_context(|| format!("{} is not a libp2p keypair", path.display()));
    }
    let keypair = Keypair::generate_ed25519();
    write_secret(path, &keypair.to_protobuf_encoding()?)?;
    Ok(keypair)
}

fn write_secret(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .with_context(|| format!("creating {}", path.display()))?
        .write_all(bytes)?;
    Ok(())
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    if !path.exists() {
        return Ok(None);
    }
    let text = fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    Ok(Some(serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))?))
}

fn write_json<T: serde::Serialize>(path: &Path, value: &T) -> Result<()> {
    fs::write(path, serde_json::to_string_pretty(value)?)
        .with_context(|| format!("writing {}", path.display()))
}

fn data_dir() -> Result<PathBuf> {
    if let Some(dir) = std::env::var_os("XDG_DATA_HOME") {
        return Ok(dir.into());
    }
    let home = std::env::var_os("HOME").context("neither XDG_DATA_HOME nor HOME is set")?;
    Ok(PathBuf::from(home).join(".local/share"))
}
