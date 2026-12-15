//! Command-line arguments, as short options.

use std::ffi::OsString;

use thiserror::Error;

use crate::config::{Options, Problem};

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

/// Flags that set a config option: the flag, the option, and the value a
/// flag without an argument sets. A flag with `None` takes the value as its
/// argument.
const OPTION_FLAGS: [(char, &str, Option<&str>); 12] = [
    ('b', "background", None),
    ('d', "overlay", Some("true")),
    ('f', "fullscreen", Some("true")),
    ('H', "height", None),
    ('l', "list_files_at_exit", Some("true")),
    ('r', "recursive", Some("true")),
    ('s', "scaling_mode", None),
    ('t', "slideshow_duration", None),
    ('u', "upscaling_method", None),
    ('w', "title_text", None),
    ('W', "width", None),
    ('x', "loop_input", Some("false")),
];

/// The options and paths given to a viewer run.
#[derive(Debug, Default, PartialEq)]
pub struct Cli {
    /// Config option assignments as (flag, option, value), in argument order.
    options: Vec<(char, &'static str, String)>,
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
    /// Sets each option given on the command line in `options`, which hold
    /// the config file's values, since arguments take precedence. A value
    /// reads as it does in the config file.
    pub fn apply(&self, options: &mut Options) -> Result<(), CliError> {
        for &(flag, option, ref value) in &self.options {
            options
                .set(option, value)
                .map_err(|problem| CliError::InvalidValue { flag, problem })?;
        }
        Ok(())
    }
}

/// A command line the viewer aborts on.
#[derive(Debug, Error, PartialEq)]
pub enum CliError {
    #[error("unknown argument '{0}'")]
    Unknown(String),
    #[error("missing value for '-{0}'")]
    MissingValue(char),
    #[error("-{flag}: {problem}")]
    InvalidValue { flag: char, problem: Problem },
}

/// Parses arguments, without the program name.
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
            Short('n') => cli.start = Some(value(&mut parser, 'n')?),
            Short('i') => cli.app_id = Some(value(&mut parser, 'i')?),
            Short('c') => cli.commands.push(value(&mut parser, 'c')?),
            Short(flag) => {
                let Some(&(_, option, preset)) = OPTION_FLAGS.iter().find(|(f, ..)| *f == flag)
                else {
                    return Err(CliError::Unknown(flag.to_string()));
                };
                let value = match preset {
                    Some(preset) => preset.to_owned(),
                    None => value(&mut parser, flag)?,
                };
                cli.options.push((flag, option, value));
            }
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
    use crate::types::{Background, ScalingMode, Upscaling};

    fn run(args: &[&str]) -> Cli {
        match parse(args.iter().map(OsString::from)).unwrap() {
            Invocation::Run(cli) => cli,
            other => panic!("expected a run, got {other:?}"),
        }
    }

    fn applied(args: &[&str]) -> Result<Options, CliError> {
        let mut options = Options::default();
        run(args).apply(&mut options)?;
        Ok(options)
    }

    #[test]
    fn boolean_flags_override_config_options() {
        let o = applied(&["-f", "-r", "-d", "-x", "-l"]).unwrap();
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
    fn clustered_flags_and_attached_values_parse() {
        let o = applied(&["-fx", "-t5"]).unwrap();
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
            "-w",
            "photos",
        ])
        .unwrap();
        assert_eq!(
            (
                o.scaling_mode,
                o.upscaling_method,
                o.background,
                o.width,
                o.height,
                o.title_text.as_str()
            ),
            (
                ScalingMode::Crop,
                Upscaling::NearestNeighbour,
                Background::Checks,
                800,
                600,
                "photos"
            )
        );
    }

    #[test]
    fn values_read_as_in_the_config_file() {
        let o = applied(&["-W", "800px"]).unwrap();
        assert_eq!(o.width, 800);
    }

    #[test]
    fn absent_flags_keep_config_options() {
        let mut options = Options {
            fullscreen: true,
            ..Options::default()
        };
        run(&[]).apply(&mut options).unwrap();
        assert!(options.fullscreen);
    }

    #[test]
    fn invalid_value_is_an_error_naming_the_flag() {
        for (flag, value) in [('s', "fit"), ('t', "2.5s")] {
            assert!(
                matches!(
                    applied(&[&format!("-{flag}"), value]),
                    Err(CliError::InvalidValue { flag: f, .. }) if f == flag
                ),
                "-{flag} {value}"
            );
        }
    }

    #[test]
    fn unknown_option_is_an_error_naming_it() {
        let err = parse(["-z"].map(OsString::from)).unwrap_err();
        assert_eq!(err.to_string(), "unknown argument 'z'");
    }

    #[test]
    fn missing_value_is_an_error() {
        let err = parse(["-s"].map(OsString::from)).unwrap_err();
        assert_eq!(err, CliError::MissingValue('s'));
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
    fn start_and_app_id_are_kept() {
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
