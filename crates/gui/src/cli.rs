//! The command line.

use std::{
    env,
    ffi::OsString,
    path::{self, PathBuf},
};

const HELP: &str = "\
Usage: wgrs [--import] [FILE…]

Opens the window, or brings it to you if it is open already.

  FILE…       WireGuard configs, zip files or wgrs backups to import
  --import    choose files to import
  --help      show this help
  --version   show the version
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
}

pub fn parse(arguments: impl Iterator<Item = OsString>) -> Result<Command, String> {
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
                request.files.push(file);
            }
        }
    }
    Ok(Command::Open(request))
}
