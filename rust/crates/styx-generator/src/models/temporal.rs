//! Non-Homogeneous Poisson Process (NHPP) temporal arrival model driven by the
//! `day_of_week × hour_of_day` intensity profile (`docs/MODEL_SPEC.md` Section 2.3).

use serde::{Deserialize, Serialize};
use styx_core::time::{SimTimestamp, TimeResolution};
use styx_data::profile::model::NormalProfile;

use crate::error::GeneratorError;
use crate::models::categorical::AliasTable;
use crate::rng::StreamRng;

/// Pure fitted parameters for [`V1TemporalModel`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TemporalParams {
    /// Simulation start timestamp (aligned to `resolution`, UTC epoch seconds).
    pub start_epoch_secs: i64,
    /// Number of hourly buckets in the simulation horizon (`>= 1`).
    pub total_hours: u64,
    /// Target timestamp resolution (`Minute` or `Second`, `INV-T2`).
    pub resolution: TimeResolution,
    /// $O(1)$ alias table over hourly slots `0..total_hours` weighted by `dow × hod`.
    pub hourly_slot_table: AliasTable<u64>,
}

/// Replaceable trait boundary for event timestamp generation (`docs/MODEL_SPEC.md` 2.3).
pub trait TemporalModel: Send + Sync {
    /// Fitted parameter representation.
    type Params: Clone + Send + Sync;

    /// Fits temporal arrival intensity parameters purely from `profile`.
    fn fit(
        &self,
        profile: &NormalProfile,
        horizon_secs: Option<i64>,
    ) -> Result<Self::Params, GeneratorError>;

    /// Samples `count` non-decreasing, resolution-aligned [`SimTimestamp`]s (`INV-S3`, `INV-T2`).
    fn sample_timestamps(
        &self,
        params: &Self::Params,
        count: u64,
        rng: &mut dyn StreamRng,
    ) -> Vec<SimTimestamp>;
}

/// Prototype v1 time-rescaled NHPP arrival sampler.
#[derive(Debug, Clone, Copy, Default)]
pub struct V1TemporalModel;

impl TemporalModel for V1TemporalModel {
    type Params = TemporalParams;

    fn fit(
        &self,
        profile: &NormalProfile,
        horizon_secs: Option<i64>,
    ) -> Result<Self::Params, GeneratorError> {
        let resolution = match profile.temporal.time_resolution.as_str() {
            "Second" => TimeResolution::Second,
            _ => TimeResolution::Minute,
        };
        let step = step_secs(resolution);

        let raw_start = profile.temporal.min_epoch_secs.unwrap_or(1_661_990_400);
        let start_epoch_secs = raw_start - raw_start.rem_euclid(step);

        let raw_span = horizon_secs
            .or(profile.temporal.total_span_secs)
            .unwrap_or(86_400)
            .max(3_600);
        let total_hours = u64::try_from((raw_span + 3_599) / 3_600)
            .unwrap_or(24)
            .max(1);

        let dow_probs = &profile.temporal.day_of_week.probabilities;
        let hod_probs = &profile.temporal.hour_of_day.probabilities;

        let mut weighted_slots = Vec::with_capacity(usize::try_from(total_hours).unwrap_or(0));
        let mut any_positive = false;
        for h in 0..total_hours {
            let bucket_ts = start_epoch_secs + i64::try_from(h).unwrap_or(0) * 3_600;
            let hod = usize::try_from(bucket_ts.div_euclid(3_600).rem_euclid(24)).unwrap_or(0);
            let dow =
                usize::try_from((bucket_ts.div_euclid(86_400) + 3).rem_euclid(7)).unwrap_or(0);
            let w = (dow_probs[dow] * hod_probs[hod]).max(0.0);
            if w > 0.0 {
                any_positive = true;
            }
            weighted_slots.push((h, w));
        }

        if !any_positive {
            for (_, w) in &mut weighted_slots {
                *w = 1.0;
            }
        }

        let hourly_slot_table = AliasTable::from_weighted(weighted_slots)?;

        Ok(TemporalParams {
            start_epoch_secs,
            total_hours,
            resolution,
            hourly_slot_table,
        })
    }

