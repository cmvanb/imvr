//! Sends a command to a running imvr instance over its IPC socket.

use std::ffi::OsString;
use std::process::ExitCode;

use anyhow::Context;
use imvr::ipc;

#[derive(Debug, PartialEq)]
enum Invocation {
    Usage { program: String },
    Send { pid: u32, command: String },
}

fn parse(args: impl IntoIterator<Item = OsString>) -> anyhow::Result<Invocation> {
    let args: Vec<OsString> = args.into_iter().collect();
    let [program, pid, words @ ..] = args.as_slice() else {
        return Ok(usage(args.first()));
    };
    if words.is_empty() {
        return Ok(usage(Some(program)));
    }
    let pid = pid.to_string_lossy();
    let pid = pid.parse().with_context(|| format!("invalid pid: {pid}"))?;
    let words: Vec<_> = words.iter().map(|word| word.to_string_lossy()).collect();
    Ok(Invocation::Send {
        pid,
        command: words.join(" "),
    })
}

fn usage(program: Option<&OsString>) -> Invocation {
    Invocation::Usage {
        program: program.map_or_else(
            || "imvr-msg".to_owned(),
            |program| program.to_string_lossy().into_owned(),
        ),
    }
}

fn run() -> anyhow::Result<ExitCode> {
    match parse(std::env::args_os())? {
        Invocation::Usage { program } => {
            eprintln!("Usage: {program} <pid> <command>");
            Ok(ExitCode::from(2))
        }
        Invocation::Send { pid, command } => {
            ipc::send(&ipc::socket_path(pid), &command)?;
            Ok(ExitCode::SUCCESS)
        }
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(err) => {
            eprintln!("{err:#}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(args: &[&str]) -> Vec<OsString> {
        args.iter().map(OsString::from).collect()
    }

    #[test]
    fn parse_without_command_asks_for_usage() {
        for argv in [&["/usr/bin/imvr-msg"][..], &["/usr/bin/imvr-msg", "123"]] {
            assert_eq!(
                parse(args(argv)).unwrap(),
                Invocation::Usage {
                    program: "/usr/bin/imvr-msg".into()
                }
            );
        }
    }

    #[test]
    fn parse_rejects_non_numeric_pid() {
        let err = parse(args(&["imvr-msg", "abc", "next"])).unwrap_err();
        assert_eq!(err.to_string(), "invalid pid: abc");
    }

    #[test]
    fn parse_joins_command_words_with_spaces() {
        assert_eq!(
            parse(args(&["imvr-msg", "123", "open", "a.png", "b c.png"])).unwrap(),
            Invocation::Send {
                pid: 123,
                command: "open a.png b c.png".into()
            }
        );
    }
}
