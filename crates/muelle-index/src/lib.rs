//! The file index behind Winova's search.
//!
//! Three layers, deliberately independent of each other:
//!
//! * **names** — every file and folder on every volume, held as one flat array
//!   of entries plus a single shared string arena. This layer answers a query
//!   by scanning that arena, so it costs no disk at all and no maintenance
//!   beyond appending what changed.
//! * **snapshot** — the same array, written out and mapped back on the next
//!   start, so a boot does not have to re-read the MFT to know what exists.
//! * **journal** — the USN records that happened after the snapshot, which is
//!   how a file created ten seconds ago is findable.
//!
//! The text index — document bodies — is written separately and much later,
//! because it is the only part that has to live on disk per document.
//!
//! Nothing here touches the registry, the shell or the network. The MFT reader
//! lives in this crate but is only called by the index service, so the data
//! structures can be exercised without touching a real volume.

pub mod catalog;
pub mod journal;
pub mod mft;
pub mod query;
pub mod scan;
pub mod store;

pub use catalog::{
    Catalog, DIR, Entry, HIDDEN, NO_FID, NO_PARENT, SIZE_LARGE, SYNTHETIC, SYSTEM, fid_key,
    fid_record, fid_volume,
};
pub use journal::{Change, Position, catch_up};
pub use mft::{Event, read_volume};
pub use query::{Hit, search, search_with};
pub use scan::{Skip, Stats, walk};
pub use store::{Mapping, VolumeRecord};
