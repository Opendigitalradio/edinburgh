use std::fs::File;
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::mpsc::{self, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use clap::Parser;
use edinburgh_air_receiver::dab::constants::{channel_frequency, SAMPLE_RATE};
use edinburgh_air_receiver::dab::receiver::{DabCif, DabReceiver};
use edinburgh_air_receiver::eti::{self, EdiEncoder, Subchannel, ETI_FRAME_SIZE};
use num_complex::Complex;
use rs_rtl::RtlSdr;

/// Receive a DAB ensemble from RTL-SDR and serve it as EDI over TCP.
#[derive(Debug, Parser)]
#[command(version, about, long_about = None)]
struct Args {
    /// DAB Band III channel to receive
    #[arg(long, default_value = "12C", value_parser = parse_channel)]
    channel: String,

    /// Manual tuner gain in dB
    #[arg(
        long = "gain-db",
        value_name = "DB",
        default_value = "20.7",
        value_parser = parse_gain_db,
        conflicts_with = "gain_auto"
    )]
    gain_tenths_db: Option<i32>,

    /// Enable tuner automatic gain control
    #[arg(long, conflicts_with = "gain_tenths_db")]
    gain_auto: bool,

    /// EDI/TCP listen address
    #[arg(long, default_value = "127.0.0.1:9201", value_name = "ADDR")]
    listen: String,

    /// Replay ETI(NI) input instead of receiving from an SDR
    #[arg(long, value_name = "PATH", conflicts_with = "iq_file")]
    eti_file: Option<String>,

    /// Demodulate raw unsigned 8-bit RTL-SDR IQ input (2.048 MS/s)
    #[arg(long, value_name = "PATH", conflicts_with = "eti_file")]
    iq_file: Option<String>,
}

fn parse_channel(value: &str) -> Result<String, String> {
    let channel = value.to_ascii_uppercase();
    if channel_frequency(&channel).is_some() {
        Ok(channel)
    } else {
        Err(format!("unknown DAB Band III channel: {value}"))
    }
}

fn parse_gain_db(value: &str) -> Result<i32, String> {
    let gain: f64 = value
        .parse()
        .map_err(|_| "gain must be a number between 0 and 60 dB".to_string())?;
    if !gain.is_finite() || !(0.0..=60.0).contains(&gain) {
        return Err("gain must be between 0 and 60 dB".into());
    }
    Ok((gain * 10.0).round() as i32)
}

struct Client {
    frames: SyncSender<Arc<Vec<u8>>>,
    stream: TcpStream,
}

type Clients = Arc<Mutex<Vec<Client>>>;

fn start_listener(address: &str) -> io::Result<Clients> {
    let listener = TcpListener::bind(address)?;
    eprintln!("EDI/TCP listening on {}", listener.local_addr()?);
    let clients = Arc::new(Mutex::new(Vec::new()));
    let shared = Arc::clone(&clients);
    thread::spawn(move || {
        for incoming in listener.incoming() {
            match incoming {
                Ok(mut stream) => {
                    let peer = stream.peer_addr().ok();
                    let _ = stream.set_nodelay(true);
                    let sender_stream = match stream.try_clone() {
                        Ok(clone) => clone,
                        Err(error) => {
                            eprintln!("cannot clone client stream: {error}");
                            continue;
                        }
                    };
                    let (tx, rx) = mpsc::sync_channel::<Arc<Vec<u8>>>(32);
                    thread::spawn(move || {
                        for frame in rx {
                            if stream.write_all(&frame).is_err() {
                                break;
                            }
                        }
                        eprintln!("EDI client disconnected: {peer:?}");
                    });
                    eprintln!("EDI client connected: {peer:?}");
                    shared.lock().unwrap().push(Client {
                        frames: tx,
                        stream: sender_stream,
                    });
                }
                Err(error) => eprintln!("EDI accept failed: {error}"),
            }
        }
    });
    Ok(clients)
}

fn broadcast(clients: &Clients, frame: Vec<u8>) {
    let frame = Arc::new(frame);
    let mut clients = clients.lock().unwrap();
    clients.retain(|client| match client.frames.try_send(Arc::clone(&frame)) {
        Ok(()) => true,
        Err(TrySendError::Full(_)) | Err(TrySendError::Disconnected(_)) => {
            let _ = client.stream.shutdown(Shutdown::Both);
            false
        }
    });
}

fn receive_eti<R: Read>(mut source: R, clients: &Clients) -> io::Result<()> {
    let mut encoder = EdiEncoder::new();
    let mut frame = [0u8; ETI_FRAME_SIZE];
    let mut valid = 0u64;
    let mut invalid = 0u64;
    loop {
        match source.read_exact(&mut frame) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => break,
            Err(error) => return Err(error),
        }
        match eti::parse(&frame) {
            Ok(eti) => {
                broadcast(clients, encoder.encode(&eti));
                valid += 1;
                if valid % 250 == 0 {
                    eprintln!("EDI frames sent: {valid}; invalid ETI frames: {invalid}");
                }
            }
            Err(error) => {
                invalid += 1;
                if invalid <= 5 || invalid % 100 == 0 {
                    eprintln!("discarding ETI frame {invalid}: {error}");
                }
            }
        }
        thread::sleep(Duration::from_millis(24));
    }
    eprintln!("ETI stream ended; valid={valid}, invalid={invalid}");
    Ok(())
}

