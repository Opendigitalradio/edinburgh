use std::env;
use std::fs::File;
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use edinburgh_air_receiver::eti::{self, EdiEncoder, ETI_FRAME_SIZE};

const HELP: &str = "Usage: edinburgh-air-receiver [OPTIONS]\n\
\n\
  --channel CHANNEL    DAB block (default: 12C)\n\
  --gain-db DB         RTL-SDR tuner gain in dB (default: 20.7)\n\
  --listen ADDR        EDI/TCP listen address (default: 127.0.0.1:9201)\n\
  --eti-cmdline PATH   Path to eti-cmdline RTL-SDR executable (default: vendored build)\n\
  --eti-source PATH    Path to an ETI-NI source taking channel and optional gain (optional)\n\
  --eti-file PATH      Replay a recorded ETI(NI) file instead of opening an SDR\n\
  -h, --help           Show this help\n";

struct Args {
    channel: String,
    gain_tenths_db: Option<i32>,
    listen: String,
    eti_cmdline: String,
    eti_source: Option<String>,
    eti_file: Option<String>,
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args {
        channel: "12C".into(),
        // The connected R820T receives 12C better at the user's reported
        // 20 dB setting. Its nearest supported manual gain step is 20.7 dB.
        gain_tenths_db: Some(207),
        listen: "127.0.0.1:9201".into(),
        eti_cmdline: "vendor/eti-cmdline/build/eti-cmdline-rtlsdr".into(),
        eti_source: None,
        eti_file: None,
    };
    let mut input = env::args().skip(1);
    while let Some(option) = input.next() {
        if option == "-h" || option == "--help" {
            print!("{HELP}");
            std::process::exit(0);
        }
        let value = input
            .next()
            .ok_or_else(|| format!("missing value for {option}"))?;
        match option.as_str() {
            "--channel" => args.channel = value.to_ascii_uppercase(),
            "--gain-db" => {
                let gain: f64 = value.parse().map_err(|_| "invalid gain")?;
                if !gain.is_finite() || !(0.0..=60.0).contains(&gain) {
                    return Err("gain must be between 0 and 60 dB".into());
                }
                args.gain_tenths_db = Some((gain * 10.0).round() as i32);
            }
            "--listen" => args.listen = value,
            "--eti-cmdline" => args.eti_cmdline = value,
            "--eti-source" => args.eti_source = Some(value),
            "--eti-file" => args.eti_file = Some(value),
            _ => return Err(format!("unknown option: {option}")),
        }
    }
    if args.eti_file.is_some() && args.channel != "12C" {
        return Err("--channel cannot be used with --eti-file".into());
    }
    Ok(args)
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

fn receive_eti<R: Read>(mut source: R, clients: &Clients, replay: bool) -> io::Result<()> {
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
        if replay {
            thread::sleep(Duration::from_millis(24));
        }
    }
    eprintln!("ETI stream ended; valid={valid}, invalid={invalid}");
    Ok(())
}

fn gain_percent(gain_tenths_db: i32) -> i32 {
    const SUPPORTED: [i32; 29] = [
        0, 9, 14, 27, 37, 77, 87, 125, 144, 157, 166, 197, 207, 229, 254, 280, 297, 328, 338, 364,
        372, 386, 402, 421, 434, 439, 445, 480, 496,
    ];
    let index = SUPPORTED
        .iter()
        .enumerate()
        .min_by_key(|(_, supported)| (*supported - gain_tenths_db).abs())
        .map(|(index, _)| index)
        .unwrap_or(0);
    ((index * 100) / (SUPPORTED.len() - 1)) as i32
}

fn run_child(args: &Args, clients: &Clients) -> io::Result<()> {
    let mut command = if let Some(source) = &args.eti_source {
        let mut command = Command::new(source);
        command.arg(args.channel.clone());
        if let Some(gain) = args.gain_tenths_db {
            command.arg(gain.to_string());
        }
        command
    } else {
        let mut command = Command::new(&args.eti_cmdline);
        command.args(["-C", &args.channel, "-S"]);
        if let Some(gain) = args.gain_tenths_db {
            command.args(["-G", &gain_percent(gain).to_string()]);
        }
        command
    };
    let mut child: Child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()?;
    let source = child.stdout.take().expect("piped stdout");
    let result = receive_eti(source, clients, false);
    if result.is_err() {
        let _ = child.kill();
    }
    let status = child.wait()?;
    if !status.success() {
        return Err(io::Error::other(format!("ETI source exited with {status}")));
    }
    result
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = parse_args().map_err(|message| format!("{message}\n\n{HELP}"))?;
    let clients = start_listener(&args.listen)?;
    if let Some(path) = &args.eti_file {
        receive_eti(File::open(path)?, &clients, true)?;
    } else {
        run_child(&args, &clients)?;
    }
    Ok(())
}
