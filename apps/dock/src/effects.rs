//! How much a frame may cost.
//!
//! Two settings look alike and answer different questions. `reduce_motion`
//! owns the clock: no transition interpolates at all. This module owns the
//! budget: a frame still animates, it just draws fewer and cheaper layers.
//! Keeping them apart is what makes both useful — a low-end machine can keep
//! its movement while giving up the blurred backdrop, and someone who dislikes
//! motion on a fast machine can keep every detail while everything stops.
//!
//! Energy saver needs no check of its own: `transparency_enabled` already
//! turns it into a solid surface, which is what the reduced tier would draw.

use std::sync::atomic::{AtomicU8, Ordering};

use muelle_config::Effects;
use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_REMOTESESSION};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tier {
    Full,
    Lite,
}

impl Tier {
    /// Blurred backdrops: Mica, the frosted dock, the panels. The most
    /// expensive thing the shell draws, and the first to go — the same colour
    /// is painted flat instead.
    #[must_use]
    pub fn materials(self) -> bool {
        matches!(self, Self::Full)
    }
}

const FULL: u8 = 0;
const LITE: u8 = 1;

/// Resolved once at start-up and again when the settings file changes, so the
/// many surfaces that ask "may I blur?" do not carry the tier around.
static TIER: AtomicU8 = AtomicU8::new(FULL);

#[must_use]
pub fn tier() -> Tier {
    if TIER.load(Ordering::Relaxed) == LITE {
        Tier::Lite
    } else {
        Tier::Full
    }
}

pub fn set(tier: Tier) {
    TIER.store(
        match tier {
            Tier::Full => FULL,
            Tier::Lite => LITE,
        },
        Ordering::Relaxed,
    );
}

/// The user's frosted-glass switch, minus what the tier refuses to pay for.
#[must_use]
pub fn blur(wanted: bool) -> bool {
    wanted && tier().materials()
}

/// What the choice means on this machine. `Full` and `Lite` are taken as
/// written — a manual pick always wins — while `Auto` gives up the budget when
/// every surface would be rasterised on the CPU (`WARP`) or the screen belongs
/// to a remote session.
///
/// It deliberately does not read the Windows "animation effects" option:
/// `motion_enabled` already does, and one system switch must not change two
/// settings at once.
#[must_use]
pub fn resolve(choice: Effects, hardware: bool) -> Tier {
    match choice {
        Effects::Full => Tier::Full,
        Effects::Lite => Tier::Lite,
        Effects::Auto if !hardware => Tier::Lite,
        Effects::Auto if remote_session() => Tier::Lite,
        Effects::Auto => Tier::Full,
    }
}

fn remote_session() -> bool {
    // SAFETY: a read-only system metric that takes no arguments.
    unsafe { GetSystemMetrics(SM_REMOTESESSION) != 0 }
}

#[cfg(test)]
mod tests {
    use super::{Tier, resolve};
    use muelle_config::Effects;

    #[test]
    fn a_manual_pick_ignores_the_machine() {
        assert_eq!(resolve(Effects::Full, false), Tier::Full);
        assert_eq!(resolve(Effects::Lite, true), Tier::Lite);
    }

    #[test]
    fn auto_gives_up_the_budget_on_a_software_rasteriser() {
        assert_eq!(resolve(Effects::Auto, false), Tier::Lite);
    }

    #[test]
    fn only_the_full_tier_pays_for_blur() {
        assert!(Tier::Full.materials());
        assert!(!Tier::Lite.materials());
    }
}
