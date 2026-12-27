//! Host-side limits: which capabilities a host grants and how much one match may use.

use std::collections::BTreeSet;

use crate::Capability;

/// Per-match budgets. Exceeding fuel or memory ends only the offending match.
/// Call, effect and timer limits refuse the call with `limit-exceeded`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Budget {
    /// Fuel for one callback, roughly one unit per WebAssembly instruction.
    pub fuel_per_callback: u64,
    /// Linear memory of the instance in bytes.
    pub memory_bytes: usize,
    /// Table elements of the instance.
    pub table_elements: usize,
    /// Host calls during one callback.
    pub calls_per_callback: u32,
    /// Effects queued during one callback.
    pub effects_per_callback: usize,
    /// Bytes of one message or log line.
    pub text_bytes: usize,
    /// Pending timers of the match.
    pub timers: usize,
    /// Retained log lines of the match. Older lines are dropped.
    pub log_lines: usize,
}

impl Budget {
    /// One shared step can afford a full hit and down, the tick and a
    /// lifecycle callback. Cheap callbacks use only the fuel they spend.
    pub(crate) fn step_fuel(self) -> u64 {
        self.fuel_per_callback.saturating_mul(4)
    }
}

impl Default for Budget {
    fn default() -> Self {
        Self {
            fuel_per_callback: 20_000_000,
            memory_bytes: 64 << 20,
            table_elements: 20_000,
            calls_per_callback: 256,
            effects_per_callback: 64,
            text_bytes: 256,
            timers: 64,
            log_lines: 256,
        }
    }
}

/// What a game host permits, for example per distro or release channel.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HostPolicy {
    /// Capabilities a manifest may request. A build requesting or importing
    /// any other capability is rejected before play.
    pub permitted: BTreeSet<Capability>,
    /// Limits for every match.
    pub budget: Budget,
}

impl Default for HostPolicy {
    fn default() -> Self {
        Self {
            permitted: Capability::ALL.into_iter().collect(),
            budget: Budget::default(),
        }
    }
}
