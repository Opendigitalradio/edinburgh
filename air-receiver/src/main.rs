mod args;
mod gain;
mod input;
mod output;
mod scan;
mod sdr;

use std::process::ExitCode;

use clap::Parser;
use tracing::level_filters::LevelFilter;
use tracing_subscriber::EnvFilter;

use args::Args;
use output::EdiServer;

fn main() -> ExitCode {
    let args = Args::parse();
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| {
        EnvFilter::new(if args.verbose {
            "info,edinburgh_air_receiver=debug"
        } else {
            "info"
        })
    });
    let show_level = filter
        .max_level_hint()
        .is_some_and(|level| level >= LevelFilter::DEBUG);

    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_level(show_level)
        .with_target(show_level && !args.verbose)
        .with_writer(std::io::stderr)
        .without_time()
        .init();
    tracing::debug!(?args, "Starting air receiver");

    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!(%error, "Air receiver failed");
            ExitCode::FAILURE
        }
    }
}

fn run(args: &Args) -> Result<(), Box<dyn std::error::Error>> {
    if args.scan {
        return scan::run(args);
    }
    let server = EdiServer::bind(args.listen)?;
    input::run(args, &server)
}
