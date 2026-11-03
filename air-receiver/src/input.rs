//! Blocking IQ/ETI input and the demodulator-to-EDI pipeline.

use std::fs::File;
use std::io::{self, Read};
use std::thread;
use std::time::{Duration, Instant};

use edinburgh_air_receiver::dab::constants::{channel_frequency, SAMPLE_RATE};
use edinburgh_air_receiver::dab::receiver::{DabCif, DabReceiver};
use edinburgh_air_receiver::eti::{self, EdiEncoder, Subchannel, ETI_FRAME_SIZE};
use num_complex::Complex;
use rs_rtl::{rtlsdr::TryRecv, RtlSdr};
use tracing::{debug, info, warn};

use crate::args::Args;
use crate::gain::{nearest_gain, AutoGain};
use crate::output::EdiServer;

const REPORT_INTERVAL: Duration = Duration::from_secs(5);

pub fn run(args: &Args, server: &EdiServer) -> Result<(), Box<dyn std::error::Error>> {
    if let Some(path) = &args.eti_file {
        info!(path = %path.display(), "Replaying ETI input");
        receive_eti(File::open(path)?, server)?;
    } else if let Some(path) = &args.iq_file {
        info!(path = %path.display(), "Demodulating recorded IQ input");
        receive_iq(File::open(path)?, server)?;
    } else {
        receive_rtl_sdr(args, server)?;
    }
    Ok(())
}

fn receive_eti(mut source: impl Read, server: &EdiServer) -> io::Result<()> {
    let mut encoder = EdiEncoder::new();
    let mut clock = ReplayClock::new();
    let mut frame = [0; ETI_FRAME_SIZE];
    let mut valid = 0u64;
    let mut invalid = 0u64;
    let mut reported = Instant::now();
    while read_frame(&mut source, &mut frame)? {
        match eti::parse(&frame) {
            Ok(eti) => {
                server.publish(encoder.encode(&eti));
                valid += 1;
            }
            Err(error) => {
                invalid += 1;
                if invalid <= 5 || invalid.is_multiple_of(100) {
                    warn!(%error, invalid, "Discarding invalid ETI frame");
                }
            }
        }
        if reported.elapsed() >= REPORT_INTERVAL {
            info!(valid, invalid, "ETI replay progress");
            reported = Instant::now();
        }
        clock.advance(Duration::from_millis(24));
    }
    info!(valid, invalid, "ETI input ended");
    Ok(())
}

/// Distinguish a clean EOF from a truncated final frame. Read::read may return
/// fewer bytes than requested even when the input has not ended.
fn read_frame(source: &mut impl Read, buffer: &mut [u8]) -> io::Result<bool> {
    let mut filled = 0;
    while filled < buffer.len() {
        match source.read(&mut buffer[filled..]) {
            Ok(0) if filled == 0 => return Ok(false),
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "truncated input frame",
                ))
            }
            Ok(count) => filled += count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(true)
}

/// Advance against an absolute media clock so processing and sleep overhead
/// do not accumulate into a slower replay rate.
struct ReplayClock {
    deadline: Instant,
}

impl ReplayClock {
    fn new() -> Self {
        Self {
            deadline: Instant::now(),
        }
    }

    fn advance(&mut self, duration: Duration) {
        self.deadline += duration;
        thread::sleep(self.deadline.saturating_duration_since(Instant::now()));
    }
}

#[derive(Default)]
struct IqDecoder {
    receiver: DabReceiver,
    encoder: EdiEncoder,
    samples: Vec<Complex<f32>>,
    pending_i: Option<u8>,
    sample_count: u64,
}

impl IqDecoder {
    fn feed(&mut self, bytes: &[u8], server: &EdiServer) {
        self.decode_samples(bytes);
        for cif in self.receiver.process(&self.samples) {
            server.publish(encode_cif(&mut self.encoder, &cif));
        }
    }

    fn decode_samples(&mut self, mut bytes: &[u8]) {
        self.samples.clear();
        if bytes.is_empty() {
            return;
        }
        if let Some(i) = self.pending_i.take() {
            self.samples.push(cu8_sample(i, bytes[0]));
            bytes = &bytes[1..];
        }
        let (pairs, remainder) = bytes.as_chunks::<2>();
        self.samples
            .extend(pairs.iter().map(|&[i, q]| cu8_sample(i, q)));
        self.pending_i = remainder.first().copied();
        self.sample_count += self.samples.len() as u64;
    }

    fn finish(&self) -> io::Result<()> {
        if self.pending_i.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "IQ input ended halfway through an I/Q sample",
            ));
        }
        Ok(())
    }
}

fn cu8_sample(i: u8, q: u8) -> Complex<f32> {
    Complex::new(
        (f32::from(i) - 127.5) / 128.0,
        (f32::from(q) - 127.5) / 128.0,
    )
}

fn encode_cif(encoder: &mut EdiEncoder, cif: &DabCif) -> Vec<u8> {
    let subchannels: Vec<_> = cif
        .subchannels
        .iter()
        .map(|subch| Subchannel {
            id: subch.id,
            start_address: subch.start_address,
            protection: subch.tpl,
            data: &subch.data,
        })
        .collect();
    encoder.encode_cif(cif.cif_count, &cif.fic, &subchannels)
}

