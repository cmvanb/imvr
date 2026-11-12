//! Command-line arguments, with imv's short options.

use std::ffi::OsString;

use thiserror::Error;

use crate::config::Options;
use crate::types::{Background, ScalingMode, Upscaling};

/// What the command line asks for.
#[derive(Debug, PartialEq)]
pub enum Invocation {
    /// `-h`: print help and exit.
    Help,
    /// `-v`: print the version and exit.
    Version,
    /// Open a viewer.
    Run(Cli),
}

/// The options and paths given to a viewer run. Options that were not
/// given stay `None` so the config file's values hold.
#[derive(Debug, Default, PartialEq)]
pub struct Cli {
    fullscreen: bool,
    recursive: bool,
    overlay: bool,
    no_loop: bool,
    list_at_exit: bool,
    scaling: Option<ScalingMode>,
    upscaling: Option<Upscaling>,
    background: Option<Background>,
    slideshow: Option<f64>,
    width: Option<i32>,
    height: Option<i32>,
    title: Option<String>,
    /// `-n`: the path or 1-based index to show first.
    pub start: Option<String>,
    /// `-i`: the Wayland app id.
    pub app_id: Option<String>,
    /// `-c`: commands to run after the config loads, in order.
    pub commands: Vec<String>,
    /// Positional arguments: files, directories, or `-` for image data on
    /// stdin.
    pub paths: Vec<OsString>,
}

impl Cli {
    /// Overrides config `options` with every option given on the command
    /// line, as imv applies arguments after its config file.
    pub fn apply(&self, options: &mut Options) {
        options.fullscreen |= self.fullscreen;
        options.recursive |= self.recursive;
        options.overlay |= self.overlay;
        options.list_files_at_exit |= self.list_at_exit;
        if self.no_loop {
            options.loop_input = false;
        }
        if let Some(mode) = self.scaling {
            options.scaling_mode = mode;
        }
        if let Some(method) = self.upscaling {
            options.upscaling_method = method;
        }
        if let Some(background) = self.background {
            options.background = background;
        }
        if let Some(duration) = self.slideshow {
            options.slideshow_duration = duration;
        }
        if let Some(width) = self.width {
            options.width = width;
        }
        if let Some(height) = self.height {
            options.height = height;
        }
        if let Some(title) = &self.title {
            options.title_text.clone_from(title);
        }
    }
}

/// A command line imv would abort on. Messages match imv's.
#[derive(Debug, Error, PartialEq)]
pub enum CliError {
    #[error("Unknown argument '{0}'. Aborting.")]
    Unknown(String),
    #[error("Missing value for '-{0}'. Aborting.")]
    MissingValue(char),
    #[error("Invalid scaling mode. Aborting.")]
    ScalingMode,
    #[error("Invalid upscaling method. Aborting.")]
    Upscaling,
    #[error("Invalid background. Aborting.")]
    Background,
    #[error("Invalid initial width value. Aborting.")]
    Width,
    #[error("Invalid initial height value. Aborting.")]
    Height,
}

/// Parses arguments, without the program name, with imv's getopt string
/// `frdxhvli:u:s:n:b:t:c:w:W:H:`.
pub fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Invocation, CliError> {
    use lexopt::Arg::{Long, Short, Value};

    let mut parser = lexopt::Parser::from_args(args);
    let mut cli = Cli::default();
    while let Some(arg) = parser
        .next()
        .map_err(|e| CliError::Unknown(e.to_string()))?
    {
        match arg {
            Short('h') => return Ok(Invocation::Help),
            Short('v') => return Ok(Invocation::Version),
            Short('f') => cli.fullscreen = true,
            Short('r') => cli.recursive = true,
            Short('d') => cli.overlay = true,
            Short('x') => cli.no_loop = true,
            Short('l') => cli.list_at_exit = true,
            Short('n') => cli.start = Some(value(&mut parser, 'n')?),
            Short('i') => cli.app_id = Some(value(&mut parser, 'i')?),
            Short('w') => cli.title = Some(value(&mut parser, 'w')?),
            Short('c') => cli.commands.push(value(&mut parser, 'c')?),
            Short('s') => {
                cli.scaling = Some(
                    value(&mut parser, 's')?
                        .parse()
                        .map_err(|_| CliError::ScalingMode)?,
                )
            }
            Short('u') => {
                cli.upscaling = Some(
                    value(&mut parser, 'u')?
                        .parse()
                        .map_err(|_| CliError::Upscaling)?,
                )
            }
            Short('b') => {
                cli.background = Some(
                    value(&mut parser, 'b')?
                        .parse()
                        .map_err(|_| CliError::Background)?,
                )
            }
            // imv reads the duration with strtod, so text that is not a number means 0.
            Short('t') => {
                cli.slideshow = Some(value(&mut parser, 't')?.trim().parse().unwrap_or(0.0))
            }
            Short('W') => {
                cli.width = Some(
                    value(&mut parser, 'W')?
                        .parse()
                        .map_err(|_| CliError::Width)?,
                )
            }
            Short('H') => {
                cli.height = Some(
                    value(&mut parser, 'H')?
                        .parse()
                        .map_err(|_| CliError::Height)?,
                )
            }
            Short(c) => return Err(CliError::Unknown(c.to_string())),
            Long(name) => return Err(CliError::Unknown(name.to_owned())),
            Value(path) => cli.paths.push(path),
        }
    }
    Ok(Invocation::Run(cli))
}

