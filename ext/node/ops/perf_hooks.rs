// Copyright 2018-2026 the Deno authors. MIT license.

use std::cell::Cell;
use std::cell::RefCell;
use std::f64::consts::PI;
use std::sync::Arc;
use std::sync::Mutex;

use deno_core::GarbageCollected;
use deno_core::OpState;
use deno_core::op2;
use tokio::task::AbortHandle;

const EMPTY_HISTOGRAM_MIN: u64 = i64::MAX as u64;
const MAX_CBOR_DEPTH: usize = 16;

#[derive(Debug, thiserror::Error, deno_error::JsError)]
pub enum PerfHooksError {
  #[class(generic)]
  #[error("ERR_INVALID_ARG_VALUE: {0}")]
  InvalidArgValue(String),
  #[class(generic)]
  #[error("ERR_INVALID_STATE: {0}")]
  InvalidState(String),
}

fn now_ns() -> u64 {
  use std::time::Instant;
  thread_local! {
    static ORIGIN: Instant = Instant::now();
  }
  ORIGIN.with(|origin| origin.elapsed().as_nanos() as u64)
}

// ---------------------------------------------------------------------------
// Statistical special functions (ln_gamma, erfc, incomplete beta, Student's t)
// ---------------------------------------------------------------------------

fn ln_gamma(z: f64) -> f64 {
  // Lanczos approximation (g = 7, n = 9) accurate to ~15 digits.
  const P: [f64; 9] = [
    0.9999999999998099,
    676.5203681218851,
    -1259.1392167224028,
    771.3234287776531,
    -176.6150291621406,
    12.507343278686905,
    -0.13857109526572012,
    9.984369578019572e-6,
    1.5056327351493116e-7,
  ];
  if z < 0.5 {
    PI.ln() - (PI * z).sin().abs().ln() - ln_gamma(1.0 - z)
  } else {
    let zm1 = z - 1.0;
    let mut x = P[0];
    for (i, &c) in P.iter().enumerate().skip(1) {
      x += c / (zm1 + i as f64);
    }
    let t = zm1 + 7.5;
    0.5 * (2.0 * PI).ln() + (zm1 + 0.5) * t.ln() - t + x.ln()
  }
}

#[allow(
  clippy::excessive_precision,
  reason = "exact Cody (1969) published constants"
)]
fn erfc_approx(x: f64) -> f64 {
  // W. J. Cody (1969) rational Chebyshev approximation for erfc(x),
  // accurate to ~2e-16 relative across the entire f64 domain.
  if x.is_nan() {
    return x;
  }
  let ax = x.abs();
  if ax <= 0.46875 {
    const A: [f64; 5] = [
      3.16112374387056560e00,
      1.13864154151050156e02,
      3.77485237685302021e02,
      3.20937758913846947e03,
      1.85777706184603153e-1,
    ];
    const B: [f64; 4] = [
      2.36012909523441209e01,
      2.44024637934444173e02,
      1.28261652607737228e03,
      2.84423683343917062e03,
    ];
    let ysq = ax * ax;
    let mut xnum = A[4] * ysq;
    let mut xden = ysq;
    for i in 0..3 {
      xnum = (xnum + A[i]) * ysq;
      xden = (xden + B[i]) * ysq;
    }
    let erf_ax = ax * (xnum + A[3]) / (xden + B[3]);
    if x >= 0.0 { 1.0 - erf_ax } else { 1.0 + erf_ax }
  } else if ax <= 4.0 {
    const C: [f64; 9] = [
      5.64188496988670089e-1,
      8.88314979438837594e00,
      6.61191906371416295e01,
      2.98635138197400131e02,
      8.81952221241769090e02,
      1.71204761263407058e03,
      2.05107837782607147e03,
      1.23033935479799725e03,
      2.15311535474403846e-8,
    ];
    const D: [f64; 8] = [
      1.57449261107098347e01,
      1.17693950891312499e02,
      5.37181101862009858e02,
      1.62138957456669019e03,
      3.29079923573345963e03,
      4.36261909014324716e03,
      3.43936767414372164e03,
      1.23033935480374942e03,
    ];
    let mut xnum = C[8] * ax;
    let mut xden = ax;
    for i in 0..7 {
      xnum = (xnum + C[i]) * ax;
      xden = (xden + D[i]) * ax;
    }
    let res = (xnum + C[7]) / (xden + D[7]);
    let ysq = (ax * 16.0).trunc() / 16.0;
    let dl = (ax - ysq) * (ax + ysq);
    let res = (-ysq * ysq).exp() * (-dl).exp() * res;
    if x >= 0.0 { res } else { 2.0 - res }
  } else if ax <= 26.543 {
    const P: [f64; 6] = [
      3.05326634961232344e-1,
      3.60344899949804439e-1,
      1.25781726111229246e-1,
      1.60837851487422766e-2,
      6.58749161529837803e-4,
      1.63153871373020978e-2,
    ];
    const Q: [f64; 5] = [
      2.56852019228982242e00,
      1.87295284992346047e00,
      5.27905102951428412e-1,
      6.05183413124413191e-2,
      2.33520497626869185e-3,
    ];
    let ysq = 1.0 / (ax * ax);
    let mut xnum = P[5] * ysq;
    let mut xden = ysq;
    for i in 0..4 {
      xnum = (xnum + P[i]) * ysq;
      xden = (xden + Q[i]) * ysq;
    }
    let res = ysq * (xnum + P[4]) / (xden + Q[4]);
    let res = (0.56418958354775628695 - res) / ax;
    let ysq = (ax * 16.0).trunc() / 16.0;
    let dl = (ax - ysq) * (ax + ysq);
    let res = (-ysq * ysq).exp() * (-dl).exp() * res;
    if x >= 0.0 { res } else { 2.0 - res }
  } else if x >= 0.0 {
    0.0
  } else {
    2.0
  }
}

fn normal_cdf(z: f64) -> f64 {
  0.5 * erfc_approx(-z / std::f64::consts::SQRT_2)
}

fn normal_quantile(p: f64) -> f64 {
  // Peter John Acklam's rational approximation for inverse standard normal CDF.
  if p <= 0.0 {
    return f64::NEG_INFINITY;
  }
  if p >= 1.0 {
    return f64::INFINITY;
  }
  const A: [f64; 6] = [
    -3.969683028665376e+01,
    2.209460984245205e+02,
    -2.759285104469687e+02,
    1.38357751867269e+02,
    -3.066479806614716e+01,
    2.506628277459239e+00,
  ];
  const B: [f64; 5] = [
    -5.447609879822406e+01,
    1.615858368580409e+02,
    -1.556989798598866e+02,
    6.680131188771972e+01,
    -1.328068155288572e+01,
  ];
  const C: [f64; 6] = [
    -7.784894002430293e-03,
    -3.223964580411365e-01,
    -2.400758277161838e+00,
    -2.549732539343734e+00,
    4.374664141464968e+00,
    2.938163982698783e+00,
  ];
  const D: [f64; 4] = [
    7.784695709041462e-03,
    3.224671290700398e-01,
    2.445134137142996e+00,
    3.754408661907416e+00,
  ];
  const P_LOW: f64 = 0.02425;
  const P_HIGH: f64 = 1.0 - P_LOW;

  if p < P_LOW {
    let q = (-2.0 * p.ln()).sqrt();
    (((((C[0] * q + C[1]) * q + C[2]) * q + C[3]) * q + C[4]) * q + C[5])
      / ((((D[0] * q + D[1]) * q + D[2]) * q + D[3]) * q + 1.0)
  } else if p <= P_HIGH {
    let q = p - 0.5;
    let r = q * q;
    (((((A[0] * r + A[1]) * r + A[2]) * r + A[3]) * r + A[4]) * r + A[5]) * q
      / (((((B[0] * r + B[1]) * r + B[2]) * r + B[3]) * r + B[4]) * r + 1.0)
  } else {
    let q = (-2.0 * (1.0 - p).ln()).sqrt();
    -(((((C[0] * q + C[1]) * q + C[2]) * q + C[3]) * q + C[4]) * q + C[5])
      / ((((D[0] * q + D[1]) * q + D[2]) * q + D[3]) * q + 1.0)
  }
}

fn betacf(a: f64, b: f64, x: f64) -> f64 {
  const MAXIT: usize = 300;
  const EPS: f64 = 3e-15;
  const FPMIN: f64 = 1e-300;
  let qab = a + b;
  let qap = a + 1.0;
  let qam = a - 1.0;
  let mut c = 1.0;
  let mut d = 1.0 - qab * x / qap;
  if d.abs() < FPMIN {
    d = FPMIN;
  }
  d = 1.0 / d;
  let mut h = d;
  for m in 1..=MAXIT {
    let mf = m as f64;
    let m2 = 2.0 * mf;
    let aa = mf * (b - mf) * x / ((qam + m2) * (a + m2));
    d = 1.0 + aa * d;
    if d.abs() < FPMIN {
      d = FPMIN;
    }
    c = 1.0 + aa / c;
    if c.abs() < FPMIN {
      c = FPMIN;
    }
    d = 1.0 / d;
    h *= d * c;

    let aa = -(a + mf) * (qab + mf) * x / ((a + m2) * (qap + m2));
    d = 1.0 + aa * d;
    if d.abs() < FPMIN {
      d = FPMIN;
    }
    c = 1.0 + aa / c;
    if c.abs() < FPMIN {
      c = FPMIN;
    }
    d = 1.0 / d;
    let del = d * c;
    h *= del;
    if (del - 1.0).abs() < EPS {
      break;
    }
  }
  h
}

fn betainc_exact(a: f64, b: f64, x: f64) -> f64 {
  if x <= 0.0 {
    return 0.0;
  }
  if x >= 1.0 {
    return 1.0;
  }
  let log_bt = ln_gamma(a + b) - ln_gamma(a) - ln_gamma(b)
    + a * x.ln()
    + b * (1.0 - x).ln();
  let bt = log_bt.exp();
  if x < (a + 1.0) / (a + b + 2.0) {
    (bt * betacf(a, b, x) / a).clamp(0.0, 1.0)
  } else {
    (1.0 - bt * betacf(b, a, 1.0 - x) / b).clamp(0.0, 1.0)
  }
}

/// Beta CDF for QRDE: switches to the 3-term Edgeworth expansion when
/// `a * b / (a + b) >= 25_000.0` (matches Node.js v26.15.1 QRDE threshold
/// and matches R's `stats::pbeta` within 2e-8 relative tolerance).
fn betainc_qrde(a: f64, b: f64, x: f64) -> f64 {
  if x <= 0.0 {
    return 0.0;
  }
  if x >= 1.0 {
    return 1.0;
  }
  let ab_sum = a + b;
  let ab = a * b;
  if ab / ab_sum >= 25_000.0 {
    let mean = a / ab_sum;
    let sd = (ab / (ab_sum * ab_sum * (ab_sum + 1.0))).sqrt();
    let z = (x - mean) / sd;
    if z.abs() > 10.0 {
      return if z < 0.0 { 0.0 } else { 1.0 };
    }
    let ab_sqrt = ab.sqrt();
    let g1 = 2.0 * (b - a) * (ab_sum + 1.0).sqrt() / ((ab_sum + 2.0) * ab_sqrt);
    let g2 = 6.0 * ((a - b) * (a - b) * (ab_sum + 1.0) - ab * (ab_sum + 2.0))
      / (ab * (ab_sum + 2.0) * (ab_sum + 3.0));
    let phi_z = (-0.5 * z * z).exp() / (2.0 * PI).sqrt();
    let z2 = z * z;
    let corr = (g1 / 6.0) * (z2 - 1.0)
      + (g2 / 24.0) * z * (z2 - 3.0)
      + (g1 * g1 / 72.0) * z * (z2 * z2 - 10.0 * z2 + 15.0);
    return (normal_cdf(z) - phi_z * corr).clamp(0.0, 1.0);
  }
  betainc_exact(a, b, x)
}

