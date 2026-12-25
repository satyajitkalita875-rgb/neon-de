//! Idle sleep timer policy evaluator for `neon-shell`.
//!
//! Tracks compositor idle time, active inhibitors (Keep Awake, recording, media playback),
//! `logind` suspend capability, and monotonic-vs-wall-clock resume jumps so NEON DE sleeps
//! reliably once per idle period and never immediate-loops upon waking.

use std::time::{Duration, Instant, SystemTime};

/// Current desktop state sampled when deciding whether idle auto-sleep should trigger.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SleepCheckInput {
    pub timeout_secs: u64,
    pub compositor_idle_secs: u64,
    pub has_power_snapshot: bool,
    pub media_playing: bool,
    pub recording_active: bool,
    pub keep_awake_active: bool,
    pub can_suspend: bool,
}

/// Stateful idle-sleep monitor with wake-from-suspend and post-trigger cooldown protection.
#[derive(Debug, Clone)]
pub struct IdleSleepMonitor {
    last_mono: Instant,
    last_real: SystemTime,
    wake_baseline_idle_secs: u64,
    triggered_at: Option<Instant>,
    armed_after_trigger: bool,
}

impl Default for IdleSleepMonitor {
    fn default() -> Self {
        Self::new_at(Instant::now(), SystemTime::now())
    }
}

impl IdleSleepMonitor {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn new_at(now_mono: Instant, now_real: SystemTime) -> Self {
        Self {
            last_mono: now_mono,
            last_real: now_real,
            wake_baseline_idle_secs: 0,
            triggered_at: None,
            armed_after_trigger: false,
        }
    }

    /// Evaluates whether `InvokePowerAction("Suspend")` should fire right now.
    pub fn evaluate(
        &mut self,
        input: SleepCheckInput,
        now_mono: Instant,
        now_real: SystemTime,
    ) -> bool {
        let mono_elapsed = now_mono.saturating_duration_since(self.last_mono);
        let real_elapsed = now_real.duration_since(self.last_real).unwrap_or_default();
        self.last_mono = now_mono;
        self.last_real = now_real;

        // CLOCK_MONOTONIC (`Instant`) pauses across Linux S3/s2idle suspend whereas
        // CLOCK_REALTIME (`SystemTime`) keeps advancing. A >5s wall-clock jump relative
        // to monotonic time indicates system resume: rebase idle timing from now so a
        // lid/button wake never re-sleeps immediately from pre-sleep idle seconds.
        if real_elapsed > mono_elapsed + Duration::from_secs(5) {
            self.wake_baseline_idle_secs = input.compositor_idle_secs;
            self.armed_after_trigger = false;
        }

        // User input resets compositor idle to ~0; clear wake baseline and re-arm.
        if input.compositor_idle_secs < self.wake_baseline_idle_secs
            || (self.armed_after_trigger && input.compositor_idle_secs < 5)
        {
            self.wake_baseline_idle_secs = 0;
            self.armed_after_trigger = false;
        }

        if input.timeout_secs == 0 {
            self.armed_after_trigger = false;
            self.triggered_at = None;
            return false;
        }

        if self.armed_after_trigger {
            if let Some(t) = self.triggered_at
                && now_mono.saturating_duration_since(t) < Duration::from_secs(120)
            {
                return false;
            }
            // Only wait silently after a trigger unless resume jump or input resets it; if a
            // manual suspend inhibitor just dropped after >120s without sleep, allow one retry
            // only if still well past threshold.
            self.armed_after_trigger = false;
        }

        if !input.has_power_snapshot
            || !input.can_suspend
            || input.recording_active
            || input.keep_awake_active
            || input.media_playing
        {
            return false;
        }

        let effective_idle = input
            .compositor_idle_secs
            .saturating_sub(self.wake_baseline_idle_secs);
        if effective_idle >= input.timeout_secs {
            self.triggered_at = Some(now_mono);
            self.armed_after_trigger = true;
            return true;
        }

        false
    }
}

