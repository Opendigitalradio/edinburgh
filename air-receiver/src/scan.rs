//! One-pass Band III ensemble discovery. Scan results go to stdout; progress
//! and gain-control events use tracing on stderr.

use std::io::{self, Write};
use std::thread;
use std::time::{Duration, Instant};

use edinburgh_air_receiver::dab::constants::{band_iii_channels, SAMPLE_RATE};
use edinburgh_air_receiver::dab::fic::probe::{EnsembleDetection, EnsembleProbe};
use edinburgh_air_receiver::iq::IqSamples;
use rs_rtl::{rtlsdr::TryRecv, RtlSdr};
use serde::Serialize;
use tracing::{debug, info};

use crate::args::Args;
use crate::sdr;

const SETTLE_BYTES: usize = SAMPLE_RATE as usize * 2 / 10; // 100 ms after retuning
const EXTENSION: Duration = Duration::from_secs(1);
const TABLE_HEADER: &str = "BLOCK  FREQUENCY    EID     FIC CRC  ENSEMBLE";

#[derive(Clone, Serialize)]
pub struct ScanResult {
    channel: &'static str,
    #[serde(rename = "frequency_hz")]
    frequency: u32,
    #[serde(flatten)]
    detection: EnsembleDetection,
}

pub fn run(args: &Args) -> Result<(), Box<dyn std::error::Error>> {
    let mut sdr = sdr::open()?;
    let stdout = io::stdout();
    let mut output = stdout.lock();
    writeln!(output, "{TABLE_HEADER}")?;
    output.flush()?;
    let results = sweep(&mut sdr, args, |_, _, result| {
        if let Some(result) = result {
            write_result(
                &mut output,
                result.channel,
                result.frequency,
                &result.detection,
            )?;
            output.flush()?;
        }
        Ok(())
    })?;
    drop(sdr);
    write_summary(&mut output, &results)?;
    output.flush()?;
    Ok(())
}

pub fn sweep(
    device: &mut RtlSdr,
    args: &Args,
    mut progress: impl FnMut(&str, usize, Option<&ScanResult>) -> io::Result<()>,
) -> Result<Vec<ScanResult>, Box<dyn std::error::Error>> {
    let channels = band_iii_channels();
    let mut results = Vec::new();
    for (index, &(channel, frequency)) in channels.iter().enumerate() {
        progress(channel, index, None)?;
        info!(
            channel,
            frequency,
            block = index + 1,
            total = channels.len(),
            "Scanning DAB block"
        );
        // The previous block's stream is dropped/joined before this function
        // returns, so retuning never races the old USB worker or its IQ queue.
        let result = scan_block(device, args, channel, frequency)?.map(|detection| ScanResult {
            channel,
            frequency,
            detection,
        });
        progress(channel, index + 1, result.as_ref())?;
        if let Some(result) = result {
            results.push(result);
        }
    }
    info!(
        ensembles = results.len(),
        blocks = channels.len(),
        "Ensemble scan complete"
    );
    Ok(results)
}

fn scan_block(
    device: &mut RtlSdr,
    args: &Args,
    channel: &str,
    frequency: u32,
) -> Result<Option<EnsembleDetection>, Box<dyn std::error::Error>> {
    device.set_center_freq(frequency)?;
    let mut automatic_gain = sdr::configure_gain(device, args)?;
    // start_streaming resets the USB endpoint and creates a new delivery queue.
    let source = device.start_streaming()?;
    let control = source.control_handle();
    let mut probe = EnsembleProbe::default();
    let mut iq = IqSamples::default();
    let mut settling = SETTLE_BYTES;
    let started = Instant::now();
    let mut budget = ScanBudget::new(args.scan_dwell);
    while !budget.finished(started.elapsed(), probe.ready()) {
        match source.try_recv()? {
            TryRecv::Item(bytes) => {
                let discard = settling.min(bytes.len());
                settling -= discard;
                probe.process(iq.feed(&bytes[discard..]));
                let changed =
                    sdr::update_gain(&mut automatic_gain, &control, &bytes, probe.stats())?;
                budget.progress(started.elapsed(), probe.has_candidate(), changed);
            }
            TryRecv::Empty => thread::sleep(Duration::from_millis(5)),
            TryRecv::End => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    format!("RTL-SDR input ended while scanning {channel}"),
                )
                .into());
            }
        }
    }
    if iq.sample_count() == 0 {
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            format!("RTL-SDR delivered no usable IQ while scanning {channel}"),
        )
        .into());
    }
    // This is an intentional stop between frequencies, not an input EOF.
    // Any half sample belongs to the old stream and is discarded with it.
    let detection = probe.detection();
    debug!(
        channel,
        elapsed_seconds = started.elapsed().as_secs_f64(),
        ofdm_frames = probe.stats().ofdm_frames,
        valid_fibs = probe.stats().valid_fibs,
        invalid_fibs = probe.stats().invalid_fibs,
        detected = detection.is_some(),
        "Block probe finished"
    );
    Ok(detection)
}

