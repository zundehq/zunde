//! The chain that makes a changed entry detectable (invariant 12, the
//! ledger's half).
//!
//! Every entry is stored with a hash of its own content, its place in the
//! ledger and the hash of the entry before it. Changing any stored entry
//! breaks the chain from that entry on.
//!
//! A chain does not detect entries cut off the end, or the whole ledger
//! replaced by an older copy. That needs the newest hash kept somewhere else
//! as well, which is decided in stage 4.

use sha2::{Digest, Sha256};

use super::entry::Entry;
use crate::framing;
use crate::hex;

/// The hash stored with one entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EntryHash([u8; 32]);

impl EntryHash {
    /// What the first entry carries as "the hash before": there is none.
    pub const BEFORE_FIRST: EntryHash = EntryHash([0; 32]);

    pub fn from_bytes(bytes: [u8; 32]) -> EntryHash {
        EntryHash(bytes)
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    pub fn to_hex(&self) -> String {
        hex::encode(&self.0)
    }
}

/// An entry as it is stored: with its place in the ledger and its two hashes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChainedEntry {
    /// The entry's place, counted from 1 with no gaps.
    pub sequence: u64,
    /// The hash of the entry before, or [`EntryHash::BEFORE_FIRST`].
    pub previous: EntryHash,
    pub hash: EntryHash,
    pub entry: Entry,
}

/// The hash an entry must be stored with.
pub fn hash_entry(previous: &EntryHash, sequence: u64, entry: &Entry) -> EntryHash {
    let content = entry.pieces();
    let mut pieces: Vec<&[u8]> = vec![b"ledger-entry-v2", previous.as_bytes()];
    let sequence = sequence.to_be_bytes();
    pieces.push(&sequence);
    pieces.extend(content.iter().map(Vec::as_slice));
    EntryHash(Sha256::digest(framing::join(&pieces)).into())
}

/// The first place where the stored ledger is not what was written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChainBroken {
    pub sequence: u64,
    pub why: &'static str,
}

/// Checks the whole ledger, oldest entry first. Returns how many entries
/// it holds.
pub fn check_chain<'a>(
    entries: impl IntoIterator<Item = &'a ChainedEntry>,
) -> Result<u64, ChainBroken> {
    let mut count: u64 = 0;
    let mut previous = EntryHash::BEFORE_FIRST;
    for stored in entries {
        let broken = |why| ChainBroken {
            sequence: stored.sequence,
            why,
        };
        let expected = count
            .checked_add(1)
            .ok_or_else(|| broken("too many entries to count"))?;
        if stored.sequence != expected {
            return Err(broken("an entry is missing or out of place"));
        }
        if stored.previous != previous {
            return Err(broken("the entry does not follow the one before it"));
        }
        if stored.hash != hash_entry(&previous, stored.sequence, &stored.entry) {
            return Err(broken("the entry's content does not match its hash"));
        }
        previous = stored.hash;
        count = expected;
    }
    Ok(count)
}