/// Exact ratio `num / den` as `f64`, preserving 53-bit precision even when
/// `den > 2^53` (where `den as f64` would lose its low bits before dividing).
#[inline]
fn ratio_u64(num: u64, den: u64) -> f64 {
  if den <= (1u64 << 53) {
    (num as f64) / (den as f64)
  } else if num == 0 {
    0.0
  } else if num >= den {
    1.0
  } else {
    let scaled = (num as u128) << 62;
    let d = den as u128;
    let q = (scaled / d) as f64;
    let r = (scaled % d) as f64;
    (q + r / (den as f64)) * (1.0 / ((1u64 << 62) as f64))
  }
}

/// Two-tailed p-value for Student's t-distribution with `df` degrees of freedom.
fn student_t_two_tailed_p(t_abs: f64, df: f64) -> f64 {
  if t_abs == 0.0 {
    return 1.0;
  }
  if !t_abs.is_finite() {
    return 0.0;
  }
  let x = df / (df + t_abs * t_abs);
  betainc_exact(df * 0.5, 0.5, x)
}

/// Critical value `t` such that `P(|T_df| <= t) = confidence`.
fn student_t_critical(confidence: f64, df: f64) -> f64 {
  if df <= 0.0 {
    return f64::NAN;
  }
  // Exact closed form for df = 1 (Cauchy distribution).
  if (df - 1.0).abs() < 1e-12 {
    return (PI * confidence * 0.5).tan();
  }
  // Exact closed form for df = 2.
  if (df - 2.0).abs() < 1e-12 {
    let c2 = confidence * confidence;
    return (2.0 * c2 / (1.0 - c2)).sqrt();
  }
  let alpha = 1.0 - confidence;
  // Bracket `t` from below and above, expanding exponentially for extreme confidence.
  let mut lo = 0.0_f64;
  let mut hi = normal_quantile(1.0 - alpha * 0.5).abs().max(1.0);
  while student_t_two_tailed_p(hi, df) > alpha && hi < 1e150 {
    lo = hi;
    hi *= 2.0;
  }
  for _ in 0..100 {
    let mid = 0.5 * (lo + hi);
    if mid == lo || mid == hi {
      break;
    }
    if student_t_two_tailed_p(mid, df) > alpha {
      lo = mid;
    } else {
      hi = mid;
    }
  }
  0.5 * (lo + hi)
}

// ---------------------------------------------------------------------------
// HdrHistogram core (bit-exact with hdr_histogram_c / Node.js v26.15.1)
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct QrdeCache {
  generation: u64,
  buckets: Vec<(f64, f64, f64, u64)>, // (median_val, lo, hi, count)
}

#[derive(Clone)]
struct HdrHistogram {
  lowest: u64,
  highest: u64,
  figures: u8,
  unit_magnitude: u32,
  sub_bucket_half_count_magnitude: u32,
  sub_bucket_count: u64,
  sub_bucket_half_count: u64,
  counts_len: usize,
  counts: Vec<u64>,
  total_count: u64,
  min_raw: u64,
  max_raw: u64,
  exceeds: u64,
  reset_count: u64,
  norm_offset: i32,
  conversion_ratio: f64,
  ewma_alpha: f64,
  ewma_threshold: f64,
  ewma_initialized: bool,
  ewma_mean: f64,
  ewma_variance: f64,
  ewma_error_rate: f64,
  prev_delta_ns: Option<u64>,
  generation: u64,
  qrde_cache: Option<QrdeCache>,
}

impl HdrHistogram {
  fn new(
    lowest: u64,
    highest: u64,
    figures: u8,
    half_life: f64,
    threshold: f64,
  ) -> Result<Self, PerfHooksError> {
    if lowest < 1 || !(1..=5).contains(&figures) {
      return Err(PerfHooksError::InvalidArgValue(
        "Invalid histogram options".to_string(),
      ));
    }
    if highest > EMPTY_HISTOGRAM_MIN || highest < lowest.saturating_mul(2) {
      return Err(PerfHooksError::InvalidArgValue(
        "Invalid histogram bounds".to_string(),
      ));
    }
    let largest_single = 2u64 * 10u64.pow(figures as u32);
    let sub_bucket_count_magnitude =
      ((largest_single as f64).log2().ceil() as u32).max(1);
    let sub_bucket_half_count_magnitude = sub_bucket_count_magnitude - 1;
    let unit_magnitude = 63 - lowest.leading_zeros();
    if unit_magnitude + sub_bucket_half_count_magnitude > 61 {
      return Err(PerfHooksError::InvalidArgValue(
        "Histogram parameters exceed representable range".to_string(),
      ));
    }
    let sub_bucket_count = 1u64 << (sub_bucket_half_count_magnitude + 1);
    let sub_bucket_half_count = sub_bucket_count >> 1;

    let mut smallest_untrackable = sub_bucket_count << unit_magnitude;
    let mut buckets: u64 = 1;
    while smallest_untrackable <= highest {
      if smallest_untrackable > (1u64 << 62) {
        buckets += 1;
        break;
      }
      smallest_untrackable <<= 1;
      buckets += 1;
    }
    let counts_len = ((buckets + 1) * sub_bucket_half_count) as usize;
    let ewma_alpha = if half_life > 0.0 {
      1.0 - (-(2.0_f64.ln()) / half_life).exp()
    } else {
      0.0
    };

    Ok(Self {
      lowest,
      highest,
      figures,
      unit_magnitude,
      sub_bucket_half_count_magnitude,
      sub_bucket_count,
      sub_bucket_half_count,
      counts_len,
      counts: vec![0u64; counts_len],
      total_count: 0,
      min_raw: u64::MAX,
      max_raw: 0,
      exceeds: 0,
      reset_count: 0,
      norm_offset: 0,
      conversion_ratio: 1.0,
      ewma_alpha,
      ewma_threshold: threshold,
      ewma_initialized: false,
      ewma_mean: 0.0,
      ewma_variance: 0.0,
      ewma_error_rate: 0.0,
      prev_delta_ns: None,
      generation: 0,
      qrde_cache: None,
    })
  }

  #[inline]
  fn bucket_index(&self, value: u64) -> u32 {
    let shifted = value >> self.unit_magnitude;
    if shifted < self.sub_bucket_count {
      0
    } else {
      let pow2 = 63 - shifted.leading_zeros();
      pow2 - self.sub_bucket_half_count_magnitude
    }
  }

  #[inline]
  fn size_of_equivalent_value_range(&self, value: u64) -> u64 {
    let shift = self.bucket_index(value) + self.unit_magnitude;
    if shift >= 63 {
      1u64 << 62
    } else {
      1u64 << shift
    }
  }

  #[inline]
  fn lowest_equivalent(&self, value: u64) -> u64 {
    let size = self.size_of_equivalent_value_range(value);
    value & !(size - 1)
  }

  #[inline]
  fn highest_equivalent(&self, value: u64) -> u64 {
    let size = self.size_of_equivalent_value_range(value);
    self.lowest_equivalent(value).saturating_add(size - 1)
  }

  #[inline]
  fn median_equivalent(&self, value: u64) -> u64 {
    let size = self.size_of_equivalent_value_range(value);
    self.lowest_equivalent(value).saturating_add(size >> 1)
  }

  #[inline]
  fn counts_index(&self, value: u64) -> Option<usize> {
    let shifted = value >> self.unit_magnitude;
    let idx = if shifted < self.sub_bucket_count {
      shifted as usize
    } else {
      let pow2 = 63 - shifted.leading_zeros();
      let bucket = pow2 - self.sub_bucket_half_count_magnitude;
      let sub = (shifted >> bucket) as usize;
      (((bucket as usize) + 1) << self.sub_bucket_half_count_magnitude)
        + (sub - self.sub_bucket_half_count as usize)
    };
    if idx < self.counts_len {
      Some(idx)
    } else {
      None
    }
  }

  #[inline]
  fn value_from_index(&self, idx: usize) -> u64 {
    let mut bucket = (idx >> self.sub_bucket_half_count_magnitude) as isize - 1;
    let mut sub = (idx & (self.sub_bucket_half_count as usize - 1))
      + self.sub_bucket_half_count as usize;
    if bucket < 0 {
      sub -= self.sub_bucket_half_count as usize;
      bucket = 0;
    }
    (sub as u64) << ((bucket as u32) + self.unit_magnitude)
  }

  #[inline]
  fn update_ewma(&mut self, value: u64) {
    if self.ewma_alpha <= 0.0 {
      return;
    }
    let x = value as f64;
    let is_err = if self.ewma_threshold > 0.0 && x > self.ewma_threshold {
      1.0
    } else {
      0.0
    };
    if !self.ewma_initialized {
      self.ewma_mean = x;
      self.ewma_variance = 0.0;
      self.ewma_error_rate = is_err;
      self.ewma_initialized = true;
    } else {
      let diff = x - self.ewma_mean;
      let incr = self.ewma_alpha * diff;
      self.ewma_mean += incr;
      self.ewma_variance =
        (1.0 - self.ewma_alpha) * (self.ewma_variance + diff * incr);
      if self.ewma_threshold > 0.0 {
        self.ewma_error_rate = (1.0 - self.ewma_alpha) * self.ewma_error_rate
          + self.ewma_alpha * is_err;
      }
    }
  }

  fn record(&mut self, value: u64) {
    if value > self.highest {
      self.exceeds = self.exceeds.saturating_add(1);
      self.generation = self.generation.wrapping_add(1);
      return;
    }
    let Some(idx) = self.counts_index(value) else {
      self.exceeds = self.exceeds.saturating_add(1);
      self.generation = self.generation.wrapping_add(1);
      return;
    };
    self.counts[idx] = self.counts[idx].saturating_add(1);
    self.total_count = self.total_count.saturating_add(1);
    if value > 0 && value < self.min_raw {
      self.min_raw = value;
    }
    if value > self.max_raw {
      self.max_raw = value;
    }
    self.update_ewma(value);
    self.generation = self.generation.wrapping_add(1);
  }

  fn record_n(&mut self, value: u64, count: u64) {
    if count == 0 {
      return;
    }
    if value > self.highest {
      self.exceeds = self.exceeds.saturating_add(count);
      self.generation = self.generation.wrapping_add(1);
      return;
    }
    let Some(idx) = self.counts_index(value) else {
      self.exceeds = self.exceeds.saturating_add(count);
      self.generation = self.generation.wrapping_add(1);
      return;
    };
    self.counts[idx] = self.counts[idx].saturating_add(count);
    self.total_count = self.total_count.saturating_add(count);
    if value > 0 && value < self.min_raw {
      self.min_raw = value;
    }
    if value > self.max_raw {
      self.max_raw = value;
    }
    self.generation = self.generation.wrapping_add(1);
  }

  fn record_corrected(&mut self, value: u64, expected_interval: u64) {
    self.record(value);
    if expected_interval == 0 || value <= expected_interval {
      return;
    }
    let mut missing = value - expected_interval;
    while missing >= expected_interval {
      self.record(missing);
      missing -= expected_interval;
    }
  }

  fn record_delta(&mut self) {
    let now = now_ns();
    if let Some(prev) = self.prev_delta_ns {
      let delta = now.saturating_sub(prev);
      self.record(delta);
    }
    self.prev_delta_ns = Some(now);
  }

  fn same_layout(&self, other: &HdrHistogram) -> bool {
    self.lowest == other.lowest
      && self.highest == other.highest
      && self.figures == other.figures
      && self.norm_offset == other.norm_offset
  }

