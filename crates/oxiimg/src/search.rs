use std::collections::BTreeMap;

use crate::error::OxiimgError;

/// Configuration for bounded interpolated perceptual rate-control search.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SearchConfig {
    /// Minimum acceptable perceptual score (default `80.5`).
    pub target_score: f64,
    /// Early-exit margin above `target_score` (default `0.75`).
    pub tolerance: f64,
    /// Lower quality bound (`0..=100`).
    pub q_min: u8,
    /// Upper quality bound (`0..=100`).
    pub q_max: u8,
    /// Maximum number of encoder probes to run (`1..=6`, default `4`).
    pub max_probes: usize,
}

impl Default for SearchConfig {
    fn default() -> Self {
        Self {
            target_score: 80.5,
            tolerance: 0.75,
            q_min: 20,
            q_max: 96,
            max_probes: 4,
        }
    }
}

impl SearchConfig {
    /// Validates search bounds and target score.
    ///
    /// # Errors
    ///
    /// Returns [`OxiimgError::InvalidParameter`] if parameters are invalid.
    pub fn validate(&self) -> Result<(), OxiimgError> {
        if !self.target_score.is_finite() || !(60.0..=99.0).contains(&self.target_score) {
            return Err(OxiimgError::InvalidParameter {
                name: "target_score",
                detail: format!(
                    "{} must be finite and within 60.0..=99.0",
                    self.target_score
                ),
            });
        }
        if !self.tolerance.is_finite() || self.tolerance < 0.0 {
            return Err(OxiimgError::InvalidParameter {
                name: "tolerance",
                detail: format!("{} must be finite and non-negative", self.tolerance),
            });
        }
        if self.q_min > self.q_max || self.q_max > 100 {
            return Err(OxiimgError::InvalidParameter {
                name: "q_min/q_max",
                detail: format!("invalid quality range {}..={}", self.q_min, self.q_max),
            });
        }
        if self.max_probes == 0 || self.max_probes > 6 {
            return Err(OxiimgError::InvalidParameter {
                name: "max_probes",
                detail: format!("{} must be within 1..=6", self.max_probes),
            });
        }
        Ok(())
    }
}

/// Output of one evaluated quality probe.
#[derive(Debug, Clone)]
pub struct ProbeOutcome<T> {
    /// Quality parameter tested (`0..=100`).
    pub quality: u8,
    /// Measured perceptual quality score.
    pub score: f64,
    /// Encoded output size in bytes.
    pub bytes_len: usize,
    /// Encoded artifact payload.
    pub payload: T,
}

/// Result of bounded interpolated perceptual quality search.
#[derive(Debug, Clone)]
pub struct SearchResult<T> {
    /// Selected probe: smallest byte output meeting `target_score`, or best available if unmet.
    pub best: ProbeOutcome<T>,
    /// True if `best.score >= config.target_score`.
    pub met_target: bool,
    /// Total number of unique probes executed.
    pub probes_used: usize,
    /// History of `(quality, score, bytes_len)` probes in execution order.
    pub history: Vec<(u8, f64, usize)>,
}

/// Computes the initial exponential quality guess for a SSIMULACRA2 target, clamped to `[q_min, q_max]`.
#[must_use]
pub fn initial_quality_guess(target: f64, q_min: u8, q_max: u8) -> u8 {
    let raw = (6.83 * (0.0282 * target).exp()).round();
    let clamped = raw.clamp(f64::from(q_min), f64::from(q_max));
    clamped as u8
}

/// Runs a bounded interpolated quality search targeting `config.target_score`.
///
/// The search starts from [`initial_quality_guess`], refines with linear interpolation at 2
/// points and quadratic (Lagrange) interpolation at 3 or more points clamped inside the active
/// `[lo, hi]` bracket, caches probes so no quality is evaluated twice, handles non-monotonic
/// regions gracefully, and selects the **smallest byte output whose score meets `target_score`**.
///
/// # Errors
///
/// Propagates validation errors or any error returned by `evaluate`.
pub fn search_quality<T, F>(
    config: &SearchConfig,
    mut evaluate: F,
) -> Result<SearchResult<T>, OxiimgError>
where
    F: FnMut(u8) -> Result<(f64, usize, T), OxiimgError>,
{
    config.validate()?;

    let mut cache: BTreeMap<u8, ProbeOutcome<T>> = BTreeMap::new();
    let mut history: Vec<(u8, f64, usize)> = Vec::with_capacity(config.max_probes);
    let mut lo = config.q_min;
    let mut hi = config.q_max;
    let mut next_q = initial_quality_guess(config.target_score, config.q_min, config.q_max);

    for step in 0..config.max_probes {
        if cache.contains_key(&next_q) {
            match pick_unprobed_in_bracket(lo, hi, &cache) {
                Some(candidate) => next_q = candidate,
                None => break,
            }
        }

        let (score, bytes_len, payload) = evaluate(next_q)?;
        history.push((next_q, score, bytes_len));
        cache.insert(
            next_q,
            ProbeOutcome {
                quality: next_q,
                score,
                bytes_len,
                payload,
            },
        );

        if score >= config.target_score {
            hi = hi.min(next_q);
            if score <= config.target_score + config.tolerance {
                break;
            }
        } else {
            lo = lo.max(next_q);
        }

        if step + 1 >= config.max_probes || lo >= hi {
            break;
        }

        // If this is the final probe and no probe met target yet, probe `q_max` directly so we
        // either satisfy the floor or prove the upper bound.
        let any_met = cache.values().any(|p| p.score >= config.target_score);
        if step + 2 == config.max_probes && !any_met && !cache.contains_key(&config.q_max) {
            next_q = config.q_max;
            continue;
        }

        next_q = propose_next_quality(config.target_score, lo, hi, &cache);
    }

    let probes_used = cache.len();
    let best_key = select_best_key(&cache, config.target_score);
    let best = cache
        .remove(&best_key)
        .ok_or_else(|| OxiimgError::Metric("search evaluated zero probes".to_owned()))?;
    let met_target = best.score >= config.target_score;

    Ok(SearchResult {
        best,
        met_target,
        probes_used,
        history,
    })
}

