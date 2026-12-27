//! The host's trust file: peer certificates, their per-project grants and the
//! project each remotely visible conversation belongs to.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{DirBuilder, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use anyhow::{Context, ensure};
use rexcode_protocol::ConversationId;
use rustls::pki_types::CertificateDer;
use serde::{Deserialize, Serialize};

use crate::tls;

/// Bounds the work a handshake can cause.
const MAX_PEERS: usize = 64;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Peer {
    /// PEM copied at grant time; later changes to the source file are ignored.
    pub certificate: String,
    pub projects: BTreeSet<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Grants {
    pub peers: BTreeMap<String, Peer>,
    pub conversations: BTreeMap<ConversationId, String>,
}

impl Grants {
    pub(crate) fn certificates(&self) -> anyhow::Result<Vec<CertificateDer<'static>>> {
        self.peers
            .values()
            .map(|peer| tls::parse_certificate(peer.certificate.as_bytes()))
            .collect()
    }

    /// Whether the holder of exactly this certificate may use `project`.
    pub fn allows(&self, certificate: &CertificateDer<'_>, project: &str) -> bool {
        self.peers.values().any(|peer| {
            peer.projects.contains(project)
                && tls::parse_certificate(peer.certificate.as_bytes())
                    .is_ok_and(|known| known.as_ref() == certificate.as_ref())
        })
    }
}

/// A grants file. A running host rereads it, so edits apply without a restart.
#[derive(Clone, Debug)]
pub struct GrantStore {
    path: PathBuf,
}

impl GrantStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// A missing file grants nothing.
    pub fn load(&self) -> anyhow::Result<Grants> {
        let metadata = match std::fs::metadata(&self.path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Grants::default()),
            Err(error) => return Err(error).context("cannot inspect the grants file"),
        };
        ensure!(
            metadata.permissions().mode() & 0o022 == 0,
            "{} is writable by other users",
            self.path.display()
        );
        let json = std::fs::read(&self.path).context("cannot read the grants file")?;
        serde_json::from_slice(&json).context("invalid grants file")
    }

    /// Grants `project` to the peer identified by the certificate file.
    pub fn grant(&self, peer: &str, certificate: &Path, project: &str) -> anyhow::Result<()> {
        check_name(peer)?;
        check_name(project)?;
        let pem = std::fs::read_to_string(certificate)
            .with_context(|| format!("cannot read certificate {}", certificate.display()))?;
        let der = tls::parse_certificate(pem.as_bytes())?;
        self.update(|grants| {
            for (name, known) in &grants.peers {
                let same = tls::parse_certificate(known.certificate.as_bytes())? == der;
                ensure!(
                    same == (name == peer),
                    "peer {name} conflicts with this name or certificate; revoke it first"
                );
            }
            ensure!(
                grants.peers.contains_key(peer) || grants.peers.len() < MAX_PEERS,
                "too many peers"
            );
            grants
                .peers
                .entry(peer.into())
                .or_insert_with(|| Peer {
                    certificate: pem,
                    projects: BTreeSet::new(),
                })
                .projects
                .insert(project.into());
            Ok(())
        })
    }

    /// Removes a grant, and the peer's certificate with its last grant.
    pub fn revoke(&self, peer: &str, project: &str) -> anyhow::Result<()> {
        self.update(|grants| {
            let known = grants.peers.get_mut(peer).context("unknown peer")?;
            ensure!(known.projects.remove(project), "no such grant");
            if known.projects.is_empty() {
                grants.peers.remove(peer);
            }
            Ok(())
        })
    }

    /// Makes a conversation visible to peers granted `project`.
    pub fn assign(&self, conversation: ConversationId, project: &str) -> anyhow::Result<()> {
        check_name(project)?;
        self.update(|grants| {
            let current = grants
                .conversations
                .entry(conversation)
                .or_insert_with(|| project.into());
            ensure!(
                current == project,
                "conversation belongs to another project"
            );
            Ok(())
        })
    }

    pub fn unassign(&self, conversation: ConversationId) -> anyhow::Result<()> {
        self.update(|grants| {
            grants
                .conversations
                .remove(&conversation)
                .context("conversation is not assigned")?;
            Ok(())
        })
    }

    /// Serializes writers with a lock file and replaces the file atomically.
    fn update(&self, change: impl FnOnce(&mut Grants) -> anyhow::Result<()>) -> anyhow::Result<()> {
        if let Some(parent) = self.path.parent().filter(|p| !p.as_os_str().is_empty()) {
            DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(parent)?;
        }
        let lock = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(self.path.with_extension("lock"))
            .context("cannot open the grants lock")?;
        lock.lock().context("cannot lock the grants file")?;

        let mut grants = self.load()?;
        change(&mut grants)?;

        let temporary = self.path.with_extension("tmp");
        match std::fs::remove_file(&temporary) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error.into()),
            _ => {}
        }
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temporary)?;
        file.write_all(&serde_json::to_vec_pretty(&grants)?)?;
        file.sync_all()?;
        std::fs::rename(&temporary, &self.path).context("cannot replace the grants file")?;
        // Make the rename durable, so a revocation survives power loss.
        let parent = self.path.parent().filter(|p| !p.as_os_str().is_empty());
        File::open(parent.unwrap_or(Path::new(".")))?.sync_all()?;
        Ok(())
    }
}

fn check_name(name: &str) -> anyhow::Result<()> {
    ensure!(
        !name.is_empty()
            && name.len() <= 64
            && name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte)),
        "names are 1 to 64 ASCII letters, digits, '.', '_' or '-'"
    );
    Ok(())
}