  fn recompute_bounds(&mut self) {
    let mut total: u64 = 0;
    let mut min_nz = u64::MAX;
    let mut max_v = 0u64;
    for (idx, &c) in self.counts.iter().enumerate() {
      if c > 0 {
        total = total.saturating_add(c);
        let v = self.value_from_index(idx);
        if v > 0 && v < min_nz {
          min_nz = v;
        }
        if v > max_v {
          max_v = v;
        }
      }
    }
    self.total_count = total;
    self.min_raw = min_nz;
    self.max_raw = max_v;
  }

  fn add(&mut self, other: &HdrHistogram) {
    if self.same_layout(other) {
      for i in 0..self.counts_len {
        let c = other.counts[i];
        if c > 0 {
          self.counts[i] = self.counts[i].saturating_add(c);
        }
      }
      self.total_count = self.total_count.saturating_add(other.total_count);
      if other.min_raw < self.min_raw {
        self.min_raw = other.min_raw;
      }
      if other.max_raw > self.max_raw {
        self.max_raw = other.max_raw;
      }
      self.exceeds = self.exceeds.saturating_add(other.exceeds);
    } else {
      for (idx, &c) in other.counts.iter().enumerate() {
        if c > 0 {
          let v = other.value_from_index(idx);
          if v >= self.lowest && v <= self.highest {
            self.record_n(v, c);
          }
        }
      }
      self.exceeds = self.exceeds.saturating_add(other.exceeds);
    }
    self.generation = self.generation.wrapping_add(1);
  }

  fn add_self(&mut self) {
    for i in 0..self.counts_len {
      let c = self.counts[i];
      if c > 0 {
        self.counts[i] = c.saturating_add(c);
      }
    }
    self.total_count = self.total_count.saturating_add(self.total_count);
    self.exceeds = self.exceeds.saturating_add(self.exceeds);
    self.generation = self.generation.wrapping_add(1);
  }

  fn subtract(&mut self, other: &HdrHistogram) {
    self.reset_count = self.reset_count.saturating_add(1);
    if self.same_layout(other) {
      for i in 0..self.counts_len {
        let oc = other.counts[i];
        if oc > 0 {
          self.counts[i] = self.counts[i].saturating_sub(oc);
        }
      }
    } else {
      for (idx, &oc) in other.counts.iter().enumerate() {
        if oc > 0 {
          let v = other.value_from_index(idx);
          if let Some(my_idx) = self.counts_index(v) {
            self.counts[my_idx] = self.counts[my_idx].saturating_sub(oc);
          }
        }
      }
    }
    self.exceeds = self.exceeds.saturating_sub(other.exceeds);
    self.recompute_bounds();
    self.generation = self.generation.wrapping_add(1);
  }

  fn subtract_self(&mut self) {
    self.reset_count = self.reset_count.saturating_add(1);
    self.counts.fill(0);
    self.total_count = 0;
    self.min_raw = u64::MAX;
    self.max_raw = 0;
    self.exceeds = 0;
    self.generation = self.generation.wrapping_add(1);
  }

  fn reset(&mut self) {
    self.counts.fill(0);
    self.total_count = 0;
    self.min_raw = u64::MAX;
    self.max_raw = 0;
    self.exceeds = 0;
    self.prev_delta_ns = None;
    self.ewma_initialized = false;
    self.ewma_mean = 0.0;
    self.ewma_variance = 0.0;
    self.ewma_error_rate = 0.0;
    self.reset_count = self.reset_count.saturating_add(1);
    self.generation = self.generation.wrapping_add(1);
    self.qrde_cache = None;
  }

  fn snapshot(&self) -> Self {
    let mut cloned = self.clone();
    cloned.qrde_cache = None;
    cloned
  }

  fn diff(&self, other: &HdrHistogram) -> Result<Self, PerfHooksError> {
    if !self.same_layout(other) {
      return Err(PerfHooksError::InvalidArgValue(
        "Histograms have incompatible layouts".to_string(),
      ));
    }
    if self.reset_count != other.reset_count {
      return Err(PerfHooksError::InvalidState(
        "Histogram was reset since snapshot".to_string(),
      ));
    }
    if self.exceeds < other.exceeds {
      return Err(PerfHooksError::InvalidArgValue(
        "Other histogram has greater exceeds count".to_string(),
      ));
    }
    let mut out =
      HdrHistogram::new(self.lowest, self.highest, self.figures, 0.0, 0.0)?;
    out.norm_offset = self.norm_offset;
    out.conversion_ratio = self.conversion_ratio;
    out.exceeds = self.exceeds - other.exceeds;
    for i in 0..self.counts_len {
      let a = self.counts[i];
      let b = other.counts[i];
      if a < b {
        return Err(PerfHooksError::InvalidArgValue(
          "Other histogram has greater bucket count".to_string(),
        ));
      }
      out.counts[i] = a - b;
    }
    out.recompute_bounds();
    Ok(out)
  }

  fn min(&self) -> u64 {
    if self.total_count == 0 {
      EMPTY_HISTOGRAM_MIN
    } else if self.counts[0] > 0 {
      0
    } else {
      self.lowest_equivalent(self.min_raw)
    }
  }

  fn max(&self) -> u64 {
    if self.total_count == 0 || self.max_raw == 0 {
      0
    } else {
      self.highest_equivalent(self.max_raw)
    }
  }

  fn mean(&self) -> f64 {
    if self.total_count == 0 {
      return f64::NAN;
    }
    let mut sum = 0.0_f64;
    for (idx, &c) in self.counts.iter().enumerate() {
      if c > 0 {
        let v = self.value_from_index(idx);
        let rep = if v == 0 {
          0.0
        } else {
          self.median_equivalent(v) as f64
        };
        sum += rep * (c as f64);
      }
    }
    sum / (self.total_count as f64)
  }

  fn variance_pop(&self, mean: f64) -> f64 {
    if self.total_count == 0 {
      return f64::NAN;
    }
    let mut sum_sq = 0.0_f64;
    for (idx, &c) in self.counts.iter().enumerate() {
      if c > 0 {
        let v = self.value_from_index(idx);
        let rep = if v == 0 {
          0.0
        } else {
          self.median_equivalent(v) as f64
        };
        let d = rep - mean;
        sum_sq += d * d * (c as f64);
      }
    }
    sum_sq / (self.total_count as f64)
  }

  fn stddev(&self) -> f64 {
    if self.total_count == 0 {
      return f64::NAN;
    }
    let m = self.mean();
    self.variance_pop(m).sqrt()
  }

  fn skewness(&self) -> f64 {
    if self.total_count < 3 {
      return 0.0;
    }
    let mean = self.mean();
    let sd = self.variance_pop(mean).sqrt();
    if sd == 0.0 || !sd.is_finite() {
      return 0.0;
    }
    let mut m3 = 0.0_f64;
    for (idx, &c) in self.counts.iter().enumerate() {
      if c > 0 {
        let v = self.value_from_index(idx);
        let rep = if v == 0 {
          0.0
        } else {
          self.median_equivalent(v) as f64
        };
        let z = (rep - mean) / sd;
        m3 += z * z * z * (c as f64);
      }
    }
    m3 / (self.total_count as f64)
  }

  fn kurtosis(&self) -> f64 {
    if self.total_count < 4 {
      return 0.0;
    }
    let mean = self.mean();
    let sd = self.variance_pop(mean).sqrt();
    if sd == 0.0 || !sd.is_finite() {
      return 0.0;
    }
    let mut m4 = 0.0_f64;
    for (idx, &c) in self.counts.iter().enumerate() {
      if c > 0 {
        let v = self.value_from_index(idx);
        let rep = if v == 0 {
          0.0
        } else {
          self.median_equivalent(v) as f64
        };
        let z = (rep - mean) / sd;
        let z2 = z * z;
        m4 += z2 * z2 * (c as f64);
      }
    }
    m4 / (self.total_count as f64) - 3.0
  }

  fn value_at_rank(&self, rank: u64) -> u64 {
    if self.total_count == 0 {
      return 0;
    }
    let target = rank.clamp(1, self.total_count);
    let mut cum: u64 = 0;
    for (idx, &c) in self.counts.iter().enumerate() {
      if c > 0 {
        cum = cum.saturating_add(c);
        if cum >= target {
          let v = self.value_from_index(idx);
          return if v == 0 {
            0
          } else {
            self.highest_equivalent(v)
          };
        }
      }
    }
    self.max()
  }

  fn percentile(&self, p: f64) -> u64 {
    if self.total_count == 0 {
      return 0;
    }
    let requested = ((p / 100.0) * (self.total_count as f64)).ceil();
    let rank = (requested as u64).max(1);
    self.value_at_rank(rank)
  }

  fn percentiles_flat(&self) -> Vec<f64> {
    let mut out = Vec::new();
    if self.total_count == 0 {
      out.push(100.0);
      out.push(0.0);
      return out;
    }
    let min_v = self.min();
    let max_v = self.max();
    out.push(0.0);
    out.push(min_v as f64);
    if self.total_count > 1 && min_v < max_v {
      let mut p = 50.0;
      while p < 100.0 {
        let val = self.percentile(p);
        out.push(p);
        out.push(val as f64);
        if val >= max_v {
          break;
        }
        p += (100.0 - p) / 2.0;
      }
    }
    out.push(100.0);
    out.push(max_v as f64);
    out
  }

  fn percentiles_at(&self, sorted_ps: &[f64]) -> Vec<f64> {
    let mut out = Vec::with_capacity(sorted_ps.len());
    if self.total_count == 0 {
      out.resize(sorted_ps.len(), 0.0);
      return out;
    }
    let mut idx = 0usize;
    let mut cum = 0u64;
    for &p in sorted_ps {
      let target = (((p / 100.0) * (self.total_count as f64)).ceil() as u64)
        .clamp(1, self.total_count);
      while cum < target && idx < self.counts_len {
        cum = cum.saturating_add(self.counts[idx]);
        idx += 1;
      }
      let res_idx = idx.saturating_sub(1);
      if res_idx < self.counts_len {
        let v = self.value_from_index(res_idx);
        let res = if v == 0 {
          0
        } else {
          self.highest_equivalent(v)
        };
        out.push(res as f64);
      } else {
        out.push(self.max() as f64);
      }
    }
    out
  }

  fn cdf(&self, value: f64) -> f64 {
    if self.total_count == 0 || value.is_nan() || value < 0.0 {
      return 0.0;
    }
    if value >= self.highest as f64 {
      return 1.0;
    }
    let v = value.floor() as u64;
    let max_idx = match self.counts_index(v) {
      Some(i) => i,
      None => return 1.0,
    };
    let mut cum: u64 = 0;
    for &c in self.counts.iter().take(max_idx + 1) {
      cum = cum.saturating_add(c);
    }
    (cum as f64) / (self.total_count as f64)
  }

  fn count_at(&self, value: f64) -> u64 {
    if self.total_count == 0
      || value.is_nan()
      || value < 0.0
      || value > self.highest as f64
    {
      return 0;
    }
    let v = value.floor() as u64;
    match self.counts_index(v) {
      Some(i) => self.counts[i],
      None => 0,
    }
  }

  fn linear_buckets(&self, step: u64) -> Vec<f64> {
    let mut out = Vec::new();
    if self.total_count == 0 || step == 0 {
      return out;
    }
    let mut bucket_top = step;
    let mut bucket_count: u64 = 0;
    let mut seen_total: u64 = 0;
    for (idx, &c) in self.counts.iter().enumerate() {
      if c == 0 {
        continue;
      }
      let v = self.value_from_index(idx);
      while v >= bucket_top {
        out.push(bucket_top as f64);
        out.push(bucket_count as f64);
        bucket_count = 0;
        bucket_top = bucket_top.saturating_add(step);
        if bucket_top == u64::MAX {
          break;
        }
      }
      bucket_count = bucket_count.saturating_add(c);
      seen_total = seen_total.saturating_add(c);
    }
    if bucket_count > 0 || seen_total > 0 {
      out.push(bucket_top as f64);
      out.push(bucket_count as f64);
    }
    out
  }

