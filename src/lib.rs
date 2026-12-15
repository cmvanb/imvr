//! imvr is an image viewer for Wayland.

use std::process::ExitCode;

use crate::cli::Invocation;
use crate::config::{Config, Severity};
use crate::keys::{Binds, KeyParseError, KeySequence};
use crate::playlist::{Playlist, Recursion, StdinRole};

mod app;
mod cli;
mod command;
mod config;
mod console;
mod expand;
mod image;
pub mod ipc;
mod keys;
mod playlist;
mod render;
mod repeat;
mod text;
mod types;
mod viewport;
mod window;

const HELP: &str = concat!(
    "imvr ",
    env!("CARGO_PKG_VERSION"),
    "\nAn image viewer for Wayland. See README.md and docs/ in the source for usage.\n\n",
    "imvr [-fdrxlhv] [-b background] [-c command] [-i app-id] [-n path|index]\n",
    "     [-s none|shrink|full|crop] [-t seconds] [-u linear|nearest_neighbour]\n",
    "     [-w title] [-W width] [-H height] [paths...]\n",
);

/// Runs the viewer with the process arguments and returns its exit status.
pub fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(err) => {
            eprintln!("imvr: {err:#}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> anyhow::Result<ExitCode> {
    let cli = match cli::parse(std::env::args_os().skip(1))? {
        Invocation::Help => {
            print!("{HELP}");
            return Ok(ExitCode::SUCCESS);
        }
        Invocation::Version => {
            println!("Version: {}", env!("CARGO_PKG_VERSION"));
            return Ok(ExitCode::SUCCESS);
        }
        Invocation::Run(cli) => cli,
    };

    let config = match config::find_config_path(
        |var| std::env::var_os(var),
        |path| std::fs::File::open(path).is_ok(),
    ) {
        Some(path) => {
            let config = Config::load(&path)?;
            for diagnostic in &config.diagnostics {
                eprintln!("imvr: {}: {diagnostic}", path.display());
            }
            if config
                .diagnostics
                .iter()
                .any(|d| d.severity() == Severity::Error)
            {
                return Ok(ExitCode::FAILURE);
            }
            config
        }
        None => Config::parse(""),
    };

    let mut options = config.options;
    cli.apply(&mut options);

    let mut binds = if options.suppress_default_binds {
        Binds::new()
    } else {
        Binds::with_defaults()
    };
    for (keys, commands) in &config.binds {
        match keys.parse::<KeySequence>() {
            Ok(sequence) => {
                if binds.bind(&sequence, commands).is_err() {
                    anyhow::bail!("Key combination '{keys}' conflicts with an existing bind");
                }
            }
            Err(err @ KeyParseError::LegacyShift(_)) => eprintln!("imvr: {err}"),
            Err(err) => anyhow::bail!("Invalid key combination '{keys}': {err}"),
        }
    }

    let role = playlist::stdin_role(&cli.paths)?;
    let stdin_data = match role {
        StdinRole::ImageData => Some(app::read_stdin()?),
        StdinRole::PathList | StdinRole::Unused => None,
    };
    let recursion = if options.recursive {
        Recursion::Recursive
    } else {
        Recursion::Flat
    };
    let mut list = Playlist::new();
    for path in &cli.paths {
        list.add(path, recursion);
    }

    let list_at_exit = options.list_files_at_exit;
    let remaining = app::run(app::Startup {
        options,
        aliases: config.aliases,
        binds,
        playlist: list,
        start: cli.start,
        commands: cli.commands,
        stdin_data,
        paths_from_stdin: role == StdinRole::PathList,
        app_id: cli.app_id.unwrap_or_else(|| "imvr".to_owned()),
    })?;
    if list_at_exit {
        for entry in remaining {
            println!("{entry}");
        }
    }
    Ok(ExitCode::SUCCESS)
}