fn select_best_key<T>(cache: &BTreeMap<u8, ProbeOutcome<T>>, target: f64) -> u8 {
    let mut best_meeting: Option<&ProbeOutcome<T>> = None;
    let mut best_overall: Option<&ProbeOutcome<T>> = None;

    for probe in cache.values() {
        if probe.score >= target {
            best_meeting = match best_meeting {
                None => Some(probe),
                Some(curr) => {
                    if probe.bytes_len < curr.bytes_len
                        || (probe.bytes_len == curr.bytes_len && probe.score > curr.score)
                    {
                        Some(probe)
                    } else {
                        Some(curr)
                    }
                }
            };
        }
        best_overall = match best_overall {
            None => Some(probe),
            Some(curr) => {
                if probe.score > curr.score
                    || ((probe.score - curr.score).abs() < f64::EPSILON
                        && probe.bytes_len < curr.bytes_len)
                {
                    Some(probe)
                } else {
                    Some(curr)
                }
            }
        };
    }

    best_meeting
        .or(best_overall)
        .map_or(0, |probe| probe.quality)
}

fn propose_next_quality<T>(
    target: f64,
    lo: u8,
    hi: u8,
    cache: &BTreeMap<u8, ProbeOutcome<T>>,
) -> u8 {
    let mut points: Vec<(f64, f64)> = cache
        .values()
        .map(|p| (p.score, f64::from(p.quality)))
        .collect();
    points.sort_by(|a, b| a.0.total_cmp(&b.0));

    let estimate = match points.len() {
        0 => f64::from(midpoint(lo, hi)),
        1 => {
            let (s0, q0) = points[0];
            if s0 < target {
                f64::from(midpoint(q0 as u8, hi))
            } else {
                f64::from(midpoint(lo, q0 as u8))
            }
        }
        2 => linear_interp(target, points[0], points[1])
            .unwrap_or_else(|| f64::from(midpoint(lo, hi))),
        _ => {
            // Choose the 3 points closest to `target` in score space for quadratic interpolation.
            let mut nearest = points;
            nearest.sort_by(|a, b| (a.0 - target).abs().total_cmp(&(b.0 - target).abs()));
            quadratic_interp(target, nearest[0], nearest[1], nearest[2])
                .or_else(|| linear_interp(target, nearest[0], nearest[1]))
                .unwrap_or_else(|| f64::from(midpoint(lo, hi)))
        }
    };

    let rounded = estimate.round().clamp(f64::from(lo), f64::from(hi)) as u8;
    if !cache.contains_key(&rounded) {
        return rounded;
    }
    pick_unprobed_in_bracket(lo, hi, cache).unwrap_or(rounded)
}

fn linear_interp(target: f64, p0: (f64, f64), p1: (f64, f64)) -> Option<f64> {
    let ds = p1.0 - p0.0;
    if ds.abs() < 1e-6 {
        return None;
    }
    let val = p0.1 + (target - p0.0) * (p1.1 - p0.1) / ds;
    val.is_finite().then_some(val)
}

fn quadratic_interp(target: f64, p0: (f64, f64), p1: (f64, f64), p2: (f64, f64)) -> Option<f64> {
    let (x0, y0) = p0;
    let (x1, y1) = p1;
    let (x2, y2) = p2;
    let d0 = (x0 - x1) * (x0 - x2);
    let d1 = (x1 - x0) * (x1 - x2);
    let d2 = (x2 - x0) * (x2 - x1);
    if d0.abs() < 1e-6 || d1.abs() < 1e-6 || d2.abs() < 1e-6 {
        return None;
    }
    let l0 = ((target - x1) * (target - x2)) / d0;
    let l1 = ((target - x0) * (target - x2)) / d1;
    let l2 = ((target - x0) * (target - x1)) / d2;
    let val = y0 * l0 + y1 * l1 + y2 * l2;
    val.is_finite().then_some(val)
}

fn pick_unprobed_in_bracket<T>(
    lo: u8,
    hi: u8,
    cache: &BTreeMap<u8, ProbeOutcome<T>>,
) -> Option<u8> {
    let mid = midpoint(lo, hi);
    if !cache.contains_key(&mid) {
        return Some(mid);
    }
    let span = hi.saturating_sub(lo);
    for offset in 1..=span {
        if let Some(up) = mid.checked_add(offset)
            && up <= hi
            && !cache.contains_key(&up)
        {
            return Some(up);
        }
        if let Some(down) = mid.checked_sub(offset)
            && down >= lo
            && !cache.contains_key(&down)
        {
            return Some(down);
        }
    }
    None
}

#[inline]
const fn midpoint(lo: u8, hi: u8) -> u8 {
    lo + ((hi - lo) / 2)
}
