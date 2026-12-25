//! The command line.

mod run;
mod tunnels;

use std::{
    env,
    ffi::OsString,
    io::{self, Write as _},
    path::{self, PathBuf},
    process::ExitCode,
};
use wgrs_core::TunnelName;

const HELP: &str = "\
Usage: wgrs [--import] [FILE…]
       wgrs list [--json]
       wgrs up NAME…
       wgrs down NAME…
       wgrs run NAME COMMAND [ARGUMENT…]

Without a command, wgrs opens its window, or brings it to you if it is open already.

  FILE…       WireGuard configs, zip files or wgrs backups to import
  --import    choose files to import
  --help      show this help
  --version   show the version

The commands are for terminals, scripts and coding agents. They never ask for a password.

  list        show the tunnels, and which networks each of them leads to
  up          connect tunnels
  down        disconnect tunnels
  run         connect a tunnel while COMMAND runs, for example:
                wgrs run office ssh build.office.lan
              A tunnel that somebody else uses stays connected afterwards.
";

/// Packages of a single commit name it here, see `packaging/version`.
pub const VERSION: &str = match option_env!("WGRS_VERSION") {
    Some(version) => version,
    None => env!("CARGO_PKG_VERSION"),
};

/// What a start of wgrs asks for.
#[derive(Debug, Default, PartialEq)]
pub struct Request {
    pub import: bool,
    /// Absolute, because another process may handle them.
    pub files: Vec<PathBuf>,
    /// Lets a window take the focus, from the program that started this one.
    pub activation_token: Option<String>,
}

pub enum Command {
    Open(Request),
    Print(String),
    List { json: bool },
    SetActive { names: Vec<String>, active: bool },
    Run { tunnel: TunnelName, program: OsString, arguments: Vec<OsString> },
}

impl Command {
    /// Does what needs no window, or returns the request for one.
    pub fn run(self) -> Result<Request, ExitCode> {
        Err(match self {
            Self::Open(request) => return Ok(request),
            Self::Print(text) => {
                print(&text);
                ExitCode::SUCCESS
            }
            Self::List { json } => zbus::block_on(tunnels::list(json)),
            Self::SetActive { names, active } => zbus::block_on(tunnels::set_active(&names, active)),
            Self::Run { tunnel, program, arguments } => {
                zbus::block_on(run::run(tunnel, &program, &arguments))
            }
        })
    }
}

/// `print!` panics if the reader is gone, as in `wgrs list | head -1`.
fn print(text: &str) {
    let _ = io::stdout().write_all(text.as_bytes());
}

pub fn parse(arguments: impl Iterator<Item = OsString>) -> Result<Command, String> {
    let mut arguments = arguments.peekable();
    // Whoever has a file with such a name can write `./list`.
    let command = arguments.next_if(|first| matches!(first.to_str(), Some("list" | "up" | "down" | "run")));
    match command.as_ref().and_then(|command| command.to_str()) {
        Some(command) => parse_command(command, arguments.collect()),
        None => parse_request(arguments),
    }
}

fn parse_command(command: &str, mut arguments: Vec<OsString>) -> Result<Command, String> {
    let usage = |usage: &str| Err(format!("usage: wgrs {command} {usage}"));
    if arguments.first().is_some_and(|first| first == "--help" || first == "-h") {
        return Ok(Command::Print(HELP.into()));
    }
    match command {
        "list" => match arguments.as_slice() {
            [] => Ok(Command::List { json: false }),
            [json] if json == "--json" => Ok(Command::List { json: true }),
            _ => usage("[--json]"),
        },
        "run" => {
            // `wgrs run NAME -- COMMAND` is a habit from other programs.
            if arguments.get(1).is_some_and(|argument| argument == "--") {
                arguments.remove(1);
            }
            let mut arguments = arguments.into_iter();
            let (Some(tunnel), Some(program)) = (arguments.next(), arguments.next()) else {
                return usage("NAME COMMAND [ARGUMENT…]");
            };
            let tunnel = tunnel.to_string_lossy();
            let tunnel = TunnelName::new(&tunnel).map_err(|error| format!("{tunnel}: {error}"))?;
            Ok(Command::Run { tunnel, program, arguments: arguments.collect() })
        }
        _ if arguments.is_empty() => usage("NAME…"),
        _ => {
            let names = arguments.iter().map(|name| name.to_string_lossy().into_owned()).collect();
            Ok(Command::SetActive { names, active: command == "up" })
        }
    }
}

fn parse_request(arguments: impl Iterator<Item = OsString>) -> Result<Command, String> {
    let mut request = Request {
        activation_token: env::var("XDG_ACTIVATION_TOKEN").ok().filter(|token| !token.is_empty()),
        ..Request::default()
    };
    let mut only_files = false;
    for argument in arguments {
        match argument.to_str() {
            Some("--") if !only_files => only_files = true,
            Some("--help" | "-h") if !only_files => return Ok(Command::Print(HELP.into())),
            Some("--version" | "-V") if !only_files => {
                return Ok(Command::Print(format!("wgrs {VERSION}\n")));
            }
            Some("--import") if !only_files => request.import = true,
            Some(option) if !only_files && option.starts_with('-') => {
                return Err(format!("unknown option {option}, see wgrs --help"));
            }
            _ => {
                let file = path::absolute(&argument)
                    .map_err(|error| format!("cannot use {}: {error}", argument.to_string_lossy()))?;
                // Whoever guesses a command would wait for a window to end.
                if let Ok(false) = file.try_exists() {
                    let name = argument.to_string_lossy();
                    return Err(format!("there is no command or file named {name}, see wgrs --help"));
                }
                request.files.push(file);
            }
        }
    }
    Ok(Command::Open(request))
}
