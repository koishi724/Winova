//! Following a volume's USN journal.
//!
//! The snapshot records how far into the journal it had read. Everything that
//! happened after that is a short list of records: this file, created; that
//! one, renamed; those, deleted. Applying them keeps the catalogue honest
//! without ever touching the MFT again — which matters because a rescan costs
//! six seconds and the journal usually costs none.
//!
//! # What is deliberately ignored
//!
//! Data changes, timestamps, security, extended attributes: none of them can
//! change whether a file is findable by name. Filtering them out in the driver
//! rather than by asking the kernel keeps the record stream complete, so the
//! position saved at the end of a batch is the true tail of the journal and no
//! record is ever skipped by a filter that a later version might have wanted.

use std::num::NonZeroUsize;

use usn_journal_rs::journal::{JournalIterOptions, UsnJournal};
use usn_journal_rs::volume::Volume;
use usn_journal_rs::{Usn, UsnError, UsnReason};

use crate::catalog::{DIR, HIDDEN, SYSTEM, fid_key};

/// Bytes per `FSCTL_READ_USN_JOURNAL` call.
///
/// Sixty-four kilobytes holds well over a thousand records and is only ever
/// held for the length of one batch, so the default is already the right size;
/// it is named here because a batch large enough to be worth reading once at
/// startup is a megabyte of records, and the buffer is reused for each call.
const BUFFER_BYTES: usize = 64 << 10;

/// Where a volume's journal had been read to.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Position {
    /// Which journal instance this position belongs to.
    pub journal_id: u64,
    /// The first USN the snapshot does not include.
    pub next_usn: u64,
}

/// One change worth applying to the catalogue.
///
/// Record numbers only: they are unique *per volume*, and the caller knows
/// which volume it asked about. [`key_for`] is what turns them into the
/// machine-wide keys the catalogue stores.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    /// Record number of the file that changed.
    pub record: u64,
    /// Record number of its containing directory, not resolved yet.
    pub parent_record: u64,
    /// The name after the change.
    pub name: String,
    /// Attribute bits for a new entry.
    pub flags: u16,
    /// Whether the file is gone rather than present.
    pub gone: bool,
}

/// What one read of the journal produced.
#[derive(Debug, Default)]
pub struct Read {
    /// Changes worth applying, in journal order.
    pub changes: Vec<Change>,
    /// Where the next read starts.
    pub position: Position,
    /// Whether the journal has moved past the snapshot: the volume threw its
    /// journal away, wrapped, or was never recorded. The caller has to rescan.
    pub stale: bool,
    /// Current size of the journal, used to decide when to snapshot again
    /// before the position wraps.
    pub journal_bytes: u64,
}