/// Current desktop state sampled when deciding whether idle auto-lock should trigger.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LockCheckInput {
    pub timeout_secs: u64,
    pub compositor_idle_secs: u64,
    pub already_locked: bool,
    pub media_playing: bool,
    pub recording_active: bool,
    pub keep_awake_active: bool,
}

/// Stateful idle auto-lock monitor preventing repeated lock calls within one idle stretch.
#[derive(Debug, Clone)]
pub struct IdleLockMonitor {
    last_mono: Instant,
    last_real: SystemTime,
    wake_baseline_idle_secs: u64,
    armed_after_trigger: bool,
}

impl Default for IdleLockMonitor {
    fn default() -> Self {
        Self::new_at(Instant::now(), SystemTime::now())
    }
}

impl IdleLockMonitor {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn new_at(now_mono: Instant, now_real: SystemTime) -> Self {
        Self {
            last_mono: now_mono,
            last_real: now_real,
            wake_baseline_idle_secs: 0,
            armed_after_trigger: false,
        }
    }

    /// Evaluates whether `IpcRequest::LockSession` should fire right now.
    pub fn evaluate(
        &mut self,
        input: LockCheckInput,
        now_mono: Instant,
        now_real: SystemTime,
    ) -> bool {
        let mono_elapsed = now_mono.saturating_duration_since(self.last_mono);
        let real_elapsed = now_real.duration_since(self.last_real).unwrap_or_default();
        self.last_mono = now_mono;
        self.last_real = now_real;

        if real_elapsed > mono_elapsed + Duration::from_secs(5) {
            self.wake_baseline_idle_secs = input.compositor_idle_secs;
            self.armed_after_trigger = false;
        }

        if input.compositor_idle_secs < self.wake_baseline_idle_secs
            || (self.armed_after_trigger && input.compositor_idle_secs < 5)
        {
            self.wake_baseline_idle_secs = 0;
            self.armed_after_trigger = false;
        }

        if input.timeout_secs == 0 || input.already_locked {
            if input.timeout_secs == 0 {
                self.armed_after_trigger = false;
            }
            return false;
        }

        if self.armed_after_trigger
            || input.recording_active
            || input.keep_awake_active
            || input.media_playing
        {
            return false;
        }

        let effective_idle = input
            .compositor_idle_secs
            .saturating_sub(self.wake_baseline_idle_secs);
        if effective_idle >= input.timeout_secs {
            self.armed_after_trigger = true;
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_input() -> SleepCheckInput {
        SleepCheckInput {
            timeout_secs: 300,
            compositor_idle_secs: 0,
            has_power_snapshot: true,
            media_playing: false,
            recording_active: false,
            keep_awake_active: false,
            can_suspend: true,
        }
    }

    #[test]
    fn disabled_timeout_never_triggers_suspend() {
        let m0 = Instant::now();
        let r0 = SystemTime::now();
        let mut mon = IdleSleepMonitor::new_at(m0, r0);
        let mut inp = base_input();
        inp.timeout_secs = 0;
        inp.compositor_idle_secs = 10_000;
        assert!(!mon.evaluate(inp, m0 + Duration::from_secs(5), r0 + Duration::from_secs(5)));
    }

    #[test]
    fn triggers_once_past_threshold_and_respects_resume_baseline() {
        let m0 = Instant::now();
        let r0 = SystemTime::now();
        let mut mon = IdleSleepMonitor::new_at(m0, r0);

        // Before threshold -> false
        let mut inp = base_input();
        inp.compositor_idle_secs = 299;
        assert!(!mon.evaluate(inp, m0 + Duration::from_secs(5), r0 + Duration::from_secs(5)));

        // At threshold -> triggers once
        inp.compositor_idle_secs = 300;
        assert!(mon.evaluate(inp, m0 + Duration::from_secs(10), r0 + Duration::from_secs(10)));

        // Still idle 10s later before sleep starts -> blocked by armed guard
        inp.compositor_idle_secs = 310;
        assert!(!mon.evaluate(inp, m0 + Duration::from_secs(20), r0 + Duration::from_secs(20)));

        // Laptop slept for 1 hour (wall-clock +3600s, monotonic +5s) and wakes via lid open
        // without libinput activity yet (`compositor_idle_secs == 315`). Must NOT re-sleep.
        inp.compositor_idle_secs = 315;
        assert!(!mon.evaluate(
            inp,
            m0 + Duration::from_secs(25),
            r0 + Duration::from_secs(3625),
        ));

        // 290s after wake without touching mouse (`315 + 290 = 605`) -> still < 300s post-wake
        inp.compositor_idle_secs = 605;
        assert!(!mon.evaluate(
            inp,
            m0 + Duration::from_secs(315),
            r0 + Duration::from_secs(3915),
        ));

        // Full 300s after wake (`315 + 300 = 615`) -> triggers cleanly again
        inp.compositor_idle_secs = 615;
        assert!(mon.evaluate(
            inp,
            m0 + Duration::from_secs(325),
            r0 + Duration::from_secs(3925),
        ));

        // User moves mouse (`compositor_idle_secs == 0`) -> baseline clears cleanly
        inp.compositor_idle_secs = 0;
        assert!(!mon.evaluate(
            inp,
            m0 + Duration::from_secs(330),
            r0 + Duration::from_secs(3930),
        ));
        inp.compositor_idle_secs = 300;
        assert!(mon.evaluate(
            inp,
            m0 + Duration::from_secs(630),
            r0 + Duration::from_secs(4230),
        ));
    }

    #[test]
    fn inhibitors_and_missing_capability_block_auto_sleep() {
        let m0 = Instant::now();
        let r0 = SystemTime::now();
        let mut mon = IdleSleepMonitor::new_at(m0, r0);
        let mut inp = base_input();
        inp.compositor_idle_secs = 900;

        for mut blocked in [inp; 5].into_iter().enumerate() {
            match blocked.0 {
                0 => blocked.1.keep_awake_active = true,
                1 => blocked.1.recording_active = true,
                2 => blocked.1.media_playing = true,
                3 => blocked.1.can_suspend = false,
                4 => blocked.1.has_power_snapshot = false,
                _ => unreachable!(),
            }
            assert!(!mon.evaluate(
                blocked.1,
                m0 + Duration::from_secs((blocked.0 as u64 + 1) * 5),
                r0 + Duration::from_secs((blocked.0 as u64 + 1) * 5),
            ));
        }
    }

    #[test]
    fn idle_lock_triggers_once_and_respects_lock_state_and_inhibitors() {
        let m0 = Instant::now();
        let r0 = SystemTime::now();
        let mut mon = IdleLockMonitor::new_at(m0, r0);
        let base = LockCheckInput {
            timeout_secs: 180,
            compositor_idle_secs: 180,
            already_locked: false,
            media_playing: false,
            recording_active: false,
            keep_awake_active: false,
        };
        assert!(!mon.evaluate(
            LockCheckInput {
                timeout_secs: 0,
                ..base
            },
            m0 + Duration::from_secs(5),
            r0 + Duration::from_secs(5),
        ));
        assert!(!mon.evaluate(
            LockCheckInput {
                already_locked: true,
                ..base
            },
            m0 + Duration::from_secs(10),
            r0 + Duration::from_secs(10),
        ));
        assert!(!mon.evaluate(
            LockCheckInput {
                media_playing: true,
                ..base
            },
            m0 + Duration::from_secs(15),
            r0 + Duration::from_secs(15),
        ));
        // Triggers once when unlocked & uninhibited
        assert!(mon.evaluate(base, m0 + Duration::from_secs(20), r0 + Duration::from_secs(20)));
        // Does not re-trigger while still idle
        assert!(!mon.evaluate(
            LockCheckInput {
                compositor_idle_secs: 190,
                ..base
            },
            m0 + Duration::from_secs(30),
            r0 + Duration::from_secs(30),
        ));
        // Re-arms after user activity
        assert!(!mon.evaluate(
            LockCheckInput {
                compositor_idle_secs: 0,
                ..base
            },
            m0 + Duration::from_secs(35),
            r0 + Duration::from_secs(35),
        ));
        assert!(mon.evaluate(base, m0 + Duration::from_secs(220), r0 + Duration::from_secs(220)));
    }
}