    fn sample_timestamps(
        &self,
        params: &Self::Params,
        count: u64,
        rng: &mut dyn StreamRng,
    ) -> Vec<SimTimestamp> {
        let cap = usize::try_from(count).unwrap_or(0);
        let mut out = Vec::with_capacity(cap);
        let step = step_secs(params.resolution);

        for _ in 0..count {
            let slot = *params.hourly_slot_table.sample(rng);
            let offset = i64::try_from(rng.gen_index(3_600)).unwrap_or(0);
            let raw_ts = params.start_epoch_secs
                + i64::try_from(slot).unwrap_or(0).saturating_mul(3_600)
                + offset;
            let aligned = raw_ts - raw_ts.rem_euclid(step);
            let ts = SimTimestamp::new(aligned, params.resolution).unwrap_or(SimTimestamp {
                epoch_secs: aligned,
            });
            out.push(ts);
        }

        out.sort_by_key(|t| t.epoch_secs);
        out
    }
}

const fn step_secs(resolution: TimeResolution) -> i64 {
    match resolution {
        TimeResolution::Minute => 60,
        TimeResolution::Second => 1,
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::rng::PhiloxRng;

    #[test]
    fn nhpp_reproduces_hourly_intensity_and_emits_sorted_aligned_timestamps() {
        // 24-hour horizon with strong morning vs night contrast
        let mut hod_weights = Vec::with_capacity(24);
        let mut total_w = 0.0_f64;
        for h in 0..24_u64 {
            let w = if (9..=17).contains(&h) { 4.0 } else { 1.0 };
            total_w += w;
            hod_weights.push((h, w));
        }

        let params = TemporalParams {
            start_epoch_secs: 1_661_990_400, // 2022-09-01T00:00:00Z
            total_hours: 24,
            resolution: TimeResolution::Minute,
            hourly_slot_table: AliasTable::from_weighted(hod_weights.clone()).unwrap(),
        };

        let model = V1TemporalModel;
        let mut rng = PhiloxRng::new(0x5759_5801, 3);
        let n = 1_000_000_u64;
        let timestamps = model.sample_timestamps(&params, n, &mut rng);

        assert_eq!(timestamps.len(), 1_000_000);
        let mut hour_counts = [0_usize; 24];
        for w in timestamps.windows(2) {
            assert!(w[0].epoch_secs <= w[1].epoch_secs);
        }
        for ts in &timestamps {
            assert_eq!(ts.epoch_secs % 60, 0);
            let h = usize::try_from(ts.epoch_secs.div_euclid(3_600).rem_euclid(24)).unwrap();
            hour_counts[h] += 1;
        }

        for (h, w) in hod_weights {
            let p_true = w / total_w;
            let p_hat = (hour_counts[usize::try_from(h).unwrap()] as f64) / (n as f64);
            let tol = 5.0 * (p_true * (1.0 - p_true) / (n as f64)).sqrt() + 1e-6;
            assert!(
                (p_hat - p_true).abs() <= tol,
                "hour {h}: p_hat={p_hat:.6} vs p_true={p_true:.6} (tol={tol:.6})"
            );
        }
    }

    proptest! {
        #[test]
        fn prop_sampled_timestamps_are_sorted_and_resolution_aligned(count in 1_u64..200_u64) {
            let params = TemporalParams {
                start_epoch_secs: 1_661_990_400,
                total_hours: 48,
                resolution: TimeResolution::Minute,
                hourly_slot_table: AliasTable::from_weighted(vec![(0, 1.0), (12, 3.0), (36, 2.0)]).unwrap(),
            };
            let model = V1TemporalModel;
            let mut rng = PhiloxRng::new(321, 9);
            let ts = model.sample_timestamps(&params, count, &mut rng);
            prop_assert_eq!(ts.len(), usize::try_from(count).unwrap());
            for t in &ts {
                prop_assert_eq!(t.epoch_secs % 60, 0);
                prop_assert!(t.epoch_secs >= 1_661_990_400);
                prop_assert!(t.epoch_secs < 1_661_990_400 + 48 * 3_600);
            }
            for w in ts.windows(2) {
                prop_assert!(w[0].epoch_secs <= w[1].epoch_secs);
            }
        }
    }
}
