//! SDR setup and gain control shared by receiving and scanning.

use std::io;

use edinburgh_air_receiver::dab::constants::SAMPLE_RATE;
use edinburgh_air_receiver::dab::receiver::DemodStats;
use rs_rtl::{AsyncReadControlHandle, RtlSdr};
use tracing::{debug, warn};

use crate::args::Args;
use crate::gain::{nearest_gain, AutoGain};

pub fn open() -> rs_rtl::Result<RtlSdr> {
    let mut sdr = RtlSdr::open_first()?;
    sdr.set_sample_rate(SAMPLE_RATE)?;
    if cfg!(debug_assertions) {
        warn!("Debug builds may not keep up with live IQ; use cargo run --release for reception");
    }
    Ok(sdr)
}

pub fn configure_gain(
    sdr: &mut RtlSdr,
    args: &Args,
) -> Result<Option<AutoGain>, Box<dyn std::error::Error>> {
    let automatic = if args.gain_auto {
        Some(
            AutoGain::new(sdr.gains(), args.gain_tenths_db).ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::Unsupported,
                    "tuner does not expose gain steps for software AGC",
                )
            })?,
        )
    } else {
        None
    };
    let gain = automatic
        .as_ref()
        .map(AutoGain::gain)
        .or_else(|| nearest_gain(sdr.gains(), args.gain_tenths_db))
        .unwrap_or(args.gain_tenths_db);
    sdr.set_gain_manual(gain)?;
    // rs-rtl 0.5.1 read_gain() exposes a register-derived code, not a
    // calibrated confirmation of the manual gain in tenths of a dB.
    debug!(
        requested_db = f64::from(args.gain_tenths_db) / 10.0,
        configured_db = f64::from(gain) / 10.0,
        automatic = args.gain_auto,
        "RTL-SDR tuner gain configured"
    );
    Ok(automatic)
}

pub fn update_gain(
    automatic: &mut Option<AutoGain>,
    control: &AsyncReadControlHandle,
    bytes: &[u8],
    stats: &DemodStats,
) -> rs_rtl::Result<bool> {
    let Some(change) = automatic.as_mut().and_then(|agc| agc.observe(bytes, stats)) else {
        return Ok(false);
    };
    control.set_gain(change.gain_tenths_db)?;
    debug!(
        gain_db = f64::from(change.gain_tenths_db) / 10.0,
        rms_dbfs = change.rms_dbfs,
        clipped_percent = change.clipped_percent,
        "Automatic tuner gain change requested"
    );
    Ok(true)
}