  fn log_buckets(&self, first_bucket: u64, base: f64) -> Vec<f64> {
    let mut out = Vec::new();
    if self.total_count == 0 || first_bucket == 0 || base <= 1.0 {
      return out;
    }
    let mut next_f = first_bucket as f64;
    let mut bucket_top = first_bucket;
    let mut bucket_count: u64 = 0;
    let mut seen_total: u64 = 0;
    for (idx, &c) in self.counts.iter().enumerate() {
      if c == 0 {
        continue;
      }
      let v = self.value_from_index(idx);
      while v >= bucket_top {
        out.push(bucket_top as f64);
        out.push(bucket_count as f64);
        bucket_count = 0;
        next_f *= base;
        let next_top = (next_f.ceil() as u64).max(bucket_top.saturating_add(1));
        if next_top == bucket_top {
          break;
        }
        bucket_top = next_top;
      }
      bucket_count = bucket_count.saturating_add(c);
      seen_total = seen_total.saturating_add(c);
    }
    if bucket_count > 0 || seen_total > 0 {
      out.push(bucket_top as f64);
      out.push(bucket_count as f64);
    }
    out
  }

  fn recorded_pairs(&self) -> Vec<(u64, u64)> {
    let mut out = Vec::new();
    for (idx, &c) in self.counts.iter().enumerate() {
      if c > 0 {
        let v = self.value_from_index(idx);
        let rep = if v == 0 { 0 } else { self.median_equivalent(v) };
        out.push((rep, c));
      }
    }
    out
  }

  fn ks_test(&self, other: &HdrHistogram) -> f64 {
    if self.total_count == 0 || other.total_count == 0 {
      return 0.0;
    }
    let a = self.recorded_pairs();
    let b = other.recorded_pairs();
    let n1 = self.total_count as f64;
    let n2 = other.total_count as f64;
    let (mut i, mut j) = (0usize, 0usize);
    let (mut c1, mut c2) = (0u64, 0u64);
    let mut max_d = 0.0_f64;
    while i < a.len() || j < b.len() {
      let next_val = match (a.get(i), b.get(j)) {
        (Some(&(va, _)), Some(&(vb, _))) => va.min(vb),
        (Some(&(va, _)), None) => va,
        (None, Some(&(vb, _))) => vb,
        (None, None) => break,
      };
      while i < a.len() && a[i].0 == next_val {
        c1 += a[i].1;
        i += 1;
      }
      while j < b.len() && b[j].0 == next_val {
        c2 += b[j].1;
        j += 1;
      }
      let d = ((c1 as f64) / n1 - (c2 as f64) / n2).abs();
      if d > max_d {
        max_d = d;
      }
    }
    max_d
  }

  fn mean_ci(&self, confidence: f64) -> [f64; 3] {
    if self.total_count == 0 {
      return [f64::NAN, f64::NAN, f64::NAN];
    }
    let mean = self.mean();
    if self.total_count < 2 {
      return [mean, f64::NAN, f64::NAN];
    }
    let n = self.total_count as f64;
    let var_pop = self.variance_pop(mean);
    if var_pop == 0.0 {
      return [mean, mean, mean];
    }
    let sample_var = var_pop * n / (n - 1.0);
    let se = (sample_var / n).sqrt();
    let df = n - 1.0;
    let t = student_t_critical(confidence, df);
    let margin = t * se;
    [mean, mean - margin, mean + margin]
  }

  fn welch_test(&self, other: &HdrHistogram, confidence: f64) -> [f64; 5] {
    if self.total_count < 2 || other.total_count < 2 {
      return [0.0, 0.0, 1.0, 0.0, 0.0];
    }
    let n1 = self.total_count as f64;
    let n2 = other.total_count as f64;
    let m1 = self.mean();
    let m2 = other.mean();
    let s1_sq = self.variance_pop(m1) * n1 / (n1 - 1.0);
    let s2_sq = other.variance_pop(m2) * n2 / (n2 - 1.0);
    let v1 = s1_sq / n1;
    let v2 = s2_sq / n2;
    let v_sum = v1 + v2;
    let diff = m1 - m2;
    if v_sum == 0.0 {
      return [0.0, 0.0, 1.0, diff, diff];
    }
    let se = v_sum.sqrt();
    let t_stat = diff / se;
    let denom = (v1 * v1) / (n1 - 1.0) + (v2 * v2) / (n2 - 1.0);
    let df = if denom > 0.0 {
      (v_sum * v_sum) / denom
    } else {
      n1 + n2 - 2.0
    };
    let p_val = student_t_two_tailed_p(t_stat.abs(), df);
    let t_crit = student_t_critical(confidence, df);
    let margin = t_crit * se;
    [t_stat, df, p_val, diff - margin, diff + margin]
  }

  fn mann_whitney_test(&self, other: &HdrHistogram) -> [f64; 3] {
    if self.total_count == 0 || other.total_count == 0 {
      return [0.0, 0.0, 1.0];
    }
    let a = self.recorded_pairs();
    let b = other.recorded_pairs();
    let n1 = self.total_count as f64;
    let n2 = other.total_count as f64;
    let n_total = n1 + n2;
    let (mut i, mut j) = (0usize, 0usize);
    let mut rank_start = 1.0_f64;
    let mut r1 = 0.0_f64;
    let mut tie_sum = 0.0_f64;
    while i < a.len() || j < b.len() {
      let next_val = match (a.get(i), b.get(j)) {
        (Some(&(va, _)), Some(&(vb, _))) => va.min(vb),
        (Some(&(va, _)), None) => va,
        (None, Some(&(vb, _))) => vb,
        (None, None) => break,
      };
      let mut cnt1 = 0.0_f64;
      let mut cnt2 = 0.0_f64;
      while i < a.len() && a[i].0 == next_val {
        cnt1 += a[i].1 as f64;
        i += 1;
      }
      while j < b.len() && b[j].0 == next_val {
        cnt2 += b[j].1 as f64;
        j += 1;
      }
      let t = cnt1 + cnt2;
      let avg_rank = rank_start + (t - 1.0) * 0.5;
      r1 += cnt1 * avg_rank;
      if t > 1.0 {
        tie_sum += t * t * t - t;
      }
      rank_start += t;
    }
    let u1 = r1 - n1 * (n1 + 1.0) * 0.5;
    let u2 = n1 * n2 - u1;
    let u_stat = u1.min(u2);
    let mu = n1 * n2 * 0.5;
    let denom = n_total * (n_total - 1.0);
    let var = if denom > 0.0 {
      (n1 * n2 / 12.0) * ((n_total + 1.0) - tie_sum / denom)
    } else {
      0.0
    };
    if var <= 0.0 {
      return [u_stat, 0.0, 1.0];
    }
    let z = (u1 - mu) / var.sqrt();
    let p = erfc_approx(z.abs() / std::f64::consts::SQRT_2);
    [u_stat, z, p]
  }

  fn cohens_d(&self, other: &HdrHistogram) -> f64 {
    if self.total_count == 0 || other.total_count == 0 {
      return 0.0;
    }
    let n1 = self.total_count as f64;
    let n2 = other.total_count as f64;
    let m1 = self.mean();
    let m2 = other.mean();
    let v1 = self.variance_pop(m1);
    let v2 = other.variance_pop(m2);
    let denom = n1 + n2 - 2.0;
    let pooled_var = if denom > 0.0 {
      (v1 * n1 + v2 * n2) / denom
    } else {
      (v1 + v2) * 0.5
    };
    let pooled_sd = pooled_var.sqrt();
    if pooled_sd == 0.0 || !pooled_sd.is_finite() {
      return 0.0;
    }
    (m1 - m2) / pooled_sd
  }

  fn cliffs_d(&self, other: &HdrHistogram) -> f64 {
    if self.total_count == 0 || other.total_count == 0 {
      return 0.0;
    }
    let a = self.recorded_pairs();
    let b = other.recorded_pairs();
    let mut gt = 0.0_f64;
    let mut lt = 0.0_f64;
    let mut j = 0usize;
    let mut b_less = 0.0_f64;
    let n2 = other.total_count as f64;
    for &(va, ca) in &a {
      while j < b.len() && b[j].0 < va {
        b_less += b[j].1 as f64;
        j += 1;
      }
      let mut b_eq = 0.0_f64;
      let mut k = j;
      while k < b.len() && b[k].0 == va {
        b_eq += b[k].1 as f64;
        k += 1;
      }
      let b_greater = n2 - b_less - b_eq;
      let caf = ca as f64;
      gt += caf * b_less;
      lt += caf * b_greater;
    }
    (gt - lt) / ((self.total_count as f64) * n2)
  }

  fn percentile_ci(&self, p: f64, confidence: f64) -> [f64; 3] {
    let val = self.percentile(p) as f64;
    if self.total_count < 2 {
      return [val, val, val];
    }
    let n = self.total_count as f64;
    let q = p / 100.0;
    let alpha = 1.0 - confidence;
    let z = normal_quantile(1.0 - alpha * 0.5);
    let sd = (n * q * (1.0 - q)).sqrt();
    let lo_rank = ((n * q - z * sd).floor() as i64)
      .clamp(1, self.total_count as i64) as u64;
    let hi_rank =
      ((n * q + z * sd).ceil() as i64).clamp(1, self.total_count as i64) as u64;
    let lower = self.value_at_rank(lo_rank) as f64;
    let upper = self.value_at_rank(hi_rank) as f64;
    [val, lower.min(val), upper.max(val)]
  }

  // -------------------------------------------------------------------------
  // CBOR v2 export & v1/v2 import (RFC 8949)
  // -------------------------------------------------------------------------

  fn export_cbor(&self) -> Vec<u8> {
    let mut buf = Vec::with_capacity(128);
    let has_ewma = self.ewma_alpha > 0.0;
    let map_len: u64 = if has_ewma { 12 } else { 11 };
    cbor_write_head(&mut buf, 5, map_len);
    // 0: version = 2
    cbor_write_uint(&mut buf, 0);
    cbor_write_uint(&mut buf, 2);
    // 1: lowest
    cbor_write_uint(&mut buf, 1);
    cbor_write_uint(&mut buf, self.lowest);
    // 2: highest
    cbor_write_uint(&mut buf, 2);
    cbor_write_uint(&mut buf, self.highest);
    // 3: figures
    cbor_write_uint(&mut buf, 3);
    cbor_write_uint(&mut buf, self.figures as u64);
    // 4: total_count
    cbor_write_uint(&mut buf, 4);
    cbor_write_uint(&mut buf, self.total_count);
    // 5: min_value (raw)
    cbor_write_uint(&mut buf, 5);
    let min_stored = if self.total_count == 0 {
      EMPTY_HISTOGRAM_MIN
    } else if self.counts[0] > 0 {
      0
    } else {
      self.min_raw
    };
    cbor_write_uint(&mut buf, min_stored);
    // 6: max_value (raw)
    cbor_write_uint(&mut buf, 6);
    cbor_write_uint(&mut buf, self.max_raw);
    // 7: normalizing_index_offset
    cbor_write_uint(&mut buf, 7);
    cbor_write_int(&mut buf, self.norm_offset as i64);
    // 8: conversion_ratio
    cbor_write_uint(&mut buf, 8);
    cbor_write_f64(&mut buf, self.conversion_ratio);
    // 9: counts_len
    cbor_write_uint(&mut buf, 9);
    cbor_write_uint(&mut buf, self.counts_len as u64);
    // 10: sparse delta-encoded counts
    cbor_write_uint(&mut buf, 10);
    let mut pairs: Vec<u64> = Vec::new();
    let mut prev_idx: Option<usize> = None;
    for (idx, &c) in self.counts.iter().enumerate() {
      if c > 0 {
        let delta = match prev_idx {
          None => idx as u64,
          Some(p) => (idx - p) as u64,
        };
        pairs.push(delta);
        pairs.push(c);
        prev_idx = Some(idx);
      }
    }
    cbor_write_head(&mut buf, 4, pairs.len() as u64);
    for v in pairs {
      cbor_write_uint(&mut buf, v);
    }
    // 11: optional EWMA map
    if has_ewma {
      cbor_write_uint(&mut buf, 11);
      cbor_write_head(&mut buf, 5, 5);
      cbor_write_uint(&mut buf, 0);
      cbor_write_f64(&mut buf, self.ewma_alpha);
      cbor_write_uint(&mut buf, 1);
      cbor_write_f64(&mut buf, self.ewma_mean);
      cbor_write_uint(&mut buf, 2);
      cbor_write_f64(&mut buf, self.ewma_variance);
      cbor_write_uint(&mut buf, 3);
      cbor_write_f64(&mut buf, self.ewma_error_rate);
      cbor_write_uint(&mut buf, 4);
      cbor_write_f64(&mut buf, self.ewma_threshold);
    }
    buf
  }