fn send_cif(encoder: &mut EdiEncoder, cif: &DabCif, clients: &Clients) {
    let subchannels: Vec<Subchannel<'_>> = cif
        .subchannels
        .iter()
        .map(|subch| Subchannel {
            id: subch.id,
            start_address: subch.start_address,
            protection: subch.tpl,
            data: &subch.data,
        })
        .collect();
    broadcast(
        clients,
        encoder.encode_cif(cif.cif_count, &cif.fic, &subchannels),
    );
}

fn process_iq_bytes(
    receiver: &mut DabReceiver,
    encoder: &mut EdiEncoder,
    clients: &Clients,
    bytes: &[u8],
) -> io::Result<()> {
    if bytes.len() % 2 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "truncated interleaved RTL-SDR IQ sample",
        ));
    }
    let samples: Vec<Complex<f32>> = bytes
        .chunks_exact(2)
        .map(|iq| {
            Complex::new(
                (f32::from(iq[0]) - 127.5) / 128.0,
                (f32::from(iq[1]) - 127.5) / 128.0,
            )
        })
        .collect();
    for cif in receiver.process(&samples) {
        send_cif(encoder, &cif, clients);
    }
    Ok(())
}

fn receive_iq<R: Read>(mut source: R, clients: &Clients) -> io::Result<()> {
    let mut receiver = DabReceiver::new();
    let mut encoder = EdiEncoder::new();
    let mut buffer = vec![0u8; 16_384];
    let mut sent = 0u64;
    loop {
        let count = source.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        let started = Instant::now();
        process_iq_bytes(&mut receiver, &mut encoder, clients, &buffer[..count])?;
        log_progress(&receiver, &mut sent);
        let target =
            Duration::from_nanos((count as u64 * 1_000_000_000) / (2 * SAMPLE_RATE as u64));
        thread::sleep(target.saturating_sub(started.elapsed()));
    }
    eprintln!(
        "IQ stream ended; OFDM frames={}, valid FIBs={}, emitted CIFs={}",
        receiver.stats().ofdm_frames,
        receiver.stats().valid_fibs,
        receiver.stats().emitted_cifs,
    );
    Ok(())
}

fn log_progress(receiver: &DabReceiver, sent: &mut u64) {
    let now = receiver.stats().emitted_cifs;
    if now / 250 > *sent / 250 {
        eprintln!(
            "EDI CIFs sent: {now}; OFDM frames: {}; valid FIBs: {}",
            receiver.stats().ofdm_frames,
            receiver.stats().valid_fibs,
        );
        *sent = now;
    }
}

fn receive_rtl_sdr(args: &Args, clients: &Clients) -> Result<(), Box<dyn std::error::Error>> {
    let frequency = channel_frequency(&args.channel).expect("validated DAB channel");
    let mut sdr = RtlSdr::open_first()?;
    sdr.set_sample_rate(SAMPLE_RATE)?;
    sdr.set_center_freq(frequency)?;
    if args.gain_auto {
        sdr.set_gain_auto()?;
        eprintln!("RTL-SDR automatic tuner gain enabled");
    } else {
        let requested_gain = args.gain_tenths_db.unwrap_or(207);
        let gain = sdr
            .gains()
            .iter()
            .copied()
            .min_by_key(|supported| supported.abs_diff(requested_gain))
            .unwrap_or(requested_gain);
        sdr.set_gain_manual(gain)?;
        eprintln!(
            "RTL-SDR manual tuner gain set to {:.1} dB",
            gain as f64 / 10.0
        );
    }
    eprintln!("RTL-SDR tuned to {} at {} Hz", args.channel, frequency);
    let source = sdr.start_streaming()?;
    let mut receiver = DabReceiver::new();
    let mut encoder = EdiEncoder::new();
    let mut sent = 0u64;
    while let Some(bytes) = source.recv()? {
        process_iq_bytes(&mut receiver, &mut encoder, clients, &bytes)?;
        log_progress(&receiver, &mut sent);
    }
    eprintln!(
        "RTL-SDR stream ended; OFDM frames={}, valid FIBs={}, emitted CIFs={}",
        receiver.stats().ofdm_frames,
        receiver.stats().valid_fibs,
        receiver.stats().emitted_cifs,
    );
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt().with_target(false).init();
    let args = Args::parse();
    let clients = start_listener(&args.listen)?;
    if let Some(path) = &args.eti_file {
        receive_eti(File::open(path)?, &clients)?;
    } else if let Some(path) = &args.iq_file {
        receive_iq(File::open(path)?, &clients)?;
    } else {
        receive_rtl_sdr(&args, &clients)?;
    }
    Ok(())
}
