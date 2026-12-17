//! Blocking IQ/ETI input and the demodulator-to-EDI pipeline.

use std::fs::File;
use std::io::{self, Read};
use std::sync::mpsc::Receiver;
use std::thread;
use std::time::{Duration, Instant};

use edinburgh_air_receiver::dab::constants::{channel_frequency, SAMPLE_RATE};
use edinburgh_air_receiver::dab::receiver::{DabCif, DabReceiver};
use edinburgh_air_receiver::eti::{self, EdiEncoder, Subchannel, ETI_FRAME_SIZE};
use edinburgh_air_receiver::iq::IqSamples;
use rs_rtl::{rtlsdr::TryRecv, RtlSdr};
use tracing::{debug, info, warn};

use crate::args::Args;
use crate::control::{Command, Control};
use crate::output::EdiServer;
use crate::{scan, sdr};

const REPORT_INTERVAL: Duration = Duration::from_secs(5);

pub fn run(
    args: &Args,
    server: &EdiServer,
    control: &Control,
    commands: &Receiver<Command>,
) -> Result<(), Box<dyn std::error::Error>> {
    if let Some(path) = &args.eti_file {
        info!(path = %path.display(), "Replaying ETI input");
        receive_eti(File::open(path)?, server)?;
    } else if let Some(path) = &args.iq_file {
        info!(path = %path.display(), "Demodulating recorded IQ input");
        receive_iq(File::open(path)?, server)?;
    } else {
        receive_rtl_sdr(args, server, control, commands)?;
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
    iq: IqSamples,
}

impl IqDecoder {
    fn feed(&mut self, bytes: &[u8], server: &EdiServer) {
        for cif in self.receiver.process(self.iq.feed(bytes)) {
            server.publish(encode_cif(&mut self.encoder, &cif));
        }
    }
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
    decoder.iq.finish()?;
    progress.report(&decoder, true);
    info!("IQ input ended");
    Ok(())
}

fn receive_rtl_sdr(
    args: &Args,
    server: &EdiServer,
    control: &Control,
    commands: &Receiver<Command>,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut sdr = sdr::open()?;
    let mut channel = args.channel.clone();
    let mut encoder = EdiEncoder::new();
    loop {
        // Returning from receive_channel drops and joins the old USB stream
        // before any retune. Keep only the EDI sequence across stream changes.
        match receive_channel(
            &mut sdr,
            args,
            server,
            control,
            commands,
            &channel,
            &mut encoder,
        )? {
            Some(Command::Channel(next)) => channel = next,
            Some(Command::Scan) => {
                let result = scan::sweep(&mut sdr, args, |block, completed, detection| {
                    control.scan_progress(block, completed, detection.cloned());
                    Ok(())
                });
                let error = result.err().map(|error| error.to_string());
                if let Some(error) = &error {
                    warn!(%error, "Scan failed; restoring reception");
                }
                control.scan_finished(error);
            }
            None => return Ok(()),
        }
    }
}

fn receive_channel(
    sdr: &mut RtlSdr,
    args: &Args,
    server: &EdiServer,
    control_state: &Control,
    commands: &Receiver<Command>,
    channel: &str,
    encoder: &mut EdiEncoder,
) -> Result<Option<Command>, Box<dyn std::error::Error>> {
    let frequency = channel_frequency(channel).expect("validated DAB channel");
    sdr.set_center_freq(frequency)?;
    let mut automatic_gain = sdr::configure_gain(sdr, args)?;
    info!(
        channel,
        frequency,
        sample_rate = sdr.sample_rate(),
        "RTL-SDR tuned"
    );
    let source = sdr.start_streaming()?;
    let control = source.control_handle();
    let mut decoder = IqDecoder {
        encoder: std::mem::take(encoder),
        ..Default::default()
    };
    let mut progress = Progress::new(true);
    let mut last_input = Instant::now();
    control_state.receiving(channel);
    loop {
        if let Ok(command) = commands.try_recv() {
            *encoder = std::mem::take(&mut decoder.encoder);
            return Ok(Some(command));
        }
        match source.try_recv()? {
            TryRecv::Item(bytes) => {
                decoder.feed(&bytes, server);
                sdr::update_gain(
                    &mut automatic_gain,
                    &control,
                    &bytes,
                    decoder.receiver.stats(),
                )?;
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
    decoder.iq.finish()?;
    progress.report(&decoder, true);
    debug!(
        dropped_chunks = source.dropped_chunks(),
        "RTL-SDR stream ended"
    );
    Ok(None)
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
            (decoder.iq.sample_count() - self.last_sample_count) as f64 / elapsed.as_secs_f64();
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
        self.last_sample_count = decoder.iq.sample_count();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
