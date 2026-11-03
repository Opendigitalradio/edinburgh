//! Application-controlled tuner gain. Hardware tuner AGC is kept disabled so
//! the input level is measured under the same conditions as manual reception.

use edinburgh_air_receiver::dab::constants::SAMPLE_RATE;
use edinburgh_air_receiver::dab::receiver::DemodStats;
use tracing::debug;

// Measure 250 ms of CU8 input; allow 500 ms after a requested change for the
// tuner and the queued USB samples to settle before measuring again.
const WINDOW_COMPONENTS: usize = SAMPLE_RATE as usize / 2;
const SETTLE_COMPONENTS: usize = SAMPLE_RATE as usize;
const TARGET_DBFS: f64 = -16.0;

pub fn nearest_gain(gains: &[i32], requested: i32) -> Option<i32> {
    gains
        .iter()
        .copied()
        .min_by_key(|gain| gain.abs_diff(requested))
}

#[derive(Debug)]
pub struct GainChange {
    pub gain_tenths_db: i32,
    pub rms_dbfs: f64,
    pub clipped_percent: f64,
}

pub struct AutoGain {
    gains: Vec<i32>,
    gain: i32,
    settling: usize,
    components: usize,
    squared: u64,
    clipped: usize,
    last_valid: u64,
    last_invalid: u64,
}

impl AutoGain {
    pub fn new(gains: &[i32], requested: i32) -> Option<Self> {
        let gain = nearest_gain(gains, requested)?;
        Some(Self {
            gains: gains.to_vec(),
            gain,
            settling: SETTLE_COMPONENTS,
            components: 0,
            squared: 0,
            clipped: 0,
            last_valid: 0,
            last_invalid: 0,
        })
    }

    pub fn gain(&self) -> i32 {
        self.gain
    }

    pub fn observe(&mut self, mut bytes: &[u8], stats: &DemodStats) -> Option<GainChange> {
        let skip = bytes.len().min(self.settling);
        self.settling -= skip;
        bytes = &bytes[skip..];
        for &byte in bytes {
            // Twice the centered CU8 component; avoid floating-point work for
            // each sample. Divide by 256² when calculating mean square power.
            let centered = 2 * i32::from(byte) - 255;
            self.squared += (centered * centered) as u64;
            self.clipped += usize::from(byte <= 1 || byte >= 254);
        }
        self.components += bytes.len();
        if self.components < WINDOW_COMPONENTS {
            return None;
        }
        let power = self.squared as f64 / (self.components as f64 * 65536.0);
        let rms_dbfs = 10.0 * power.max(f64::MIN_POSITIVE).log10();
        let clipping = self.clipped as f64 / self.components as f64;
        let valid = stats.valid_fibs.saturating_sub(self.last_valid);
        let invalid = stats.invalid_fibs.saturating_sub(self.last_invalid);
        let decoding_well =
            valid + invalid >= 12 && valid as f64 / (valid + invalid) as f64 >= 0.95;
        self.last_valid = stats.valid_fibs;
        self.last_invalid = stats.invalid_fibs;
        self.components = 0;
        self.squared = 0;
        self.clipped = 0;
        debug!(
            gain_db = f64::from(self.gain) / 10.0,
            rms_dbfs,
            clipped_percent = clipping * 100.0,
            decoding_well,
            "Automatic gain measurement"
        );

        // Reduce overload immediately. Increase cautiously only if the ADC
        // level is low AND FIC is not already decoding reliably; this avoids
        // spending RF headroom on gain that the receiver does not need.
        let correction = if clipping > 0.001 {
            (TARGET_DBFS - rms_dbfs).min(-3.0)
        } else if rms_dbfs > -12.0 || (rms_dbfs < -20.0 && !decoding_well) {
            TARGET_DBFS - rms_dbfs
        } else {
            return None;
        };
        let requested = self.gain + (correction.clamp(-6.0, 6.0) * 10.0).round() as i32;
        let gain = nearest_gain(&self.gains, requested)?;
        if gain == self.gain {
            return None;
        }
        self.gain = gain;
        self.settling = SETTLE_COMPONENTS;
        Some(GainChange {
            gain_tenths_db: gain,
            rms_dbfs,
            clipped_percent: clipping * 100.0,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GAINS: &[i32] = &[0, 77, 144, 197, 207, 254, 280, 328, 386, 496];

    fn controller(gain: i32) -> AutoGain {
        let mut controller = AutoGain::new(GAINS, gain).unwrap();
        controller.settling = 0;
        controller
    }

    #[test]
    fn reduces_clipping_and_waits_for_settling_before_another_change() {
        let mut controller = controller(207);
        let clipped = [0, 255].repeat(WINDOW_COMPONENTS / 2);
        let change = controller
            .observe(&clipped, &DemodStats::default())
            .unwrap();
        assert!(change.gain_tenths_db < 207);
        assert_eq!(change.clipped_percent, 100.0);
        assert!(controller
            .observe(&clipped, &DemodStats::default())
            .is_none());
    }

    #[test]
    fn increases_weak_input_but_keeps_a_gain_that_already_decodes_reliably() {
        let quiet = [126, 129].repeat(WINDOW_COMPONENTS / 2);
        let mut weak = controller(207);
        assert!(
            weak.observe(&quiet, &DemodStats::default())
                .unwrap()
                .gain_tenths_db
                > 207
        );
        let mut locked = controller(207);
        let good_fic = DemodStats {
            valid_fibs: 36,
            ..Default::default()
        };
        assert!(locked.observe(&quiet, &good_fic).is_none());
        assert_eq!(locked.gain(), 207);
    }

    #[test]
    fn respects_gain_limits_and_the_level_dead_band() {
        let quiet = [126, 129].repeat(WINDOW_COMPONENTS / 2);
        assert!(controller(496)
            .observe(&quiet, &DemodStats::default())
            .is_none());
        let clipped = [0, 255].repeat(WINDOW_COMPONENTS / 2);
        assert!(controller(0)
            .observe(&clipped, &DemodStats::default())
            .is_none());
        let target = [107, 148].repeat(WINDOW_COMPONENTS / 2);
        assert!(controller(207)
            .observe(&target, &DemodStats::default())
            .is_none());
    }
}