  fn import_cbor(data: &[u8]) -> Result<Self, PerfHooksError> {
    if data.is_empty() {
      return Err(PerfHooksError::InvalidArgValue(
        "Empty CBOR data".to_string(),
      ));
    }
    let mut cur = CborReader::new(data);
    let (major, map_len) = cur.read_head()?;
    if major != 5 {
      return Err(PerfHooksError::InvalidArgValue(
        "Expected CBOR map".to_string(),
      ));
    }

    let mut version: Option<u64> = None;
    let mut lowest: u64 = 1;
    let mut highest: u64 = 9_007_199_254_740_991;
    let mut figures: u64 = 3;
    let mut total_count: Option<u64> = None;
    let mut min_value: Option<u64> = None;
    let mut max_value: Option<u64> = None;
    let mut norm_offset: i64 = 0;
    let mut conversion_ratio: f64 = 1.0;
    let mut declared_counts_len: Option<u64> = None;
    let mut sparse_pairs: Option<Vec<(u64, u64)>> = None;
    let mut ewma_data: Option<(f64, f64, f64, f64, f64, bool)> = None;
    let mut saw_unknown_top_key = false;
    let mut saw_unknown_ewma_key = false;
    let mut seen_keys: u32 = 0;

    for _ in 0..map_len {
      let (km, k) = cur.read_head()?;
      if km != 0 {
        return Err(PerfHooksError::InvalidArgValue(
          "Map key must be unsigned integer".to_string(),
        ));
      }
      if k < 16 {
        let bit = 1u32 << k;
        if (seen_keys & bit) != 0 {
          return Err(PerfHooksError::InvalidArgValue(
            "Duplicate CBOR map key".to_string(),
          ));
        }
        seen_keys |= bit;
      }
      match k {
        0 => {
          let v = cur.read_uint()?;
          if v != 1 && v != 2 {
            return Err(PerfHooksError::InvalidArgValue(
              "Unsupported histogram CBOR version".to_string(),
            ));
          }
          version = Some(v);
        }
        1 => lowest = cur.read_uint()?,
        2 => highest = cur.read_uint()?,
        3 => {
          let f = cur.read_uint()?;
          if f > u32::MAX as u64 {
            return Err(PerfHooksError::InvalidArgValue(
              "figures out of u32 range".to_string(),
            ));
          }
          figures = f;
        }
        4 => total_count = Some(cur.read_uint()?),
        5 => min_value = Some(cur.read_uint()?),
        6 => max_value = Some(cur.read_uint()?),
        7 => {
          let v = cur.read_int_i64()?;
          if v < i32::MIN as i64 || v > i32::MAX as i64 {
            return Err(PerfHooksError::InvalidArgValue(
              "normalizingIndexOffset out of i32 range".to_string(),
            ));
          }
          norm_offset = v;
        }
        8 => conversion_ratio = cur.read_number_f64()?,
        9 => {
          let cl = cur.read_uint()?;
          if cl > i32::MAX as u64 {
            return Err(PerfHooksError::InvalidArgValue(
              "countsLen out of range".to_string(),
            ));
          }
          declared_counts_len = Some(cl);
        }
        10 => {
          let (am, alen) = cur.read_head()?;
          if am != 4 {
            return Err(PerfHooksError::InvalidArgValue(
              "counts must be CBOR array".to_string(),
            ));
          }
          if alen % 2 != 0 {
            return Err(PerfHooksError::InvalidArgValue(
              "counts array must have even length".to_string(),
            ));
          }
          if alen > cur.remaining() as u64 {
            return Err(PerfHooksError::InvalidArgValue(
              "counts array length exceeds remaining buffer".to_string(),
            ));
          }
          let n_pairs = (alen / 2) as usize;
          let mut pairs = Vec::with_capacity(n_pairs);
          for _ in 0..n_pairs {
            let delta = cur.read_uint()?;
            let count = cur.read_uint()?;
            if delta > i32::MAX as u64 {
              return Err(PerfHooksError::InvalidArgValue(
                "count index delta out of i32 range".to_string(),
              ));
            }
            if count > i64::MAX as u64 {
              return Err(PerfHooksError::InvalidArgValue(
                "bucket count out of i64 range".to_string(),
              ));
            }
            pairs.push((delta, count));
          }
          sparse_pairs = Some(pairs);
        }
        11 => {
          let (em, elen) = cur.read_head()?;
          if em != 5 {
            return Err(PerfHooksError::InvalidArgValue(
              "ewma must be CBOR map".to_string(),
            ));
          }
          let mut alpha = 0.0_f64;
          let mut mean = 0.0_f64;
          let mut var = 0.0_f64;
          let mut err_rate = 0.0_f64;
          let mut thresh = 0.0_f64;
          let mut seen_e: u32 = 0;
          for _ in 0..elen {
            let (ekm, ek) = cur.read_head()?;
            if ekm != 0 {
              return Err(PerfHooksError::InvalidArgValue(
                "ewma key must be unsigned integer".to_string(),
              ));
            }
            if ek < 16 {
              let bit = 1u32 << ek;
              if (seen_e & bit) != 0 {
                return Err(PerfHooksError::InvalidArgValue(
                  "Duplicate ewma key".to_string(),
                ));
              }
              seen_e |= bit;
            }
            match ek {
              0 => alpha = cur.read_number_f64()?,
              1 => mean = cur.read_number_f64()?,
              2 => var = cur.read_number_f64()?,
              3 => err_rate = cur.read_number_f64()?,
              4 => thresh = cur.read_number_f64()?,
              _ => {
                saw_unknown_ewma_key = true;
                cur.skip_value(0)?;
              }
            }
          }
          ewma_data = Some((alpha, mean, var, err_rate, thresh, seen_e != 0));
        }
        _ => {
          saw_unknown_top_key = true;
          cur.skip_value(0)?;
        }
      }
    }

    if cur.remaining() != 0 {
      return Err(PerfHooksError::InvalidArgValue(
        "Trailing bytes in CBOR data".to_string(),
      ));
    }

    let ver = version.unwrap_or(1);
    if ver == 1 && (saw_unknown_top_key || saw_unknown_ewma_key) {
      return Err(PerfHooksError::InvalidArgValue(
        "Unknown key in CBOR v1 payload".to_string(),
      ));
    }

    if !(1..=5).contains(&figures) {
      return Err(PerfHooksError::InvalidArgValue(
        "Invalid figures".to_string(),
      ));
    }
    let mut h = HdrHistogram::new(lowest, highest, figures as u8, 0.0, 0.0)?;
    if let Some(cl) = declared_counts_len
      && cl as usize != h.counts_len
    {
      return Err(PerfHooksError::InvalidArgValue(
        "countsLen does not match histogram layout".to_string(),
      ));
    }
    if norm_offset < 0 || (norm_offset as usize) >= h.counts_len {
      return Err(PerfHooksError::InvalidArgValue(
        "normalizingIndexOffset out of range".to_string(),
      ));
    }
    h.norm_offset = norm_offset as i32;
    h.conversion_ratio = conversion_ratio;

    let mut sum_counts: i64 = 0;
    if let Some(pairs) = sparse_pairs {
      let mut idx: usize = 0;
      for (i, (delta, count)) in pairs.into_iter().enumerate() {
        if i > 0 && delta == 0 {
          return Err(PerfHooksError::InvalidArgValue(
            "Sparse count indexes must be strictly increasing".to_string(),
          ));
        }
        idx = idx.checked_add(delta as usize).ok_or_else(|| {
          PerfHooksError::InvalidArgValue("Count index overflow".to_string())
        })?;
        if idx >= h.counts_len {
          return Err(PerfHooksError::InvalidArgValue(
            "Count index out of bounds".to_string(),
          ));
        }
        sum_counts = sum_counts.checked_add(count as i64).ok_or_else(|| {
          PerfHooksError::InvalidArgValue("Total count overflow".to_string())
        })?;
        h.counts[idx] = count;
      }
    }

    if let Some(tc) = total_count
      && tc != sum_counts as u64
    {
      return Err(PerfHooksError::InvalidArgValue(
        "totalCount does not match sum of counts".to_string(),
      ));
    }
    h.recompute_bounds();
    if h.total_count > 0 {
      if let Some(mv) = min_value
        && mv > 0
        && mv < EMPTY_HISTOGRAM_MIN
      {
        h.min_raw = mv;
      }
      if let Some(xv) = max_value
        && xv > 0
      {
        h.max_raw = xv;
      }
    }

    if let Some((alpha, mean, var, err_rate, thresh, _)) = ewma_data {
      h.ewma_alpha = alpha;
      h.ewma_mean = mean;
      h.ewma_variance = var;
      h.ewma_error_rate = err_rate;
      h.ewma_threshold = thresh;
      h.ewma_initialized = alpha > 0.0 && (h.total_count > 0 || mean != 0.0);
    }

    Ok(h)
  }

  // -------------------------------------------------------------------------
  // QRDE (Harrell-Davis Quantile-Respectful Density Estimation)
  // -------------------------------------------------------------------------

  fn extract_qrde_buckets(
    &mut self,
    use_cache: bool,
  ) -> Vec<(f64, f64, f64, u64)> {
    if use_cache
      && let Some(ref cache) = self.qrde_cache
      && cache.generation == self.generation
    {
      return cache.buckets.clone();
    }
    let mut buckets = Vec::new();
    let min_bound = self.lowest as f64;
    for (idx, &c) in self.counts.iter().enumerate() {
      if c > 0 {
        let v = self.value_from_index(idx);
        let lo = (self.lowest_equivalent(v) as f64 - 0.5).max(min_bound);
        let hi = self.highest_equivalent(v) as f64 + 0.5;
        let med = if v == 0 {
          0.0
        } else {
          self.median_equivalent(v) as f64
        };
        buckets.push((med, lo, hi, c));
      }
    }
    if use_cache {
      self.qrde_cache = Some(QrdeCache {
        generation: self.generation,
        buckets: buckets.clone(),
      });
    }
    buckets
  }

