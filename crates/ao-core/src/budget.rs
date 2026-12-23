//! Money, prices and limits. Amounts are whole nano-dollars: every price per token is a whole
//! number of them, so sums are exact.

use std::fmt;
use std::iter::Sum;
use std::ops::{Add, AddAssign, Sub};
use std::time::Duration;

use serde::{Deserialize, Serialize};

const NANOS: i64 = 1_000_000_000;

/// An amount in US dollars, held as nano-dollars.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Usd(pub i64);

impl Usd {
    pub const ZERO: Usd = Usd(0);

    /// From dollars, rounded to the nearest nano-dollar. Out-of-range values saturate.
    #[must_use]
    #[allow(clippy::cast_possible_truncation)]
    pub fn from_dollars(d: f64) -> Self {
        Self((d * NANOS as f64).round() as i64)
    }

    #[must_use]
    #[allow(clippy::cast_precision_loss)]
    pub fn dollars(self) -> f64 {
        self.0 as f64 / NANOS as f64
    }

    #[must_use]
    pub fn min(self, o: Self) -> Self {
        Self(self.0.min(o.0))
    }
}

impl Add for Usd {
    type Output = Usd;
    fn add(self, o: Usd) -> Usd {
        Usd(self.0.saturating_add(o.0))
    }
}
impl AddAssign for Usd {
    fn add_assign(&mut self, o: Usd) {
        *self = *self + o;
    }
}
impl Sub for Usd {
    type Output = Usd;
    fn sub(self, o: Usd) -> Usd {
        Usd(self.0.saturating_sub(o.0))
    }
}
impl Sum for Usd {
    fn sum<I: Iterator<Item = Usd>>(i: I) -> Usd {
        i.fold(Usd::ZERO, Add::add)
    }
}
impl fmt::Display for Usd {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "${:.6}", self.dollars())
    }
}

/// What one model call used, as the provider reported it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    /// Input tokens that were neither read from nor written to the cache.
    pub input: u64,
    pub output: u64,
    #[serde(default)]
    pub cache_read: u64,
    #[serde(default)]
    pub cache_write: u64,
}

impl Usage {
    #[must_use]
    pub fn total(&self) -> u64 {
        self.input + self.output + self.cache_read + self.cache_write
    }
}

impl AddAssign for Usage {
    fn add_assign(&mut self, o: Usage) {
        self.input += o.input;
        self.output += o.output;
        self.cache_read += o.cache_read;
        self.cache_write += o.cache_write;
    }
}

/// Prices in dollars for a million tokens.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Price {
    pub input: f64,
    pub output: f64,
    pub cache_read: f64,
    pub cache_write: f64,
}

impl Price {
    /// `claude-opus-5-6`, first-party API, December 2026. A five-minute cache write costs a
    /// quarter more than plain input.
    pub const CLAUDE_OPUS_5_6: Price = Price {
        input: 4.0,
        output: 20.0,
        cache_read: 0.20,
        cache_write: 5.0,
    };
    pub const FREE: Price = Price {
        input: 0.0,
        output: 0.0,
        cache_read: 0.0,
        cache_write: 0.0,
    };

    fn of(tokens: u64, per_million: f64) -> Usd {
        // Dollars per million tokens is thousands of nano-dollars per token.
        let per_token = Usd::from_dollars(per_million / 1e6);
        Usd(per_token
            .0
            .saturating_mul(i64::try_from(tokens).unwrap_or(i64::MAX)))
    }

    #[must_use]
    pub fn cost(&self, u: &Usage) -> Usd {
        Self::of(u.input, self.input)
            + Self::of(u.output, self.output)
            + Self::of(u.cache_read, self.cache_read)
            + Self::of(u.cache_write, self.cache_write)
    }

    /// The most a call can cost: every input token at the dearest input price, and all of
    /// `max_tokens` generated.
    #[must_use]
    pub fn worst_case(&self, input_estimate: u64, max_tokens: u64) -> Usd {
        Self::of(
            input_estimate,
            self.input.max(self.cache_write).max(self.cache_read),
        ) + Self::of(max_tokens, self.output)
    }
}

/// What a run may use. Every limit is a ceiling for the run and everything it starts, except
/// `max_steps` and `wall_time`, which hold for the run alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Budget {
    pub usd: Usd,
    pub tokens: u64,
    pub max_steps: u32,
    pub max_tool_calls: u32,
    #[serde(with = "secs")]
    pub wall_time: Duration,
}

impl Default for Budget {
    fn default() -> Self {
        Self {
            usd: Usd(NANOS),
            tokens: 5_000_000,
            max_steps: 40,
            max_tool_calls: 200,
            wall_time: Duration::from_secs(20 * 60),
        }
    }
}

impl Budget {
    /// The tighter of the two in every dimension.
    #[must_use]
    pub fn tighten(&self, o: &Budget) -> Budget {
        Budget {
            usd: self.usd.min(o.usd),
            tokens: self.tokens.min(o.tokens),
            max_steps: self.max_steps.min(o.max_steps),
            max_tool_calls: self.max_tool_calls.min(o.max_tool_calls),
            wall_time: self.wall_time.min(o.wall_time),
        }
    }

    #[must_use]
    pub fn fits_in(&self, o: &Budget) -> bool {
        self.tighten(o) == *self
    }
}

mod secs {
    use std::time::Duration;

    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(d: &Duration, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_u64(d.as_secs())
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Duration, D::Error> {
        u64::deserialize(d).map(Duration::from_secs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_plan_example_costs_55_cents() {
        // PLAN.md 4.2: 20 steps, 2,000 new + 18,000 cached tokens in, 800 out.
        let step = Usage {
            input: 2_000,
            output: 800,
            cache_read: 18_000,
            cache_write: 0,
        };
        let run: Usd = (0..20).map(|_| Price::CLAUDE_OPUS_5_6.cost(&step)).sum();
        assert_eq!(run, Usd::from_dollars(0.16 + 0.072 + 0.32));
    }

    #[test]
    fn small_prices_are_exact() {
        // 0.20 USD per million tokens is 200 nano-dollars per token.
        let u = Usage {
            cache_read: 3,
            ..Usage::default()
        };
        assert_eq!(Price::CLAUDE_OPUS_5_6.cost(&u), Usd(600));
    }

    #[test]
    fn worst_case_covers_any_split_of_the_input() {
        let p = Price::CLAUDE_OPUS_5_6;
        for (input, read, write) in [(1000, 0, 0), (0, 1000, 0), (0, 0, 1000), (300, 300, 400)] {
            let u = Usage {
                input,
                output: 50,
                cache_read: read,
                cache_write: write,
            };
            assert!(p.cost(&u) <= p.worst_case(1000, 50));
        }
    }
}
