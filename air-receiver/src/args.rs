use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use clap::Parser;
use edinburgh_air_receiver::dab::constants::channel_frequency;

/// Receive DAB from RTL-SDR and serve EDI over TCP, or scan for ensembles.
#[derive(Debug, Parser)]
#[command(version, about, long_about = None)]
#[command(group(clap::ArgGroup::new("scan_mode").args(["scan", "http_listen"])))]
pub struct Args {
    /// Verbose logging
    #[arg(long, short = 'v')]
    pub verbose: bool,

    /// Scan Band III for ensembles and exit
    #[arg(long, conflicts_with_all = ["channel", "listen", "eti_file", "iq_file"])]
    pub scan: bool,

    /// Base scan timeout per block in seconds; activity may extend it up to twice this
    #[arg(long, value_name = "SECONDS", default_value = "2", value_parser = parse_scan_dwell, requires = "scan_mode")]
    pub scan_dwell: Duration,

    /// DAB Band III channel to receive
    #[arg(long, default_value = "12C", value_parser = parse_channel)]
    pub channel: String,

    /// Manual tuner gain in dB, or the initial gain with --gain-auto
    #[arg(
        long = "gain-db",
        value_name = "DB",
        default_value = "20.7",
        value_parser = parse_gain_db
    )]
    pub gain_tenths_db: i32,

    /// Adjust tuner gain in software using IQ level, clipping, and FIC quality
    #[arg(long)]
    pub gain_auto: bool,

    /// EDI/TCP listen address
    #[arg(long, default_value = "127.0.0.1:9201", value_name = "ADDR")]
    pub listen: SocketAddr,

    /// Optional HTTP control API listen address (live RTL-SDR only)
    #[arg(long, value_name = "ADDR", conflicts_with_all = ["scan", "eti_file", "iq_file"])]
    pub http_listen: Option<SocketAddr>,

    /// Replay ETI(NI) input instead of receiving from an SDR
    #[arg(long, value_name = "PATH", conflicts_with = "iq_file")]
    pub eti_file: Option<PathBuf>,

    /// Demodulate raw unsigned 8-bit RTL-SDR IQ input (2.048 MS/s)
    #[arg(long, value_name = "PATH", conflicts_with = "eti_file")]
    pub iq_file: Option<PathBuf>,
}

fn parse_channel(value: &str) -> Result<String, String> {
    let channel = value.trim().to_ascii_uppercase();
    if channel_frequency(&channel).is_some() {
        Ok(channel)
    } else {
        Err(format!("unknown DAB Band III channel: {value}"))
    }
}

fn parse_scan_dwell(value: &str) -> Result<Duration, String> {
    let seconds: f64 = value
        .parse()
        .map_err(|_| "scan dwell must be a number between 0.5 and 30 seconds")?;
    if !seconds.is_finite() || !(0.5..=30.0).contains(&seconds) {
        return Err("scan dwell must be between 0.5 and 30 seconds".into());
    }
    Ok(Duration::from_secs_f64(seconds))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_automatic_gain_with_an_explicit_starting_gain() {
        let args = Args::try_parse_from([
            "air-receiver",
            "--gain-auto",
            "--channel",
            "9d",
            "--gain-db",
            "20.7",
        ])
        .unwrap();
        assert!(args.gain_auto);
        assert_eq!(args.channel, "9D");
        assert_eq!(args.gain_tenths_db, 207);
    }

    #[test]
    fn scans_with_default_receive_options_and_explicit_starting_gain() {
        let args = Args::try_parse_from([
            "air-receiver",
            "--scan",
            "--gain-auto",
            "--gain-db",
            "29.7",
            "--scan-dwell",
            "3",
        ])
        .unwrap();
        assert!(args.scan && args.gain_auto);
        assert_eq!(args.gain_tenths_db, 297);
        assert_eq!(args.scan_dwell, Duration::from_secs(3));
        assert!(!Args::try_parse_from(["air-receiver"]).unwrap().scan);
    }

    #[test]
    fn rejects_scan_with_receive_sources_or_explicit_channel_and_listener() {
        for option in ["--channel", "--listen", "--eti-file", "--iq-file"] {
            let value = match option {
                "--channel" => "12C",
                "--listen" => "127.0.0.1:9201",
                _ => "capture",
            };
            assert!(Args::try_parse_from(["air-receiver", "--scan", option, value]).is_err());
        }
        assert!(Args::try_parse_from(["air-receiver", "--scan-dwell", "2"]).is_err());
        for value in ["0", "NaN", "inf", "31"] {
            assert!(
                Args::try_parse_from(["air-receiver", "--scan", "--scan-dwell", value]).is_err()
            );
        }
    }

    #[test]
    fn rejects_conflicting_sources() {
        assert!(Args::try_parse_from([
            "air-receiver",
            "--eti-file",
            "input.eti",
            "--iq-file",
            "input.cu8"
        ])
        .is_err());
    }

    #[test]
    fn http_control_requires_live_reception_and_accepts_scan_settings() {
        let args = Args::try_parse_from([
            "air-receiver",
            "--http-listen",
            "127.0.0.1:9202",
            "--scan-dwell",
            "3",
        ])
        .unwrap();
        assert_eq!(args.http_listen.unwrap().port(), 9202);
        assert_eq!(args.scan_dwell, Duration::from_secs(3));
        assert!(Args::try_parse_from(["air-receiver", "--http-listen", "invalid",]).is_err());
        for source in ["--eti-file", "--iq-file"] {
            assert!(Args::try_parse_from([
                "air-receiver",
                "--http-listen",
                "127.0.0.1:9202",
                source,
                "capture",
            ])
            .is_err());
        }
        assert!(Args::try_parse_from([
            "air-receiver",
            "--http-listen",
            "127.0.0.1:9202",
            "--scan",
        ])
        .is_err());
    }

    #[test]
    fn rejects_nonfinite_gain_and_invalid_channels_or_addresses() {
        for options in [
            ["--gain-db", "NaN"],
            ["--gain-db", "61"],
            ["--channel", "42Z"],
            ["--listen", "invalid"],
        ] {
            assert!(Args::try_parse_from(std::iter::once("air-receiver").chain(options)).is_err());
        }
    }
}