  fn prepare_qrde_snapshot(&mut self, use_cache: bool) -> Self {
    let total = self.total_count;
    let buckets = if total == 0 {
      Vec::new()
    } else {
      self.extract_qrde_buckets(use_cache)
    };
    Self {
      lowest: self.lowest,
      highest: self.highest,
      figures: self.figures,
      unit_magnitude: self.unit_magnitude,
      sub_bucket_half_count_magnitude: self.sub_bucket_half_count_magnitude,
      sub_bucket_count: self.sub_bucket_count,
      sub_bucket_half_count: self.sub_bucket_half_count,
      counts_len: 0,
      counts: Vec::new(),
      total_count: total,
      min_raw: u64::MAX,
      max_raw: 0,
      exceeds: 0,
      reset_count: 0,
      norm_offset: 0,
      conversion_ratio: 1.0,
      ewma_alpha: 0.0,
      ewma_threshold: 0.0,
      ewma_initialized: false,
      ewma_mean: 0.0,
      ewma_variance: 0.0,
      ewma_error_rate: 0.0,
      prev_delta_ns: None,
      generation: self.generation,
      qrde_cache: Some(QrdeCache {
        generation: self.generation,
        buckets,
      }),
    }
  }
}

fn qrde_compute_from_buckets(
  buckets: &[(f64, f64, f64, u64)],
  total: u64,
  boundaries: &[f64],
  dequantize_mode: u32,
) -> (Vec<f64>, Vec<f64>, u64, u32, u32) {
  if total == 0 || buckets.is_empty() {
    return (Vec::new(), Vec::new(), 0, 0, 0);
  }
  let bucket_count = buckets.len() as u32;
  let n = total as f64;
  let m = boundaries.len();
  let mut quantiles = Vec::with_capacity(m);
  let mut corrections: u32 = 0;

  for &p in boundaries {
    let q = if p <= 0.0 {
      let (med, lo, hi, cnt) = buckets[0];
      let width = hi - lo;
      let spread = (dequantize_mode == 2 && (cnt > 1 || width > 1.0))
        || (dequantize_mode == 1 && width > 1.0);
      if spread { lo } else { med }
    } else if p >= 1.0 {
      let (med, lo, hi, cnt) = buckets[buckets.len() - 1];
      let width = hi - lo;
      let spread = (dequantize_mode == 2 && (cnt > 1 || width > 1.0))
        || (dequantize_mode == 1 && width > 1.0);
      if spread { hi } else { med }
    } else {
      let a = (n + 1.0) * p;
      let b = (n + 1.0) * (1.0 - p);
      let mut sum = 0.0_f64;
      let mut cum: u64 = 0;
      let mut prev_u = 0.0_f64;
      let mut prev_cdf = 0.0_f64;
      let mut prev_cdf1 = 0.0_f64;

      for &(med, lo, hi, cnt) in buckets {
        let u0 = prev_u;
        let prev_cum = cum;
        cum = cum.saturating_add(cnt);
        let u1 = ratio_u64(cum, total);
        let width = hi - lo;
        let spread = (dequantize_mode == 2 && (cnt > 1 || width > 1.0))
          || (dequantize_mode == 1 && width > 1.0);

        // Use upper-tail incomplete beta when in the upper half to avoid
        // catastrophic cancellation on small upper-tail weights.
        let (w, cur_cdf) = if u0 > 0.5 && u1 > 0.5 {
          let tail0 = betainc_qrde(b, a, ratio_u64(total - prev_cum, total));
          let tail1 = betainc_qrde(b, a, ratio_u64(total - cum, total));
          ((tail0 - tail1).max(0.0), 1.0 - tail1)
        } else {
          let c1 = betainc_qrde(a, b, u1);
          ((c1 - prev_cdf).max(0.0), c1)
        };

        if spread {
          let (w1, cur_cdf1) = if u0 > 0.5 && u1 > 0.5 {
            let t0 =
              betainc_qrde(b, a + 1.0, ratio_u64(total - prev_cum, total));
            let t1 = betainc_qrde(b, a + 1.0, ratio_u64(total - cum, total));
            ((t0 - t1).max(0.0), 1.0 - t1)
          } else {
            let c1 = betainc_qrde(a + 1.0, b, u1);
            ((c1 - prev_cdf1).max(0.0), c1)
          };
          let w_u = p * w1;
          let du = u1 - u0;
          if du > 0.0 {
            let slope = width / du;
            sum += (lo - slope * u0) * w + slope * w_u;
          } else {
            sum += med * w;
          }
          prev_cdf1 = cur_cdf1;
        } else {
          sum += med * w;
          if dequantize_mode != 0 {
            prev_cdf1 = betainc_qrde(a + 1.0, b, u1);
          }
        }

        prev_u = u1;
        prev_cdf = cur_cdf;
      }
      sum
    };
    quantiles.push(q);
  }

  // Enforce monotonicity across boundary crossings (e.g. exact-to-asymptotic).
  for i in 1..quantiles.len() {
    if quantiles[i] < quantiles[i - 1] {
      quantiles[i] = quantiles[i - 1];
      corrections += 1;
    }
  }

  let mut densities = Vec::with_capacity(m.saturating_sub(1));
  for i in 0..m.saturating_sub(1) {
    let width = quantiles[i + 1] - quantiles[i];
    let mass = boundaries[i + 1] - boundaries[i];
    let density = if width <= 0.0 {
      f64::INFINITY
    } else {
      mass / width
    };
    densities.push(density);
  }

  (quantiles, densities, total, bucket_count, corrections)
}

// ---------------------------------------------------------------------------
// Minimal RFC 8949 CBOR encoder / decoder
// ---------------------------------------------------------------------------

fn cbor_write_head(buf: &mut Vec<u8>, major: u8, val: u64) {
  let m = major << 5;
  if val < 24 {
    buf.push(m | (val as u8));
  } else if val <= u8::MAX as u64 {
    buf.push(m | 24);
    buf.push(val as u8);
  } else if val <= u16::MAX as u64 {
    buf.push(m | 25);
    buf.extend_from_slice(&(val as u16).to_be_bytes());
  } else if val <= u32::MAX as u64 {
    buf.push(m | 26);
    buf.extend_from_slice(&(val as u32).to_be_bytes());
  } else {
    buf.push(m | 27);
    buf.extend_from_slice(&val.to_be_bytes());
  }
}

fn cbor_write_uint(buf: &mut Vec<u8>, val: u64) {
  cbor_write_head(buf, 0, val);
}

fn cbor_write_int(buf: &mut Vec<u8>, val: i64) {
  if val >= 0 {
    cbor_write_head(buf, 0, val as u64);
  } else {
    cbor_write_head(buf, 1, (-1 - val) as u64);
  }
}

fn cbor_write_f64(buf: &mut Vec<u8>, val: f64) {
  buf.push(0xfb);
  buf.extend_from_slice(&val.to_be_bytes());
}

struct CborReader<'a> {
  data: &'a [u8],
  pos: usize,
}

impl<'a> CborReader<'a> {
  fn new(data: &'a [u8]) -> Self {
    Self { data, pos: 0 }
  }

  fn remaining(&self) -> usize {
    self.data.len() - self.pos
  }

  fn read_bytes(&mut self, n: usize) -> Result<&'a [u8], PerfHooksError> {
    if self.remaining() < n {
      return Err(PerfHooksError::InvalidArgValue(
        "Unexpected end of CBOR data".to_string(),
      ));
    }
    let slice = &self.data[self.pos..self.pos + n];
    self.pos += n;
    Ok(slice)
  }

  fn read_head(&mut self) -> Result<(u8, u64), PerfHooksError> {
    let b = self.read_bytes(1)?[0];
    let major = b >> 5;
    let info = b & 0x1f;
    let arg = match info {
      0..=23 => info as u64,
      24 => self.read_bytes(1)?[0] as u64,
      25 => {
        let s = self.read_bytes(2)?;
        u16::from_be_bytes([s[0], s[1]]) as u64
      }
      26 => {
        let s = self.read_bytes(4)?;
        u32::from_be_bytes([s[0], s[1], s[2], s[3]]) as u64
      }
      27 => {
        let s = self.read_bytes(8)?;
        u64::from_be_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]])
      }
      _ => {
        return Err(PerfHooksError::InvalidArgValue(
          "Unsupported or invalid CBOR additional info".to_string(),
        ));
      }
    };
    Ok((major, arg))
  }

  fn read_uint(&mut self) -> Result<u64, PerfHooksError> {
    let (m, v) = self.read_head()?;
    if m != 0 {
      return Err(PerfHooksError::InvalidArgValue(
        "Expected CBOR unsigned integer".to_string(),
      ));
    }
    Ok(v)
  }

  fn read_int_i64(&mut self) -> Result<i64, PerfHooksError> {
    let (m, v) = self.read_head()?;
    match m {
      0 => {
        if v > i64::MAX as u64 {
          return Err(PerfHooksError::InvalidArgValue(
            "CBOR integer exceeds i64::MAX".to_string(),
          ));
        }
        Ok(v as i64)
      }
      1 => {
        if v > i64::MAX as u64 {
          return Err(PerfHooksError::InvalidArgValue(
            "CBOR negative integer exceeds i64::MIN".to_string(),
          ));
        }
        Ok(-1 - (v as i64))
      }
      _ => Err(PerfHooksError::InvalidArgValue(
        "Expected CBOR integer".to_string(),
      )),
    }
  }

  fn read_number_f64(&mut self) -> Result<f64, PerfHooksError> {
    if self.remaining() == 0 {
      return Err(PerfHooksError::InvalidArgValue(
        "Unexpected end of CBOR data".to_string(),
      ));
    }
    let b = self.data[self.pos];
    let major = b >> 5;
    let info = b & 0x1f;
    match major {
      0 => Ok(self.read_uint()? as f64),
      1 => Ok(self.read_int_i64()? as f64),
      7 => {
        self.pos += 1;
        match info {
          25 => {
            let s = self.read_bytes(2)?;
            Ok(f16_to_f64(u16::from_be_bytes([s[0], s[1]])))
          }
          26 => {
            let s = self.read_bytes(4)?;
            Ok(f32::from_be_bytes([s[0], s[1], s[2], s[3]]) as f64)
          }
          27 => {
            let s = self.read_bytes(8)?;
            Ok(f64::from_be_bytes([
              s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7],
            ]))
          }
          _ => Err(PerfHooksError::InvalidArgValue(
            "Expected CBOR float".to_string(),
          )),
        }
      }
      _ => Err(PerfHooksError::InvalidArgValue(
        "Expected CBOR number".to_string(),
      )),
    }
  }

  fn skip_value(&mut self, depth: usize) -> Result<(), PerfHooksError> {
    if self.remaining() == 0 {
      return Err(PerfHooksError::InvalidArgValue(
        "Unexpected end of CBOR data".to_string(),
      ));
    }
    let b = self.data[self.pos];
    let major = b >> 5;
    let info = b & 0x1f;
    if info >= 28 {
      return Err(PerfHooksError::InvalidArgValue(
        "Indefinite length or reserved CBOR item not supported".to_string(),
      ));
    }
    if major == 7 {
      self.pos += 1;
      match info {
        0..=23 => Ok(()),
        24 => {
          let _ = self.read_bytes(1)?;
          Ok(())
        }
        25 => {
          let _ = self.read_bytes(2)?;
          Ok(())
        }
        26 => {
          let _ = self.read_bytes(4)?;
          Ok(())
        }
        27 => {
          let _ = self.read_bytes(8)?;
          Ok(())
        }
        _ => Err(PerfHooksError::InvalidArgValue(
          "Invalid CBOR simple/float item".to_string(),
        )),
      }
    } else {
      let (m, arg) = self.read_head()?;
      match m {
        0 | 1 => Ok(()),
        2 | 3 => {
          if arg > self.remaining() as u64 {
            return Err(PerfHooksError::InvalidArgValue(
              "CBOR string truncated".to_string(),
            ));
          }
          let _ = self.read_bytes(arg as usize)?;
          Ok(())
        }
        4 => {
          if depth >= MAX_CBOR_DEPTH {
            return Err(PerfHooksError::InvalidArgValue(
              "CBOR nesting depth exceeded".to_string(),
            ));
          }
          if arg > self.remaining() as u64 {
            return Err(PerfHooksError::InvalidArgValue(
              "CBOR array truncated".to_string(),
            ));
          }
          for _ in 0..arg {
            self.skip_value(depth + 1)?;
          }
          Ok(())
        }
        5 => {
          if depth >= MAX_CBOR_DEPTH {
            return Err(PerfHooksError::InvalidArgValue(
              "CBOR nesting depth exceeded".to_string(),
            ));
          }
          if arg > (self.remaining() / 2) as u64 {
            return Err(PerfHooksError::InvalidArgValue(
              "CBOR map truncated".to_string(),
            ));
          }
          for _ in 0..arg {
            self.skip_value(depth + 1)?;
            self.skip_value(depth + 1)?;
          }
          Ok(())
        }
        6 => {
          if depth >= MAX_CBOR_DEPTH {
            return Err(PerfHooksError::InvalidArgValue(
              "CBOR nesting depth exceeded".to_string(),
            ));
          }
          self.skip_value(depth + 1)
        }
        _ => Err(PerfHooksError::InvalidArgValue(
          "Invalid CBOR major type".to_string(),
        )),
      }
    }
  }
}

