//! 弹簧求解器。
//!
//! 参数按 iOS / SwiftUI 的语义表达：
//! - `response`：完成一次振荡的大致时长（秒），越小越快
//! - `damping_fraction`：阻尼比，1.0 = 临界阻尼（不过冲），< 1.0 = 有过冲
//!
//! 这两者换算成物理参数：
//! ```text
//! omega     = 2π / response
//! stiffness = omega²
//! damping   = 2 * damping_fraction * omega
//! ```
//!
//! 固定子步长积分，保证帧率波动时不炸。

/// iOS 默认交互动画的近似参数。
pub const IOS_RESPONSE: f32 = 0.35;
pub const IOS_DAMPING: f32 = 0.80;

/// Dock 图标放大的手感：稍快、略带过冲。
pub const DOCK_RESPONSE: f32 = 0.28;
pub const DOCK_DAMPING: f32 = 0.68;

const SUB_STEP: f32 = 1.0 / 240.0;
const MAX_STEP: f32 = 0.05;
const REST_EPS_VALUE: f32 = 0.0005;
const REST_EPS_VELOCITY: f32 = 0.005;

#[derive(Debug, Clone)]
pub struct Spring {
    value: f32,
    velocity: f32,
    target: f32,
    stiffness: f32,
    damping: f32,
    settled: bool,
}

impl Spring {
    pub fn new(value: f32) -> Self {
        let mut s = Self {
            value,
            velocity: 0.0,
            target: value,
            stiffness: 0.0,
            damping: 0.0,
            settled: true,
        };
        s.set_params(IOS_RESPONSE, IOS_DAMPING);
        s
    }

    pub fn with_params(value: f32, response: f32, damping_fraction: f32) -> Self {
        let mut s = Self::new(value);
        s.set_params(response, damping_fraction);
        s
    }

    /// 改参数。不会让已经静止的弹簧重新动起来。
    pub fn set_params(&mut self, response: f32, damping_fraction: f32) {
        let omega = std::f32::consts::TAU / response.max(0.01);
        self.stiffness = omega * omega;
        self.damping = 2.0 * damping_fraction.max(0.0) * omega;
    }

    /// 设置新目标。
    pub fn to(&mut self, target: f32) {
        if (self.target - target).abs() > f32::EPSILON {
            self.target = target;
            self.settled = false;
        }
    }

    /// 立刻跳到某个值，不产生动画。
    pub fn snap_to(&mut self, value: f32) {
        self.value = value;
        self.target = value;
        self.velocity = 0.0;
        self.settled = true;
    }

    /// 推进 `dt` 秒。返回 true 表示这帧值有变化，需要重绘。
    pub fn step(&mut self, dt: f32) -> bool {
        if self.settled {
            return false;
        }

        let mut remaining = dt.clamp(0.0, MAX_STEP);
        while remaining > 0.0 {
            let h = remaining.min(SUB_STEP);
            let accel = -self.stiffness * (self.value - self.target) - self.damping * self.velocity;
            self.velocity += accel * h;
            self.value += self.velocity * h;
            remaining -= h;
        }

        if (self.value - self.target).abs() < REST_EPS_VALUE
            && self.velocity.abs() < REST_EPS_VELOCITY
        {
            self.value = self.target;
            self.velocity = 0.0;
            self.settled = true;
            return false;
        }

        true
    }

    pub fn value(&self) -> f32 {
        self.value
    }

    pub fn target(&self) -> f32 {
        self.target
    }

    pub fn is_settled(&self) -> bool {
        self.settled
    }

    /// 距离静止还有多久（秒），用于决定是否继续跑帧。
    pub fn remaining_hint(&self) -> f32 {
        if self.settled {
            0.0
        } else {
            let omega = self.stiffness.sqrt().max(0.001);
            (1.0 / omega) * 4.0
        }
    }
}

/// 一组弹簧，方便整体推进。
#[derive(Debug, Default)]
pub struct SpringSet {
    springs: Vec<Spring>,
}

impl SpringSet {
    pub fn resize(&mut self, len: usize, initial: f32) {
        while self.springs.len() < len {
            self.springs.push(Spring::new(initial));
        }
        self.springs.truncate(len);
    }

    /// 推进所有弹簧，返回是否有任何变化。
    pub fn step(&mut self, dt: f32) -> bool {
        let mut dirty = false;
        for s in &mut self.springs {
            dirty |= s.step(dt);
        }
        dirty
    }

    pub fn any_moving(&self) -> bool {
        self.springs.iter().any(|s| !s.is_settled())
    }

    pub fn get(&self, index: usize) -> Option<&Spring> {
        self.springs.get(index)
    }

    pub fn get_mut(&mut self, index: usize) -> Option<&mut Spring> {
        self.springs.get_mut(index)
    }

    pub fn values(&self) -> impl Iterator<Item = f32> + '_ {
        self.springs.iter().map(|s| s.value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reaches_target_and_settles() {
        let mut s = Spring::with_params(0.0, 0.3, 0.8);
        s.to(1.0);
        let mut t = 0.0;
        while s.step(1.0 / 60.0) {
            t += 1.0 / 60.0;
            assert!(t < 5.0, "弹簧没有收敛");
        }
        assert!((s.value() - 1.0).abs() < 1e-3, "value = {}", s.value());
    }

    #[test]
    fn undershoot_when_underdamped() {
        let mut s = Spring::with_params(0.0, 0.3, 0.4);
        s.to(1.0);
        let mut peak: f32 = 0.0;
        while s.step(1.0 / 240.0) {
            peak = peak.max(s.value());
        }
        assert!(peak > 1.0, "欠阻尼应该有过冲，实际 peak = {peak}");
    }

    #[test]
    fn snap_does_not_animate() {
        let mut s = Spring::new(0.0);
        s.snap_to(5.0);
        assert!(!s.step(1.0 / 60.0));
        assert_eq!(s.value(), 5.0);
    }
}
