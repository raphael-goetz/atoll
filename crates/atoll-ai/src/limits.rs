//! Per-network token and cost budgets.
//!
//! Before sending a request, reserve the estimated
//! prompt plus the full `max_tokens` allowance, priced at the configured
//! rates. The owner of the [Ledger] performs the reservation in one
//! serialized write, so concurrent requests can never reserve more than the
//! remaining budget together. Settling replaces the reservation with the
//! reported usage, which can exceed the estimate and the budget. Without
//! a report the whole reservation stays charged and is marked uncertain.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{ProviderKind, Usage};

/// Prices in millionths of the operator's currency per 1,000 tokens.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Pricing {
    /// Price of 1,000 prompt tokens.
    #[serde(default)]
    pub prompt_micros_per_1k: u64,
    /// Price of 1,000 generated tokens.
    #[serde(default)]
    pub completion_micros_per_1k: u64,
}

impl Pricing {
    /// Cost of the given token counts, rounded up.
    pub fn cost(&self, prompt: u64, completion: u64) -> u64 {
        let part = |tokens: u64, price: u64| tokens.saturating_mul(price).div_ceil(1000);
        part(prompt, self.prompt_micros_per_1k)
            .saturating_add(part(completion, self.completion_micros_per_1k))
    }
}

/// Budgets and bounds for one network.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Limits {
    /// Most tokens one request may generate.
    pub max_completion_tokens: u32,
    /// Most prompt bytes one request may send.
    pub max_prompt_bytes: u32,
    /// Cumulative tokens across all requests.
    pub token_budget: u64,
    /// Cumulative cost in millionths. Zero disables remote providers.
    pub cost_budget_micros: u64,
    /// Model rounds per turn, including repairs.
    pub max_rounds: u8,
    /// Repair attempts after an invalid answer.
    pub max_repairs: u8,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_completion_tokens: 2048,
            max_prompt_bytes: 32 * 1024,
            token_budget: 200_000,
            cost_budget_micros: 0,
            max_rounds: 12,
            max_repairs: 2,
        }
    }
}

/// Why a request may not be sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum LimitError {
    /// A remote provider needs a cost budget above zero.
    #[error("Paid spending is disabled; set a cost budget to use a remote provider")]
    PaidSpendingDisabled,
    /// The token budget is exhausted.
    #[error("The network's token budget is exhausted")]
    Tokens,
    /// The cost budget is exhausted.
    #[error("The network's cost budget is exhausted")]
    Cost,
    /// The prompt is larger than one request may send.
    #[error("The prompt is too long")]
    Prompt,
}

/// Estimated size of one request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Estimate {
    /// Estimated prompt size in bytes.
    pub prompt_bytes: u64,
    /// Requested completion allowance.
    pub max_tokens: u32,
}

impl Estimate {
    /// Rough prompt tokens: one per four bytes, rounded up, at least one.
    pub fn prompt_tokens(&self) -> u64 {
        self.prompt_bytes.div_ceil(4).max(1)
    }
}

/// A reservation to settle once the request finishes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Reservation {
    /// Reserved tokens.
    pub tokens: u64,
    /// Reserved cost in millionths.
    pub cost_micros: u64,
}

/// Cumulative usage of one network.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Ledger {
    /// Tokens charged by settled requests.
    pub tokens_used: u64,
    /// Cost charged by settled requests.
    pub cost_used_micros: u64,
    /// Tokens held by requests in flight.
    pub tokens_reserved: u64,
    /// Cost held by requests in flight.
    pub cost_reserved_micros: u64,
    /// Cost of requests that may have been charged without a usage report.
    pub uncertain_micros: u64,
    /// Requests sent.
    pub requests: u64,
}

impl Ledger {
    /// Tokens still available.
    pub fn remaining_tokens(&self, limits: &Limits) -> u64 {
        limits
            .token_budget
            .saturating_sub(self.tokens_used.saturating_add(self.tokens_reserved))
    }

    /// Cost still available, in millionths.
    pub fn remaining_cost(&self, limits: &Limits) -> u64 {
        limits.cost_budget_micros.saturating_sub(
            self.cost_used_micros
                .saturating_add(self.cost_reserved_micros),
        )
    }

    /// Reserve the prompt estimate and completion allowance or refuse the request.
    pub fn reserve(
        &mut self,
        kind: ProviderKind,
        limits: &Limits,
        pricing: &Pricing,
        estimate: Estimate,
    ) -> Result<Reservation, LimitError> {
        if estimate.prompt_bytes > u64::from(limits.max_prompt_bytes) {
            return Err(LimitError::Prompt);
        }
        if kind == ProviderKind::Remote && limits.cost_budget_micros == 0 {
            return Err(LimitError::PaidSpendingDisabled);
        }
        let completion = u64::from(estimate.max_tokens.min(limits.max_completion_tokens));
        let tokens = estimate.prompt_tokens().saturating_add(completion);
        if tokens > self.remaining_tokens(limits) {
            return Err(LimitError::Tokens);
        }
        let cost_micros = match kind {
            ProviderKind::Local => 0,
            ProviderKind::Remote => pricing.cost(estimate.prompt_tokens(), completion),
        };
        if cost_micros > self.remaining_cost(limits) && kind == ProviderKind::Remote {
            return Err(LimitError::Cost);
        }
        self.tokens_reserved = self.tokens_reserved.saturating_add(tokens);
        self.cost_reserved_micros = self.cost_reserved_micros.saturating_add(cost_micros);
        self.requests = self.requests.saturating_add(1);
        Ok(Reservation {
            tokens,
            cost_micros,
        })
    }

