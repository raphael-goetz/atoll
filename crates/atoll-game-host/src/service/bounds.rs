//! Keep work bounded across the complete recipe, even if a nested recipe
//! repeatedly refers to the same step or returns a large value on every call.

use std::{io, time::Duration};

use serde::Serialize;
use serde_json::Value;

use super::{Budget, Delivery, Effect, Proposal, ServiceError};

// Match the checked folder's limit and bound the number of compilations too.
const COMPONENT_BYTES: usize = 8 << 20;
const INPUT_BYTES: usize = 1 << 20;
const OUTPUT_BYTES: usize = 256 << 10;
/// A row of a list is a small answer.
const ROW_FUEL: u64 = 2_000_000;

pub(super) struct Remaining {
    pub(super) time: Duration,
    pub(super) fuel: u64,
    code: usize,
    components: usize,
    calls: usize,
    bytes: usize,
    effects: usize,
}

impl Default for Remaining {
    fn default() -> Self {
        Self {
            time: Duration::from_secs(2),
            fuel: Budget::default().step_fuel(),
            code: COMPONENT_BYTES,
            components: 8,
            calls: 128,
            bytes: 4 << 20,
            effects: Budget::default().effects_per_callback,
        }
    }
}

impl Remaining {
    /// Room for one call about each entry of a list.
    pub(super) fn list(entries: usize) -> Self {
        let one = Self::default();
        Self {
            calls: one.calls.max(entries),
            fuel: one.fuel.max(ROW_FUEL.saturating_mul(entries as u64)),
            ..one
        }
    }

    pub(super) fn component(&mut self, size: usize) -> Result<(), ServiceError> {
        charge(&mut self.components, 1)?;
        charge(&mut self.code, size)
    }

    pub(super) fn input(&mut self, bytes: &[u8], d: &Delivery) -> Result<(), ServiceError> {
        if self.time.is_zero() {
            return Err(ServiceError::Timeout);
        }
        charge(&mut self.calls, 1)?;
        if self.fuel == 0
            || bytes.len() > COMPONENT_BYTES
            || d.state.len() > 256
            || d.facts.len() > 256
            || d.accounts.len() > 256
            || d.definitions.len() > 256
        {
            return Err(ServiceError::Limit);
        }
        charge(&mut self.bytes, size(d, INPUT_BYTES)?)?;
        if !is_object(&d.arguments)
            || !is_json(&d.trigger.body)
            || d.trigger.proof.as_ref().is_some_and(|p| !is_json(&p.body))
            || d.facts.iter().any(|f| !is_json(&f.value))
            || d.definitions.iter().any(|def| !is_json(&def.value))
            || d.state.iter().any(|s| {
                !is_object(&s.key) || s.value.as_deref().is_some_and(|value| !is_json(value))
            })
        {
            return Err(ServiceError::Input);
        }
        Ok(())
    }

    pub(super) fn output(&mut self, p: &Proposal) -> Result<(), ServiceError> {
        charge(&mut self.effects, p.changes.len())?;
        charge(&mut self.effects, p.effects.len())?;
        charge(&mut self.bytes, size(p, OUTPUT_BYTES)?)?;
        if !is_json(&p.output)
            || p.changes
                .iter()
                .any(|c| c.value.as_deref().is_some_and(|value| !is_json(value)))
            || p.effects.iter().any(|effect| match effect {
                Effect::Publish(event) => !is_json(&event.body),
                Effect::Request(action) => !is_json(&action.input),
                // The clock returns the alarm body as an opaque string.
                Effect::Wake(_)
                | Effect::Pay(_)
                | Effect::Transfer(_)
                | Effect::Reverse(_)
                | Effect::Notify(_) => false,
            })
        {
            return Err(ServiceError::Output);
        }
        Ok(())
    }
}

fn charge(left: &mut usize, amount: usize) -> Result<(), ServiceError> {
    *left = left.checked_sub(amount).ok_or(ServiceError::Limit)?;
    Ok(())
}

fn is_json(value: &str) -> bool {
    serde_json::from_str::<Value>(value).is_ok()
}

fn is_object(value: &str) -> bool {
    matches!(serde_json::from_str::<Value>(value), Ok(Value::Object(_)))
}

// Count all fields, including record keys, handles and nested messages,
// without building another copy of a potentially oversized payload.
fn size(value: &impl Serialize, limit: usize) -> Result<usize, ServiceError> {
    struct Count(usize);

    impl io::Write for Count {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0 = self
                .0
                .checked_sub(bytes.len())
                .ok_or(io::ErrorKind::FileTooLarge)?;
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    let mut counter = Count(limit);
    serde_json::to_writer(&mut counter, value).map_err(|_| ServiceError::Limit)?;
    Ok(limit - counter.0)
}
