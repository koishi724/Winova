//! The entrance that every panel shares.
//!
//! Five panels — control centre, HUD, search, network and notifications — each
//! carried the same four lines: read the clock, cap the step, ask whether motion
//! is allowed, step the spring, clamp the result. Written five times, they had
//! already drifted: two of them never asked about reduce motion at all, so a
//! user who turned animations off still watched those two slide in.
//!
//! What stays with each panel is the visual mapping — which node moves, whether
//! it also scales, how far it travels. This owns the clock and nothing else.

use std::time::Instant;

use muelle_core::spring::Spring;

/// A panel's presence: 0 while it is gone, 1 once it has arrived.
pub(crate) struct PanelClock {
    last_frame: Instant,
    appear: Spring,
    omega: f32,
}

impl PanelClock {
    pub fn new(omega: f32) -> Self {
        Self {
            last_frame: Instant::now(),
            appear: Spring::at(0.0, omega),
            omega,
        }
    }

    /// The panel is asked for: it travels to 1.
    pub fn show(&mut self) {
        self.appear.target = 1.0;
    }

    /// The panel is dismissed: it travels back to 0.
    pub fn hide(&mut self) {
        self.appear.target = 0.0;
    }

    /// Opens from nothing, as if the panel had never been on screen.
    pub fn restart(&mut self) {
        self.restart_at(Instant::now());
    }

    /// Like [`Self::restart`], but the first frame counts from `since` — a
    /// panel that measures its entrance from the moment the key was pressed
    /// rather than the moment the window existed.
    pub fn restart_at(&mut self, since: Instant) {
        self.appear = Spring::at(0.0, self.omega);
        self.appear.target = 1.0;
        self.last_frame = since;
    }

    /// Advances one frame and returns the panel's presence, 0 to 1.
    pub fn advance(&mut self) -> f32 {
        let now = Instant::now();
        // A panel that was hidden for minutes would otherwise take one huge
        // step and land on its target before a single frame was drawn.
        let dt = (now - self.last_frame).as_secs_f32().min(0.05);
        self.last_frame = now;
        if muelle_shell::system::reduce_motion() {
            self.appear.snap();
        } else {
            self.appear.step(dt);
        }
        self.value()
    }

    /// Where the panel is right now, clamped to the unit interval.
    pub fn value(&self) -> f32 {
        self.appear.value.clamp(0.0, 1.0)
    }

    /// True while the panel is on its way in or already there — the state a
    /// caller checks to know whether a new song should reopen the card.
    pub fn opening(&self) -> bool {
        self.appear.target > 0.0
    }

    pub fn settled(&self) -> bool {
        self.appear.is_settled()
    }
}
