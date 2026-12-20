use std::collections::BTreeMap;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, PoisonError};

use thiserror::Error;

/// Fixed latency bounds in seconds, including the 40 ms and 50 ms tick targets.
pub const LATENCY_BUCKETS_SECONDS: &[f64] = &[
    0.001, 0.005, 0.01, 0.025, 0.04, 0.05, 0.1, 0.25, 0.5, 1.0, 5.0, 10.0,
];

/// Invalid metric definitions or observations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum MetricError {
    /// Names use the ASCII identifier subset of Prometheus names.
    #[error("metric name must match [a-zA-Z_][a-zA-Z0-9_]*")]
    InvalidName,
    /// Another metric or one of its exported samples uses this name.
    #[error("duplicate metric or sample name")]
    DuplicateName,
    /// At least one finite, strictly increasing bound is required.
    #[error("invalid histogram bounds")]
    InvalidBounds,
    /// A non-finite value or arithmetic overflow would corrupt the histogram.
    #[error("histogram observation out of range")]
    InvalidObservation,
}

/// A monotonically increasing, saturating count. Clones share the same value.
#[derive(Clone, Debug)]
pub struct Counter(Arc<AtomicU64>);

impl Counter {
    /// Add a non-negative number of occurrences.
    pub fn increment(&self, amount: u64) {
        self.0
            .update(Relaxed, Relaxed, |n| n.saturating_add(amount));
    }
}

/// A snapshot of a quantity that can increase or decrease.
#[derive(Clone, Debug)]
pub struct Gauge(Arc<AtomicU64>);

impl Gauge {
    /// Replace the value exposed to scrapers. Use NaN for a missing reading.
    pub fn set(&self, value: f64) {
        self.0.store(value.to_bits(), Relaxed);
    }
}

/// A bounded distribution shared by all clones of this handle.
#[derive(Clone, Debug)]
pub struct Histogram {
    bounds: &'static [f64],
    samples: Arc<Mutex<Samples>>,
}

#[derive(Clone, Debug)]
struct Samples {
    // Each observation increments just one bin. Scrapes compute cumulative counts.
    bins: Vec<u64>,
    sum: f64,
    count: u64,
}

impl Histogram {
    /// Record a finite value. A rejected observation leaves the samples unchanged.
    pub fn observe(&self, value: f64) -> Result<(), MetricError> {
        let index = self.bounds.partition_point(|&bound| bound < value);
        let mut samples = self.samples.lock().unwrap_or_else(PoisonError::into_inner);
        let sum = samples.sum + value;
        if !sum.is_finite() || samples.count == u64::MAX {
            return Err(MetricError::InvalidObservation);
        }
        samples.sum = sum;
        samples.count += 1;
        if let Some(bin) = samples.bins.get_mut(index) {
            *bin += 1;
        }
        Ok(())
    }

    fn render(&self, name: &str, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Release the lock before formatting or invoking an external writer.
        let samples = self
            .samples
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        writeln!(f, "# TYPE {name} histogram")?;
        let mut count = 0;
        for (bound, bin) in self.bounds.iter().zip(samples.bins) {
            count += bin;
            writeln!(f, "{name}_bucket{{le=\"{bound}\"}} {count}")?;
        }
        writeln!(f, "{name}_bucket{{le=\"+Inf\"}} {}", samples.count)?;
        writeln!(f, "{name}_sum {}", samples.sum)?;
        writeln!(f, "{name}_count {}", samples.count)
    }
}

#[derive(Debug)]
enum Metric {
    Counter(Counter),
    Gauge(Gauge),
    Histogram(Histogram),
}