fn receive_iq(mut source: impl Read, server: &EdiServer) -> io::Result<()> {
    let mut decoder = IqDecoder::default();
    let mut clock = ReplayClock::new();
    let mut progress = Progress::new(false);
    let mut buffer = [0; 16_384];
    loop {
        let count = match source.read(&mut buffer) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            result => result?,
        };
        if count == 0 {
            break;
        }
        decoder.feed(&buffer[..count], server);
        progress.report(&decoder, false);
        clock.advance(Duration::from_secs_f64(
            count as f64 / (2.0 * f64::from(SAMPLE_RATE)),
        ));
    }
    decoder.finish()?;
    progress.report(&decoder, true);
    info!("IQ input ended");
    Ok(())
}

fn receive_rtl_sdr(args: &Args, server: &EdiServer) -> Result<(), Box<dyn std::error::Error>> {
    let frequency = channel_frequency(&args.channel).expect("validated DAB channel");
    let mut sdr = RtlSdr::open_first()?;
    sdr.set_sample_rate(SAMPLE_RATE)?;
    sdr.set_center_freq(frequency)?;
    let mut automatic_gain = if args.gain_auto {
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
    let gain = automatic_gain
        .as_ref()
        .map(AutoGain::gain)
        .or_else(|| nearest_gain(sdr.gains(), args.gain_tenths_db))
        .unwrap_or(args.gain_tenths_db);
    sdr.set_gain_manual(gain)?;
    // rs-rtl 0.5.1 read_gain() exposes an R82xx register-derived code;
    // dividing it by ten does not confirm the configured manual gain.
    info!(
        requested_db = f64::from(args.gain_tenths_db) / 10.0,
        configured_db = f64::from(gain) / 10.0,
        automatic = args.gain_auto,
        "RTL-SDR tuner gain configured"
    );
    info!(channel = %args.channel, frequency, sample_rate = sdr.sample_rate(), "RTL-SDR tuned");
    if cfg!(debug_assertions) {
        warn!("Debug builds may not keep up with live IQ; use cargo run --release for reception");
    }
    let source = sdr.start_streaming()?;
    let control = source.control_handle();
    let mut decoder = IqDecoder::default();
    let mut progress = Progress::new(true);
    let mut last_input = Instant::now();
    loop {
        match source.try_recv()? {
            TryRecv::Item(bytes) => {
                decoder.feed(&bytes, server);
                if let Some(change) = automatic_gain
                    .as_mut()
                    .and_then(|agc| agc.observe(&bytes, decoder.receiver.stats()))
                {
                    control.set_gain(change.gain_tenths_db)?;
                    info!(
                        gain_db = f64::from(change.gain_tenths_db) / 10.0,
                        rms_dbfs = change.rms_dbfs,
                        clipped_percent = change.clipped_percent,
                        "Automatic tuner gain change requested"
                    );
                }
                last_input = Instant::now();
            }
            TryRecv::Empty => {
                if last_input.elapsed() >= Duration::from_secs(10) {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "RTL-SDR has not delivered IQ samples for 10 seconds",
                    )
                    .into());
                }
                thread::sleep(Duration::from_millis(5));
            }
            TryRecv::End => break,
        }
        progress.report(&decoder, false);
    }
    decoder.finish()?;
    progress.report(&decoder, true);
    debug!(
        dropped_chunks = source.dropped_chunks(),
        "RTL-SDR stream ended"
    );
    Ok(())
}

struct Progress {
    last_report: Instant,
    last_sample_count: u64,
    live: bool,
}

impl Progress {
    fn new(live: bool) -> Self {
        Self {
            last_report: Instant::now(),
            last_sample_count: 0,
            live,
        }
    }

    fn report(&mut self, decoder: &IqDecoder, force: bool) {
        let elapsed = self.last_report.elapsed();
        if !force && elapsed < REPORT_INTERVAL {
            return;
        }
        let stats = decoder.receiver.stats();
        let sample_rate =
            (decoder.sample_count - self.last_sample_count) as f64 / elapsed.as_secs_f64();
        info!(
            ofdm_frames = stats.ofdm_frames,
            valid_fibs = stats.valid_fibs,
            invalid_fibs = stats.invalid_fibs,
            resynchronizations = stats.resynchronizations,
            emitted_cifs = stats.emitted_cifs,
            subchannels = decoder.receiver.ensemble().subchannels.len(),
            samples_per_second = sample_rate.round() as u64,
            "Receiver progress"
        );
        if self.live && !force && sample_rate < f64::from(SAMPLE_RATE) * 0.9 {
            warn!(
                samples_per_second = sample_rate.round() as u64,
                expected = SAMPLE_RATE,
                "IQ processing is falling behind; live samples may be lost in the device"
            );
        }
        self.last_report = Instant::now();
        self.last_sample_count = decoder.sample_count;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_iq_pairs_across_odd_reads() {
        let mut decoder = IqDecoder::default();
        decoder.decode_samples(&[0, 255, 128]);
        assert_eq!(decoder.samples, [cu8_sample(0, 255)]);
        decoder.decode_samples(&[]);
        decoder.decode_samples(&[127, 1, 2]);
        assert_eq!(decoder.samples, [cu8_sample(128, 127), cu8_sample(1, 2)]);
        assert_eq!(decoder.sample_count, 3);
        decoder.finish().unwrap();
        decoder.decode_samples(&[3]);
        assert_eq!(
            decoder.finish().unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
    }

    #[test]
    fn distinguishes_clean_eof_from_a_truncated_eti_frame() {
        let mut frame = [0; ETI_FRAME_SIZE];
        assert!(!read_frame(&mut &[][..], &mut frame).unwrap());
        assert_eq!(
            read_frame(&mut &[1; 100][..], &mut frame)
                .unwrap_err()
                .kind(),
            io::ErrorKind::UnexpectedEof
        );
        assert!(read_frame(&mut &[1; ETI_FRAME_SIZE][..], &mut frame).unwrap());
    }
}