fn value(parser: &mut lexopt::Parser, flag: char) -> Result<String, CliError> {
    let value = parser.value().map_err(|_| CliError::MissingValue(flag))?;
    Ok(value.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Options;
    use crate::types::{Background, ScalingMode, Upscaling};

    fn run(args: &[&str]) -> Cli {
        match parse(args.iter().map(OsString::from)).unwrap() {
            Invocation::Run(cli) => cli,
            other => panic!("expected a run, got {other:?}"),
        }
    }

    fn applied(args: &[&str]) -> Options {
        let mut options = Options::default();
        run(args).apply(&mut options);
        options
    }

    #[test]
    fn boolean_flags_override_config_options() {
        let o = applied(&["-f", "-r", "-d", "-x", "-l"]);
        assert_eq!(
            (
                o.fullscreen,
                o.recursive,
                o.overlay,
                o.loop_input,
                o.list_files_at_exit
            ),
            (true, true, true, false, true)
        );
    }

    #[test]
    fn clustered_flags_and_attached_values_parse_like_getopt() {
        let o = applied(&["-fx", "-t5"]);
        assert_eq!(
            (o.fullscreen, o.loop_input, o.slideshow_duration),
            (true, false, 5.0)
        );
    }

    #[test]
    fn value_options_override_config_options() {
        let o = applied(&[
            "-s",
            "crop",
            "-u",
            "nearest_neighbour",
            "-b",
            "checks",
            "-W",
            "800",
            "-H",
            "600",
        ]);
        assert_eq!(
            (
                o.scaling_mode,
                o.upscaling_method,
                o.background,
                o.width,
                o.height
            ),
            (
                ScalingMode::Crop,
                Upscaling::NearestNeighbour,
                Background::Checks,
                800,
                600
            )
        );
    }

    #[test]
    fn absent_flags_keep_config_options() {
        let mut options = Options {
            fullscreen: true,
            ..Options::default()
        };
        run(&[]).apply(&mut options);
        assert!(options.fullscreen);
    }

    #[test]
    fn title_flag_replaces_title_text() {
        assert_eq!(applied(&["-w", "photos"]).title_text, "photos");
    }

    #[test]
    fn invalid_scaling_mode_is_an_error() {
        let err = parse(["-s", "fit"].map(OsString::from)).unwrap_err();
        assert_eq!(err.to_string(), "Invalid scaling mode. Aborting.");
    }

    #[test]
    fn unknown_option_is_an_error_naming_it() {
        let err = parse(["-z"].map(OsString::from)).unwrap_err();
        assert_eq!(err.to_string(), "Unknown argument 'z'. Aborting.");
    }

    #[test]
    fn startup_commands_keep_their_order() {
        assert_eq!(
            run(&["-c", "next", "-c", "zoom 1"]).commands,
            ["next", "zoom 1"]
        );
    }

    #[test]
    fn positional_arguments_become_paths_including_stdin_dash() {
        assert_eq!(
            run(&["-f", "a.png", "-", "dir"]).paths,
            ["a.png", "-", "dir"]
        );
    }

    #[test]
    fn double_dash_ends_options() {
        assert_eq!(run(&["--", "-f"]).paths, ["-f"]);
    }

    #[test]
    fn start_app_id_and_title_are_kept() {
        let cli = run(&["-n", "3", "-i", "viewer"]);
        assert_eq!(
            (cli.start.as_deref(), cli.app_id.as_deref()),
            (Some("3"), Some("viewer"))
        );
    }

    #[test]
    fn help_and_version_flags_stop_parsing() {
        let help = parse(["-h", "-z"].map(OsString::from)).unwrap();
        let version = parse(["-v"].map(OsString::from)).unwrap();
        assert_eq!((help, version), (Invocation::Help, Invocation::Version));
    }
}
