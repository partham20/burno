//! `burno` command-line interface.

use burno_cli::{ops, run_cli, Cli};
use clap::Parser;
use std::process::ExitCode;

fn main() -> ExitCode {
    let cli = Cli::parse();
    let level = if cli.trace { log::LevelFilter::Trace } else { log::LevelFilter::Warn };
    env_logger::Builder::new().filter_level(level).format_timestamp_millis().init();
    let mut out = std::io::stdout().lock();
    ops::install_ctrlc();
    match run_cli(&cli, &mut out) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}