fn f16_to_f64(bits: u16) -> f64 {
  let sign = ((bits >> 15) & 1) as u32;
  let exp = ((bits >> 10) & 0x1f) as i32;
  let frac = (bits & 0x3ff) as u32;
  let val = if exp == 0 {
    (frac as f64) * 2.0_f64.powi(-24)
  } else if exp == 31 {
    if frac == 0 { f64::INFINITY } else { f64::NAN }
  } else {
    (1.0 + (frac as f64) / 1024.0) * 2.0_f64.powi(exp - 15)
  };
  if sign != 0 { -val } else { val }
}

// ---------------------------------------------------------------------------
// EldHistogram (Event Loop Delay monitor backed by HdrHistogram + tokio task)
// ---------------------------------------------------------------------------

pub struct EldHistogram {
  inner: Arc<Mutex<HdrHistogram>>,
  fut: Cell<Option<AbortHandle>>,
  resolution_ms: u64,
  sample_per_iteration: bool,
  started: Cell<bool>,
  last_sample_ns: Cell<u64>,
}

impl Drop for EldHistogram {
  fn drop(&mut self) {
    if let Some(handle) = self.fut.take() {
      handle.abort();
    }
  }
}

// SAFETY: we're sure this can be GCed
unsafe impl GarbageCollected for EldHistogram {
  fn trace(&self, _visitor: &mut deno_core::v8::cppgc::Visitor) {}

  fn get_name(&self) -> &'static std::ffi::CStr {
    c"EldHistogram"
  }
}

#[op2]
impl EldHistogram {
  #[constructor]
  #[cppgc]
  pub fn new(
    resolution: f64,
    sample_per_iteration: bool,
    #[bigint] lowest: u64,
    #[bigint] highest: u64,
    #[smi] figures: u32,
  ) -> Result<EldHistogram, PerfHooksError> {
    let inner = HdrHistogram::new(lowest, highest, figures as u8, 0.0, 0.0)?;
    Ok(EldHistogram {
      inner: Arc::new(Mutex::new(inner)),
      fut: Cell::new(None),
      resolution_ms: resolution.max(1.0) as u64,
      sample_per_iteration,
      started: Cell::new(false),
      last_sample_ns: Cell::new(0),
    })
  }

  #[fast]
  fn enable(&self) -> bool {
    if self.started.get() {
      return false;
    }
    if self.sample_per_iteration {
      self.last_sample_ns.set(now_ns());
      self.started.set(true);
      return true;
    }
    let ht = Arc::clone(&self.inner);
    let resolution_ms = self.resolution_ms;
    let task = tokio::spawn(async move {
      // Sleep in chunks of at most 1 day so huge resolutions (e.g. 2**32+1 ms)
      // never exceed tokio's timer wheel limit or truncate to 32 bits.
      async fn sleep_ms_long(mut ms: u64) {
        const MAX_CHUNK_MS: u64 = 86_400_000;
        while ms > 0 {
          let chunk = ms.min(MAX_CHUNK_MS);
          tokio::time::sleep(tokio::time::Duration::from_millis(chunk)).await;
          ms -= chunk;
        }
      }
      // Node's ELDHistogram records the first sample after the second timer
      // callback (so the first callback only establishes the baseline).
      sleep_ms_long(resolution_ms).await;
      let mut last = tokio::time::Instant::now();
      loop {
        sleep_ms_long(resolution_ms).await;
        let now = tokio::time::Instant::now();
        let delta = now.saturating_duration_since(last).as_nanos() as u64;
        last = now;
        if let Ok(mut h) = ht.lock() {
          h.record(delta);
        }
      }
    });
    if let Some(prev) = self.fut.replace(Some(task.abort_handle())) {
      prev.abort();
    }
    self.started.set(true);
    true
  }

  #[fast]
  fn record_sample(&self) {
    if !self.started.get() {
      return;
    }
    let now = now_ns();
    let prev = self.last_sample_ns.replace(now);
    if prev > 0 {
      let delta = now.saturating_sub(prev).max(1);
      if let Ok(mut h) = self.inner.lock() {
        h.record(delta);
      }
    }
  }

  #[fast]
  fn disable(&self) -> bool {
    if !self.started.get() {
      return false;
    }
    if let Some(handle) = self.fut.take() {
      handle.abort();
    }
    self.started.set(false);
    true
  }

  #[fast]
  fn reset(&self) {
    if let Ok(mut h) = self.inner.lock() {
      h.reset();
    }
    if self.sample_per_iteration && self.started.get() {
      self.last_sample_ns.set(now_ns());
    }
  }

  #[cppgc]
  fn snapshot(&self) -> BaseHistogram {
    let snap = self.inner.lock().unwrap().snapshot();
    BaseHistogram {
      inner: RefCell::new(snap),
    }
  }

  #[cppgc]
  fn diff_base(
    &self,
    #[cppgc] other: &BaseHistogram,
  ) -> Result<BaseHistogram, PerfHooksError> {
    let h = self.inner.lock().unwrap();
    let o = other.inner.borrow();
    Ok(BaseHistogram {
      inner: RefCell::new(h.diff(&o)?),
    })
  }

  #[cppgc]
  fn diff_eld(
    &self,
    #[cppgc] other: &EldHistogram,
  ) -> Result<BaseHistogram, PerfHooksError> {
    if std::ptr::eq(self, other) {
      let h = self.inner.lock().unwrap();
      return Ok(BaseHistogram {
        inner: RefCell::new(h.diff(&h)?),
      });
    }
    let h = self.inner.lock().unwrap();
    let o = other.inner.lock().unwrap();
    Ok(BaseHistogram {
      inner: RefCell::new(h.diff(&o)?),
    })
  }

  #[buffer]
  fn export_cbor(&self) -> Vec<u8> {
    self.inner.lock().unwrap().export_cbor()
  }

  #[fast]
  #[number]
  fn percentile(&self, percentile: f64) -> u64 {
    self.inner.lock().unwrap().percentile(percentile)
  }

  #[fast]
  #[bigint]
  fn percentile_big_int(&self, percentile: f64) -> u64 {
    self.inner.lock().unwrap().percentile(percentile)
  }

  #[serde]
  fn percentiles(&self) -> Vec<f64> {
    self.inner.lock().unwrap().percentiles_flat()
  }

  #[serde]
  fn percentiles_big_int(&self) -> Vec<f64> {
    self.inner.lock().unwrap().percentiles_flat()
  }

  #[serde]
  fn percentiles_at(&self, #[buffer] ps: &[f64]) -> Vec<f64> {
    self.inner.lock().unwrap().percentiles_at(ps)
  }

  #[fast]
  fn cdf(&self, value: f64) -> f64 {
    self.inner.lock().unwrap().cdf(value)
  }

  #[fast]
  #[number]
  fn count_at(&self, value: f64) -> u64 {
    self.inner.lock().unwrap().count_at(value)
  }

  #[serde]
  fn linear_buckets(&self, step: f64) -> Vec<f64> {
    self.inner.lock().unwrap().linear_buckets(step as u64)
  }

  #[serde]
  fn log_buckets(&self, first_bucket: f64, base: f64) -> Vec<f64> {
    self
      .inner
      .lock()
      .unwrap()
      .log_buckets(first_bucket as u64, base)
  }

  #[serde]
  fn mean_ci(&self, confidence: f64) -> Vec<f64> {
    self.inner.lock().unwrap().mean_ci(confidence).to_vec()
  }

  #[serde]
  fn percentile_ci(&self, percentile: f64, confidence: f64) -> Vec<f64> {
    self
      .inner
      .lock()
      .unwrap()
      .percentile_ci(percentile, confidence)
      .to_vec()
  }

  #[cppgc]
  fn prepare_qrde(&self, use_cache: bool) -> BaseHistogram {
    let snap = self.inner.lock().unwrap().prepare_qrde_snapshot(use_cache);
    BaseHistogram {
      inner: RefCell::new(snap),
    }
  }

  #[getter]
  #[number]
  fn count(&self) -> u64 {
    self.inner.lock().unwrap().total_count
  }

  #[getter]
  #[bigint]
  fn count_big_int(&self) -> u64 {
    self.inner.lock().unwrap().total_count
  }

  #[getter]
  #[number]
  fn max(&self) -> u64 {
    self.inner.lock().unwrap().max()
  }

  #[getter]
  #[bigint]
  fn max_big_int(&self) -> u64 {
    self.inner.lock().unwrap().max()
  }

  #[getter]
  fn mean(&self) -> f64 {
    self.inner.lock().unwrap().mean()
  }

  #[getter]
  #[number]
  fn min(&self) -> u64 {
    self.inner.lock().unwrap().min()
  }

  #[getter]
  #[bigint]
  fn min_big_int(&self) -> u64 {
    self.inner.lock().unwrap().min()
  }

  #[getter]
  fn stddev(&self) -> f64 {
    self.inner.lock().unwrap().stddev()
  }

  #[getter]
  fn skewness(&self) -> f64 {
    self.inner.lock().unwrap().skewness()
  }

  #[getter]
  fn kurtosis(&self) -> f64 {
    self.inner.lock().unwrap().kurtosis()
  }

  #[getter]
  #[number]
  fn exceeds(&self) -> u64 {
    self.inner.lock().unwrap().exceeds
  }

  #[getter]
  #[bigint]
  fn exceeds_big_int(&self) -> u64 {
    self.inner.lock().unwrap().exceeds
  }

  #[getter]
  #[number]
  fn reset_count(&self) -> u64 {
    self.inner.lock().unwrap().reset_count
  }

  #[getter]
  fn ewma_mean(&self) -> f64 {
    self.inner.lock().unwrap().ewma_mean
  }

  #[getter]
  fn ewma_stddev(&self) -> f64 {
    self.inner.lock().unwrap().ewma_variance.sqrt()
  }

  #[getter]
  fn ewma_error_rate(&self) -> f64 {
    self.inner.lock().unwrap().ewma_error_rate
  }
}

// ---------------------------------------------------------------------------
// BaseHistogram (backs RecordableHistogram, snapshots, and sliding window chunks)
// ---------------------------------------------------------------------------

pub struct BaseHistogram {
  inner: RefCell<HdrHistogram>,
}

// SAFETY: we're sure this can be GCed
unsafe impl GarbageCollected for BaseHistogram {
  fn trace(&self, _visitor: &mut deno_core::v8::cppgc::Visitor) {}

  fn get_name(&self) -> &'static std::ffi::CStr {
    c"BaseHistogram"
  }
}