/// Read everything `volume`'s journal records after `from`.
///
/// `from == None` reports `stale`: nothing is known about the journal, so the
/// volume cannot be resumed and the caller must read the MFT instead.
///
/// # Errors
///
/// If the volume cannot be opened or its journal queried. A volume with no
/// journal gets one created, which is what makes the next read incremental.
pub fn catch_up(letter: char, from: Option<Position>) -> Result<Read, UsnError> {
    let volume = Volume::from_drive_letter(letter)?;
    let journal = UsnJournal::new(&volume);
    let data = journal.query_or_create()?;
    let journal_bytes = data.maximum_size;

    let Some(from) = from else {
        return Ok(Read {
            position: Position {
                journal_id: data.journal_id,
                next_usn: data.next_usn.get().max(0) as u64,
            },
            stale: true,
            journal_bytes,
            ..Read::default()
        });
    };

    // A journal that was deleted and recreated starts over at a low USN with a
    // new identifier, and one that wrapped no longer holds records as old as
    // the snapshot. Both mean the difference can no longer be replayed.
    let wrapped = from.next_usn < data.first_usn.get().max(0) as u64;
    if from.journal_id != data.journal_id || wrapped {
        return Ok(Read {
            position: Position {
                journal_id: data.journal_id,
                next_usn: data.next_usn.get().max(0) as u64,
            },
            stale: true,
            journal_bytes,
            ..Read::default()
        });
    }

    let options = JournalIterOptions::builder()
        .start_usn(Usn::new(from.next_usn as i64))
        .reason_mask(UsnReason::ALL)
        .wait_for_more(false)
        .buffer_bytes(NonZeroUsize::new(BUFFER_BYTES).unwrap_or(NonZeroUsize::MIN))
        .build()?;

    let mut read = Read {
        position: Position {
            journal_id: data.journal_id,
            next_usn: from.next_usn,
        },
        journal_bytes,
        ..Read::default()
    };
    for entry in journal.iter_with_options(options)? {
        let Ok(entry) = entry else { continue };
        // Advanced on every record, including the ones about data and
        // timestamps that this driver ignores: the position has to end up at
        // the true tail or the next read repeats the whole batch.
        read.position.next_usn = entry.usn.get().max(0) as u64;

        let reason = entry.reason;
        let gone = reason.contains(UsnReason::FILE_DELETE);
        let present = reason.intersects(
            UsnReason::FILE_CREATE | UsnReason::RENAME_NEW_NAME | UsnReason::HARD_LINK_CHANGE,
        );
        if !gone && !present {
            continue;
        }

        let Some(record) = narrow(entry.fid) else {
            continue;
        };
        let Some(parent_record) = narrow(entry.parent_fid) else {
            continue;
        };
        let name = entry.file_name.to_string_lossy().into_owned();
        if name.is_empty() {
            continue;
        }
        let mut flags = 0_u16;
        if entry.is_dir() {
            flags |= DIR;
        }
        if entry.is_hidden() {
            flags |= HIDDEN;
        }
        if entry.is_system() {
            flags |= SYSTEM;
        }
        read.changes.push(Change {
            record,
            parent_record,
            name,
            flags,
            gone,
        });
    }
    Ok(read)
}

/// The record number inside a file reference, however wide the reference is.
///
/// The same trap as in [`crate::mft`]: Windows 11 answers with 128-bit
/// identifiers whose upper half is zero, and the library's `as_u64` refuses
/// them, which once turned a readable volume into zero entries.
fn narrow(fid: usn_journal_rs::Fid) -> Option<u64> {
    let wide = fid.as_u128();
    let narrow = u64::try_from(wide).ok()?;
    Some(narrow_key(narrow))
}

/// Low 48 bits of a file reference, which is the record number.
fn narrow_key(reference: u64) -> u64 {
    reference & ((1 << 48) - 1)
}

/// Compose the volume-qualified key for a journal record's record number.
#[must_use]
pub fn key_for(volume: u8, record: u64) -> u64 {
    fid_key(volume, record)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn a_128_bit_identifier_still_yields_its_record_number() {
        let zero_extended = 0x0003_0000_0000_002A_u128;
        assert_eq!(
            narrow(usn_journal_rs::Fid::from_u128(zero_extended)),
            Some(0x2A)
        );
    }

    #[test]
    fn identifiers_wider_than_64_bits_are_dropped() {
        let wide = u128::from(u64::MAX) + 1;
        assert_eq!(narrow(usn_journal_rs::Fid::from_u128(wide)), None);
    }

    #[test]
    fn the_sequence_number_is_not_part_of_the_key() {
        // The same file, renamed, keeps its record number but its reference
        // may carry a different sequence after a delete and recreate.
        assert_eq!(narrow_key(0x0005_0000_0000_0005), 5);
        assert_eq!(narrow_key(0x00AB_0000_0000_0011), 0x11);
    }

    #[test]
    fn keys_are_qualified_by_volume() {
        assert_ne!(key_for(0, 12345), key_for(1, 12345));
        assert_eq!(key_for(2, 12345), fid_key(2, 12345));
    }

    #[test]
    fn a_missing_volume_reports_an_error_rather_than_a_stale_batch() {
        // Z: is not mounted anywhere this runs; the caller has to fall back to
        // a directory walk, not to an empty journal.
        assert!(catch_up('Z', None).is_err());
    }
}