struct ScanBudget {
    deadline: Duration,
    maximum: Duration,
    earliest_result: Duration,
    saw_candidate: bool,
    last_gain_change: Duration,
}

impl ScanBudget {
    fn new(dwell: Duration) -> Self {
        Self {
            deadline: dwell,
            maximum: dwell * 2,
            earliest_result: dwell.min(EXTENSION),
            saw_candidate: false,
            last_gain_change: Duration::ZERO,
        }
    }

    fn progress(&mut self, elapsed: Duration, candidate: bool, gain_changed: bool) {
        if (candidate && !self.saw_candidate) || gain_changed {
            self.deadline = self.deadline.max(elapsed + EXTENSION).min(self.maximum);
        }
        self.saw_candidate |= candidate;
        if gain_changed {
            self.last_gain_change = elapsed;
        }
    }

    fn finished(&self, elapsed: Duration, named_ensemble: bool) -> bool {
        elapsed >= self.deadline
            || (named_ensemble
                && elapsed >= self.earliest_result
                && elapsed.saturating_sub(self.last_gain_change) >= EXTENSION)
    }
}

fn write_summary(output: &mut impl Write, results: &[ScanResult]) -> io::Result<()> {
    writeln!(output)?;
    if results.is_empty() {
        return writeln!(output, "Scan complete: no ensembles found.");
    }
    let plural = if results.len() == 1 { "" } else { "s" };
    writeln!(
        output,
        "Scan complete: {} ensemble{plural} found.",
        results.len()
    )?;
    writeln!(output, "{TABLE_HEADER}")?;
    for result in results {
        write_result(output, result.channel, result.frequency, &result.detection)?;
    }
    Ok(())
}

fn write_result(
    output: &mut impl Write,
    channel: &str,
    frequency: u32,
    detection: &EnsembleDetection,
) -> io::Result<()> {
    let label = detection.label.as_deref().unwrap_or("(label not received)");
    let label: String = label
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    writeln!(
        output,
        "{channel:<5}  {:>7.3} MHz  0x{:04X}  {:>6.1}%  {label}",
        f64::from(frequency) / 1_000_000.0,
        detection.ensemble_id,
        detection.fic_crc_percent
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounds_extensions_and_waits_after_gain_changes() {
        let mut budget = ScanBudget::new(Duration::from_secs(2));
        budget.progress(Duration::from_millis(1900), true, true);
        assert!(!budget.finished(Duration::from_millis(2100), true));
        assert!(budget.finished(Duration::from_millis(2900), true));
        budget.progress(Duration::from_millis(2800), true, true);
        budget.progress(Duration::from_millis(3700), true, true);
        assert!(budget.finished(Duration::from_secs(4), false));
        assert_eq!(budget.deadline, Duration::from_secs(4));
    }

    #[test]
    fn quiet_blocks_end_at_base_dwell_and_confirmed_labels_can_finish_earlier() {
        let budget = ScanBudget::new(Duration::from_secs(2));
        assert!(!budget.finished(Duration::from_secs(1), false));
        assert!(budget.finished(Duration::from_secs(2), false));
        assert!(!budget.finished(Duration::from_millis(500), true));
        assert!(budget.finished(Duration::from_secs(1), true));
    }

    #[test]
    fn repeated_candidate_does_not_extend_the_label_deadline_forever() {
        let mut budget = ScanBudget::new(Duration::from_secs(2));
        budget.progress(Duration::from_millis(1900), true, false);
        budget.progress(Duration::from_millis(2800), true, false);
        assert!(budget.finished(Duration::from_millis(2900), false));
    }

    #[test]
    fn summary_keeps_each_frequency_and_formats_each_result_on_one_line() {
        let detection = EnsembleDetection {
            ensemble_id: 0x4001,
            label: Some("SRG\nSSR D01".into()),
            fic_crc_percent: 99.5,
        };
        let mut output = Vec::new();
        write_summary(
            &mut output,
            &[
                ScanResult {
                    channel: "12C",
                    frequency: 227_360_000,
                    detection: detection.clone(),
                },
                ScanResult {
                    channel: "9D",
                    frequency: 208_064_000,
                    detection,
                },
            ],
        )
        .unwrap();
        let text = String::from_utf8(output).unwrap();
        assert!(text.contains("Scan complete: 2 ensembles found."));
        assert_eq!(
            text.lines().filter(|line| line.contains("0x4001")).count(),
            2
        );
        assert!(text.contains("227.360 MHz") && text.contains("208.064 MHz"));
        assert!(text.contains("0x4001") && text.contains("99.5%") && text.contains("SRG SSR D01"));

        let mut empty = Vec::new();
        write_summary(&mut empty, &[]).unwrap();
        let empty = String::from_utf8(empty).unwrap();
        assert!(empty.contains("no ensembles found"));
        assert!(!empty.contains(TABLE_HEADER));
    }
}