    /// Replace a reservation with the reported usage. Reported usage above
    /// the reservation is charged in full; it can only exhaust the budget,
    /// never be refused after the fact. Without a report the reservation
    /// stays charged and is recorded as uncertain.
    pub fn settle(
        &mut self,
        kind: ProviderKind,
        pricing: &Pricing,
        reservation: Reservation,
        usage: Option<Usage>,
    ) -> u64 {
        self.tokens_reserved = self.tokens_reserved.saturating_sub(reservation.tokens);
        self.cost_reserved_micros = self
            .cost_reserved_micros
            .saturating_sub(reservation.cost_micros);
        let (tokens, cost) = match usage {
            Some(usage) => (
                usage.total(),
                match kind {
                    ProviderKind::Local => 0,
                    ProviderKind::Remote => {
                        pricing.cost(usage.prompt_tokens, usage.completion_tokens)
                    }
                },
            ),
            None => {
                self.uncertain_micros = self
                    .uncertain_micros
                    .saturating_add(reservation.cost_micros);
                (reservation.tokens, reservation.cost_micros)
            }
        };
        self.tokens_used = self.tokens_used.saturating_add(tokens);
        self.cost_used_micros = self.cost_used_micros.saturating_add(cost);
        cost
    }

    /// Release a reservation for a request that was never sent.
    pub fn release(&mut self, reservation: Reservation) {
        self.tokens_reserved = self.tokens_reserved.saturating_sub(reservation.tokens);
        self.cost_reserved_micros = self
            .cost_reserved_micros
            .saturating_sub(reservation.cost_micros);
        self.requests = self.requests.saturating_sub(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PRICE: Pricing = Pricing {
        prompt_micros_per_1k: 1000,
        completion_micros_per_1k: 2000,
    };

    fn estimate() -> Estimate {
        Estimate {
            prompt_bytes: 400,
            max_tokens: 100,
        }
    }

    #[test]
    fn paid_spending_defaults_to_zero() {
        let mut ledger = Ledger::default();
        let limits = Limits::default();
        assert_eq!(
            ledger.reserve(ProviderKind::Remote, &limits, &PRICE, estimate()),
            Err(LimitError::PaidSpendingDisabled)
        );
        assert!(
            ledger
                .reserve(ProviderKind::Local, &limits, &PRICE, estimate())
                .is_ok()
        );
    }

    #[test]
    fn reservations_never_exceed_the_cost_ceiling() {
        let limits = Limits {
            cost_budget_micros: 500,
            ..Limits::default()
        };
        // 100 prompt tokens cost 100, 100 completion tokens cost 200.
        let mut ledger = Ledger::default();
        let first = ledger
            .reserve(ProviderKind::Remote, &limits, &PRICE, estimate())
            .unwrap();
        assert_eq!(first.cost_micros, 300);
        // A second request in flight would exceed the ceiling together.
        assert_eq!(
            ledger.reserve(ProviderKind::Remote, &limits, &PRICE, estimate()),
            Err(LimitError::Cost)
        );
        let charged = ledger.settle(
            ProviderKind::Remote,
            &PRICE,
            first,
            Some(Usage {
                prompt_tokens: 50,
                completion_tokens: 10,
            }),
        );
        assert_eq!(charged, 70);
        assert_eq!(ledger.remaining_cost(&limits), 430);
        let second = ledger
            .reserve(ProviderKind::Remote, &limits, &PRICE, estimate())
            .unwrap();
        ledger.settle(ProviderKind::Remote, &PRICE, second, None);
        assert_eq!(ledger.uncertain_micros, 300);
        assert_eq!(
            ledger.reserve(ProviderKind::Remote, &limits, &PRICE, estimate()),
            Err(LimitError::Cost)
        );
    }

    #[test]
    fn reported_usage_can_exceed_the_budget_and_block_the_next_request() {
        let limits = Limits {
            cost_budget_micros: 300,
            ..Limits::default()
        };
        let mut ledger = Ledger::default();
        let held = ledger
            .reserve(ProviderKind::Remote, &limits, &PRICE, estimate())
            .unwrap();
        assert_eq!(held.cost_micros, 300);
        ledger.settle(
            ProviderKind::Remote,
            &PRICE,
            held,
            Some(Usage {
                prompt_tokens: 150,
                completion_tokens: 100,
            }),
        );
        assert_eq!(ledger.cost_used_micros, 350);
        assert_eq!(ledger.remaining_cost(&limits), 0);
        assert_eq!(
            ledger.reserve(ProviderKind::Remote, &limits, &PRICE, estimate()),
            Err(LimitError::Cost)
        );
    }

    #[test]
    fn token_and_prompt_limits_apply_to_local_models() {
        let limits = Limits {
            token_budget: 300,
            max_prompt_bytes: 1000,
            ..Limits::default()
        };
        let mut ledger = Ledger::default();
        let big = Estimate {
            prompt_bytes: 2000,
            max_tokens: 1,
        };
        assert_eq!(
            ledger.reserve(ProviderKind::Local, &limits, &PRICE, big),
            Err(LimitError::Prompt)
        );
        let held = ledger
            .reserve(ProviderKind::Local, &limits, &PRICE, estimate())
            .unwrap();
        assert_eq!(held.cost_micros, 0);
        assert_eq!(
            ledger.reserve(ProviderKind::Local, &limits, &PRICE, estimate()),
            Err(LimitError::Tokens)
        );
        ledger.release(held);
        assert_eq!(ledger, Ledger::default());
    }
}