/// A process-local metric set. Register at startup and share handles with workers.
///
/// Only static names and fixed buckets are accepted. Retained memory is
/// proportional to the registered definitions, independent of sample volume.
#[derive(Debug, Default)]
pub struct Registry(BTreeMap<&'static str, Metric>);

impl Registry {
    /// Register a counter starting at zero.
    pub fn counter(&mut self, name: &'static str) -> Result<Counter, MetricError> {
        let counter = Counter(Arc::default());
        self.register(name, Metric::Counter(counter.clone()))?;
        Ok(counter)
    }

    /// Register a gauge. Scrapes report NaN until its first reading.
    pub fn gauge(&mut self, name: &'static str) -> Result<Gauge, MetricError> {
        let gauge = Gauge(Arc::new(AtomicU64::new(f64::NAN.to_bits())));
        self.register(name, Metric::Gauge(gauge.clone()))?;
        Ok(gauge)
    }

    /// Register inclusive upper bounds. The final +Inf bucket is automatic.
    pub fn histogram(
        &mut self,
        name: &'static str,
        bounds: &'static [f64],
    ) -> Result<Histogram, MetricError> {
        if bounds.is_empty()
            || !bounds.iter().all(|v| v.is_finite())
            || bounds.windows(2).any(|pair| pair[0] >= pair[1])
        {
            return Err(MetricError::InvalidBounds);
        }
        let histogram = Histogram {
            bounds,
            samples: Arc::new(Mutex::new(Samples {
                bins: vec![0; bounds.len()],
                sum: 0.0,
                count: 0,
            })),
        };
        self.register(name, Metric::Histogram(histogram.clone()))?;
        Ok(histogram)
    }

    fn register(&mut self, name: &'static str, metric: Metric) -> Result<(), MetricError> {
        if name.is_empty()
            || !name
                .bytes()
                .enumerate()
                .all(|(i, b)| b.is_ascii_alphabetic() || b == b'_' || (i > 0 && b.is_ascii_digit()))
        {
            return Err(MetricError::InvalidName);
        }
        if self.0.contains_key(name) {
            return Err(MetricError::DuplicateName);
        }
        for suffix in ["_bucket", "_count", "_sum"] {
            let base = name.strip_suffix(suffix).and_then(|base| self.0.get(base));
            if matches!(base, Some(Metric::Histogram(_)))
                || (matches!(metric, Metric::Histogram(_))
                    && self.0.contains_key(format!("{name}{suffix}").as_str()))
            {
                return Err(MetricError::DuplicateName);
            }
        }
        self.0.insert(name, metric);
        Ok(())
    }

    /// Render a [Prometheus text](https://prometheus.io/docs/instrumenting/exposition_formats/)
    /// snapshot for a protected endpoint with `text/plain; version=0.0.4`.
    pub fn render_prometheus(&self) -> String {
        self.to_string()
    }
}

impl fmt::Display for Registry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (name, metric) in &self.0 {
            match metric {
                Metric::Counter(counter) => {
                    writeln!(f, "# TYPE {name} counter")?;
                    writeln!(f, "{name} {}", counter.0.load(Relaxed))?;
                }
                Metric::Gauge(gauge) => {
                    writeln!(f, "# TYPE {name} gauge")?;
                    let value = f64::from_bits(gauge.0.load(Relaxed));
                    match value {
                        f64::INFINITY => writeln!(f, "{name} +Inf")?,
                        f64::NEG_INFINITY => writeln!(f, "{name} -Inf")?,
                        _ => writeln!(f, "{name} {value}")?,
                    }
                }
                Metric::Histogram(histogram) => histogram.render(name, f)?,
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_format_includes_cumulative_buckets_and_overflow() -> Result<(), MetricError> {
        let mut registry = Registry::default();
        let ticks = registry.counter("ticks_total")?;
        ticks.increment(3);
        ticks.increment(4);
        let gauge = registry.gauge("offset")?;
        assert!(registry.render_prometheus().contains("offset NaN\n"));
        gauge.set(-0.25);
        let latency = registry.histogram("latency", &[0.5, 1.0])?;
        for sample in [0.25, 0.5, 1.0, 3.0] {
            latency.observe(sample)?;
        }
        assert_eq!(
            latency.observe(f64::NAN),
            Err(MetricError::InvalidObservation)
        );
        assert_eq!(
            registry.render_prometheus(),
            r#"# TYPE latency histogram
latency_bucket{le="0.5"} 2
latency_bucket{le="1"} 3
latency_bucket{le="+Inf"} 4
latency_sum 4.75
latency_count 4
# TYPE offset gauge
offset -0.25
# TYPE ticks_total counter
ticks_total 7
"#
        );
        Ok(())
    }

    #[test]
    fn registration_checks_names_bounds_and_generated_samples() -> Result<(), MetricError> {
        let mut registry = Registry::default();
        for name in ["", "1tick", "t\nick", "a-b", "a{}"] {
            assert_eq!(registry.gauge(name).err(), Some(MetricError::InvalidName));
        }
        for bounds in [
            &[][..],
            &[1.0, 1.0],
            &[2.0, 1.0],
            &[f64::INFINITY],
            &[f64::NAN],
        ] {
            assert_eq!(
                registry.histogram("tick", bounds).err(),
                Some(MetricError::InvalidBounds)
            );
        }
        registry.histogram("tick", &[1.0])?;
        for name in ["tick", "tick_bucket", "tick_sum", "tick_count"] {
            assert_eq!(
                registry.counter(name).err(),
                Some(MetricError::DuplicateName)
            );
        }
        registry.gauge("duration_count")?;
        assert_eq!(
            registry.histogram("duration", &[1.0]).err(),
            Some(MetricError::DuplicateName)
        );
        Ok(())
    }

    #[test]
    fn concurrent_handles_share_updates() -> Result<(), MetricError> {
        let mut registry = Registry::default();
        let counter = registry.counter("workers_total")?;
        let latency = registry.histogram("latency", &[1.0])?;
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    for _ in 0..1000 {
                        counter.increment(1);
                        assert_eq!(latency.observe(1.0), Ok(()));
                    }
                });
            }
        });
        let text = registry.render_prometheus();
        assert!(text.contains("workers_total 4000\n"));
        assert!(text.contains("latency_bucket{le=\"1\"} 4000\n"));
        assert!(text.contains("latency_count 4000\n"));
        counter.increment(u64::MAX);
        assert!(
            registry
                .render_prometheus()
                .contains(&format!("workers_total {}\n", u64::MAX))
        );
        Ok(())
    }
}
