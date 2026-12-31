//! Winova Extension Runtime v1 (`docs/extensions.md`).
//!
//! Hard contract:
//! - Extensions always run in separate child processes managed by a Win32 Job
//!   Object (`KILL_ON_JOB_CLOSE` + optional memory/process caps).
//! - The shell never `LoadLibrary`s extension code or exposes Rust structs.
//! - Control messages use length-prefixed UTF-8 JSON over a Named Pipe.
//! - Widget pixels use named shared memory (`BGRA8` premultiplied) so any
//!   language (Python, Node, Go, Rust, C#) can draw with zero native bindings.
//! - Certified ("已认证") trust badges are strictly verified per version
//!   `(id, version, sha256)` via Ed25519 signatures — never self-declared.

pub mod host;
pub mod manifest;
pub mod protocol;
pub mod registry;
pub mod scanner;
pub mod shm;
pub mod trust;

pub use host::{ExtState, ExtensionHost, FrameSnapshot};
pub use manifest::{ABI_VERSION, HotkeySpec, Manifest, SurfaceKind, SurfaceSpec};
pub use protocol::{ExtMessage, HostMessage, ScreenSize};
pub use registry::InstalledExtension;
pub use scanner::ScanReport;
pub use trust::{IndexEntry, IndexFile, SourceVisibility, TrustBadge};