#[op2]
impl BaseHistogram {
  #[constructor]
  #[cppgc]
  pub fn new(
    #[bigint] lowest: u64,
    #[bigint] highest: u64,
    #[smi] figures: u32,
    half_life: f64,
    threshold: f64,
  ) -> Result<BaseHistogram, PerfHooksError> {
    let inner =
      HdrHistogram::new(lowest, highest, figures as u8, half_life, threshold)?;
    Ok(BaseHistogram {
      inner: RefCell::new(inner),
    })
  }

  #[static_method]
  #[cppgc]
  pub fn import_cbor(
    #[buffer] data: &[u8],
  ) -> Result<BaseHistogram, PerfHooksError> {
    let inner = HdrHistogram::import_cbor(data)?;
    Ok(BaseHistogram {
      inner: RefCell::new(inner),
    })
  }

  #[fast]
  fn record(&self, #[bigint] value: u64) {
    self.inner.borrow_mut().record(value);
  }

  #[fast]
  fn record_corrected(&self, #[bigint] value: u64, #[bigint] interval: u64) {
    self.inner.borrow_mut().record_corrected(value, interval);
  }

  #[fast]
  fn record_delta(&self) {
    self.inner.borrow_mut().record_delta();
  }

  #[fast]
  fn add(&self, #[cppgc] other: &BaseHistogram) {
    if std::ptr::eq(self, other) {
      self.inner.borrow_mut().add_self();
      return;
    }
    let o = other.inner.borrow();
    self.inner.borrow_mut().add(&o);
  }

  #[fast]
  fn subtract(&self, #[cppgc] other: &BaseHistogram) {
    if std::ptr::eq(self, other) {
      self.inner.borrow_mut().subtract_self();
      return;
    }
    let o = other.inner.borrow();
    self.inner.borrow_mut().subtract(&o);
  }

  #[fast]
  fn reset(&self) {
    self.inner.borrow_mut().reset();
  }

  #[fast]
  fn set_exceeds(&self, #[bigint] exceeds: u64) {
    self.inner.borrow_mut().exceeds = exceeds;
  }

  #[cppgc]
  fn snapshot(&self) -> BaseHistogram {
    BaseHistogram {
      inner: RefCell::new(self.inner.borrow().snapshot()),
    }
  }

  #[cppgc]
  fn diff_base(
    &self,
    #[cppgc] other: &BaseHistogram,
  ) -> Result<BaseHistogram, PerfHooksError> {
    if std::ptr::eq(self, other) {
      let h = self.inner.borrow();
      return Ok(BaseHistogram {
        inner: RefCell::new(h.diff(&h)?),
      });
    }
    let h = self.inner.borrow();
    let o = other.inner.borrow();
    Ok(BaseHistogram {
      inner: RefCell::new(h.diff(&o)?),
    })
  }

  #[cppgc]
  fn diff_eld(
    &self,
    #[cppgc] other: &EldHistogram,
  ) -> Result<BaseHistogram, PerfHooksError> {
    let h = self.inner.borrow();
    let o = other.inner.lock().unwrap();
    Ok(BaseHistogram {
      inner: RefCell::new(h.diff(&o)?),
    })
  }

  #[buffer]
  fn export_cbor(&self) -> Vec<u8> {
    self.inner.borrow().export_cbor()
  }

  #[fast]
  #[number]
  fn percentile(&self, percentile: f64) -> u64 {
    self.inner.borrow().percentile(percentile)
  }

  #[fast]
  #[bigint]
  fn percentile_big_int(&self, percentile: f64) -> u64 {
    self.inner.borrow().percentile(percentile)
  }

  #[serde]
  fn percentiles(&self) -> Vec<f64> {
    self.inner.borrow().percentiles_flat()
  }

  #[serde]
  fn percentiles_big_int(&self) -> Vec<f64> {
    self.inner.borrow().percentiles_flat()
  }

  #[serde]
  fn percentiles_at(&self, #[buffer] ps: &[f64]) -> Vec<f64> {
    self.inner.borrow().percentiles_at(ps)
  }

  #[fast]
  fn cdf(&self, value: f64) -> f64 {
    self.inner.borrow().cdf(value)
  }

  #[fast]
  #[number]
  fn count_at(&self, value: f64) -> u64 {
    self.inner.borrow().count_at(value)
  }

  #[serde]
  fn linear_buckets(&self, step: f64) -> Vec<f64> {
    self.inner.borrow().linear_buckets(step as u64)
  }

  #[serde]
  fn log_buckets(&self, first_bucket: f64, base: f64) -> Vec<f64> {
    self.inner.borrow().log_buckets(first_bucket as u64, base)
  }

  #[fast]
  fn ks_test(&self, #[cppgc] other: &BaseHistogram) -> f64 {
    if std::ptr::eq(self, other) {
      return 0.0;
    }
    let h = self.inner.borrow();
    let o = other.inner.borrow();
    h.ks_test(&o)
  }

  #[fast]
  fn ks_test_eld(&self, #[cppgc] other: &EldHistogram) -> f64 {
    let h = self.inner.borrow();
    let o = other.inner.lock().unwrap();
    h.ks_test(&o)
  }

  #[serde]
  fn mean_ci(&self, confidence: f64) -> Vec<f64> {
    self.inner.borrow().mean_ci(confidence).to_vec()
  }

  #[serde]
  fn welch_test(
    &self,
    #[cppgc] other: &BaseHistogram,
    confidence: f64,
  ) -> Vec<f64> {
    if std::ptr::eq(self, other) {
      return vec![0.0, 0.0, 1.0, 0.0, 0.0];
    }
    let h = self.inner.borrow();
    let o = other.inner.borrow();
    h.welch_test(&o, confidence).to_vec()
  }

  #[serde]
  fn mann_whitney_test(&self, #[cppgc] other: &BaseHistogram) -> Vec<f64> {
    if std::ptr::eq(self, other) {
      return vec![0.0, 0.0, 1.0];
    }
    let h = self.inner.borrow();
    let o = other.inner.borrow();
    h.mann_whitney_test(&o).to_vec()
  }

  #[fast]
  fn cohens_d(&self, #[cppgc] other: &BaseHistogram) -> f64 {
    if std::ptr::eq(self, other) {
      return 0.0;
    }
    let h = self.inner.borrow();
    let o = other.inner.borrow();
    h.cohens_d(&o)
  }

  #[fast]
  fn cliffs_d(&self, #[cppgc] other: &BaseHistogram) -> f64 {
    if std::ptr::eq(self, other) {
      return 0.0;
    }
    let h = self.inner.borrow();
    let o = other.inner.borrow();
    h.cliffs_d(&o)
  }

  #[serde]
  fn percentile_ci(&self, percentile: f64, confidence: f64) -> Vec<f64> {
    self
      .inner
      .borrow()
      .percentile_ci(percentile, confidence)
      .to_vec()
  }

  #[cppgc]
  fn prepare_qrde(&self, use_cache: bool) -> BaseHistogram {
    let snap = self.inner.borrow_mut().prepare_qrde_snapshot(use_cache);
    BaseHistogram {
      inner: RefCell::new(snap),
    }
  }

  #[serde]
  async fn qrde_compute(
    &self,
    #[serde] boundaries: Vec<f64>,
    #[smi] mode: u32,
  ) -> (Vec<f64>, Vec<f64>, String, u32, u32) {
    let (buckets, total) = {
      let mut h = self.inner.borrow_mut();
      let total = h.total_count;
      let buckets = h.qrde_cache.take().map(|c| c.buckets).unwrap_or_default();
      (buckets, total)
    };
    if total == 0 {
      return (Vec::new(), Vec::new(), "0".to_string(), 0, 0);
    }
    let (q, d, count, bucket_count, corr) =
      tokio::task::spawn_blocking(move || {
        qrde_compute_from_buckets(&buckets, total, &boundaries, mode)
      })
      .await
      .unwrap_or_else(|_| (Vec::new(), Vec::new(), 0, 0, 0));
    (q, d, count.to_string(), bucket_count, corr)
  }

  #[getter]
  #[number]
  fn count(&self) -> u64 {
    self.inner.borrow().total_count
  }

  #[getter]
  #[bigint]
  fn count_big_int(&self) -> u64 {
    self.inner.borrow().total_count
  }

  #[getter]
  #[number]
  fn min(&self) -> u64 {
    self.inner.borrow().min()
  }

  #[getter]
  #[bigint]
  fn min_big_int(&self) -> u64 {
    self.inner.borrow().min()
  }

  #[getter]
  #[number]
  fn max(&self) -> u64 {
    self.inner.borrow().max()
  }

  #[getter]
  #[bigint]
  fn max_big_int(&self) -> u64 {
    self.inner.borrow().max()
  }

  #[getter]
  fn mean(&self) -> f64 {
    self.inner.borrow().mean()
  }

  #[getter]
  fn stddev(&self) -> f64 {
    self.inner.borrow().stddev()
  }

  #[getter]
  fn skewness(&self) -> f64 {
    self.inner.borrow().skewness()
  }

  #[getter]
  fn kurtosis(&self) -> f64 {
    self.inner.borrow().kurtosis()
  }

  #[getter]
  #[number]
  fn exceeds(&self) -> u64 {
    self.inner.borrow().exceeds
  }

  #[getter]
  #[bigint]
  fn exceeds_big_int(&self) -> u64 {
    self.inner.borrow().exceeds
  }

  #[getter]
  #[number]
  fn reset_count(&self) -> u64 {
    self.inner.borrow().reset_count
  }

  #[getter]
  fn ewma_mean(&self) -> f64 {
    self.inner.borrow().ewma_mean
  }

  #[getter]
  fn ewma_stddev(&self) -> f64 {
    self.inner.borrow().ewma_variance.sqrt()
  }

  #[getter]
  fn ewma_error_rate(&self) -> f64 {
    self.inner.borrow().ewma_error_rate
  }
}

/// When the process started: recorded by a loader constructor, before `main`
/// runs (or, where there is none, the first time it is asked for).
static PROCESS_START: std::sync::OnceLock<std::time::Instant> =
  std::sync::OnceLock::new();

#[cfg(any(
  target_os = "linux",
  target_os = "android",
  target_os = "macos",
  windows
))]
#[used]
#[cfg_attr(
  any(target_os = "linux", target_os = "android"),
  unsafe(link_section = ".init_array")
)]
#[cfg_attr(
  target_os = "macos",
  unsafe(link_section = "__DATA,__mod_init_func")
)]
#[cfg_attr(windows, unsafe(link_section = ".CRT$XCU"))]
static PROCESS_START_INIT_FN: extern "C" fn() = {
  extern "C" fn init() {
    let _ = PROCESS_START.get_or_init(std::time::Instant::now);
  }
  init
};

/// When this runtime's `node` extension state was set up: the moment its
/// Node environment exists (Node's `nodeTiming.environment`).
pub struct NodeEnvironmentStart(pub std::time::Instant);

/// Fills `out` with how many milliseconds ago the process started, V8 was
/// initialized and this runtime's Node environment was set up, in that order
/// (`performance.nodeTiming`'s `nodeStart`, `v8Start` and `environment`, which
/// the caller turns into timestamps on `performance.now()`'s clock). A
/// milestone this process never recorded is `NaN`.
#[op2(fast)]
pub fn op_node_perf_milestones_ago(
  state: &mut OpState,
  #[buffer] out: &mut [f64],
) {
  if out.len() < 3 {
    return;
  }
  let now = std::time::Instant::now();
  let ago = |t: Option<std::time::Instant>| match t {
    Some(t) => now.saturating_duration_since(t).as_secs_f64() * 1000.0,
    None => f64::NAN,
  };
  out[0] = ago(Some(*PROCESS_START.get_or_init(std::time::Instant::now)));
  out[1] = ago(deno_core::v8_initialized_at());
  out[2] = ago(state.try_borrow::<NodeEnvironmentStart>().map(|s| s.0));
}
