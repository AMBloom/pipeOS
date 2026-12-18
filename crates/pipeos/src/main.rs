//! `pipeos`, the unprivileged program and the command people type.
//!
//! It has no privilege of its own. What needs root it asks of `pipeosd`,
//! through the door. What each command does is in `commands`.

mod announce;
mod asks;
mod install;
mod look;
mod measure;

use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str = "usage: pipeos [--socket PATH] COMMAND

  version     the version of this program and of pipeosd
  hardware    what this box's hardware says it is
  health      is this box healthy: pass, or fail and why; and what is
              known about its clock
  update FILE update to the system image in FILE, which must have its
              signature file, FILE.sig, beside it: check it, write it to
              the slot this box is not running from, read it back, check
              it again, and restart to try it once
  go-back     say which version this box ran before, and what going back
              to it would lose; nothing is changed
  go-back --yes
              restart into that version, in the other slot, and stay on
              it if it is healthy
  versions    the version running, the slot this box starts from, and
              what became of the versions that were tried
  name        this box's name
  name NEW    give this box a name
  set-job NAME FILE
              give the job NAME the script in FILE
  jobs        every job, when it runs next, and how it last went
  schedule NAME DAYS TIME ZONE
              have the job NAME run by itself, such as: schedule report
              mon,fri 16:00 Europe/London
  schedule NAME never
              no longer
  remove-job NAME
              erase the job NAME, its files and what waits for approval
  egress NAME HOSTS [SECRETS]
              set allowed sites (comma-separated, or `none`) and vault secrets
              for the job NAME
  egress-lan NAME allow|block
              allow or block local-network addresses for the job NAME
  egress-tls12 NAME allow|block
              allow or block TLS 1.2 fallback for the job NAME
  secrets     list every secret in the vault (metadata only)
  set-secret NAME HOST FILE [HEADER]
              save a secret from FILE bound to HOST
  remove-secret NAME
              remove the secret NAME from the vault
  sticks      the USB sticks a new pipeOS stick could be made on
  make-stick STICK
              say what would be erased to make STICK, one of those, a
              pipeOS stick with the version that is running
  make-stick STICK --yes
              make it: everything on it is erased
  installer   make sticks, asking at the keyboard which (the installer's
              own stick starts this)
  updates     is there a newer version this box may be offered
  updates LIST
              take the version list in the file LIST, which must have its
              signature file, LIST.sig, beside it
  look [LIST] fetch the version list, or the one at the address LIST, and
              say whether there is a newer version
  look --daily
              do that once a day until it is stopped; the box runs this
              by itself
  clock       what the clock says, when it was last set, and whether it
              can be right
  set-clock SECONDS
              set the clock: SECONDS since 1970, as `date +%s` prints
  dashboard [SECURE PLAIN]
              serve the pages a browser opens, until it is stopped: at the
              address SECURE (0.0.0.0:443), and at PLAIN (0.0.0.0:80) only
              where to find them. It also answers for the box's names on
              the local network, and keeps this box in its cluster. The
              box runs this by itself
  measure     measure how well this box's cluster shares out work: the
              record gaps between the primes below a hundred billion, on
              this box alone and then on every box. The dashboard does
              it. One line is printed, to hold beside another cluster's
  measure short
              try that out with a tenth of the numbers
  pages       every path of the dashboard, and who may ask for it
  write-out   write what is kept in memory (logs, usage, the history of
              jobs) to the stick now, and not within the hour
  run-job NAME
              run a job now, as its own user, and print what it printed

  --socket PATH   where pipeosd listens (default /run/pipeos/door.sock)";

/// In this program `println!` and `eprintln!` are these: they write the
/// line and do not mind if nobody is reading. The standard ones stop the
/// program with a crash when the reader has gone, as in `pipeos version |
/// head -n 1`.
macro_rules! println {
    ($($arg:tt)*) => {{
        use std::io::Write as _;
        let _ = writeln!(std::io::stdout(), $($arg)*);
    }};
}
macro_rules! eprintln {
    ($($arg:tt)*) => {{
        use std::io::Write as _;
        let _ = writeln!(std::io::stderr(), $($arg)*);
    }};
}

// after the two above, which they use
mod boxes;
mod commands;
mod web;

fn main() -> ExitCode {
    let mut socket = PathBuf::from(door::DEFAULT_SOCKET);
    let mut command: Option<String> = None;
    let mut given = Vec::new();
    let mut yes = false;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--socket" => match args.next() {
                Some(path) => socket = path.into(),
                None => return usage("--socket needs a value"),
            },
            "-h" | "--help" => {
                println!("{USAGE}");
                return ExitCode::SUCCESS;
            }
            "--daily" if command.as_deref() == Some("look") => yes = true,
            "--yes" if matches!(command.as_deref(), Some("go-back" | "make-stick")) => yes = true,
            other => match &command {
                None => command = Some(arg),
                Some(command) if given.len() < commands::takes(command) => given.push(arg),
                Some(_) => return usage(&format!("unexpected argument '{other}'")),
            },
        }
    }
    let Some(command) = command else {
        return usage("no command given");
    };
    commands::run(&command, &socket, given, yes).unwrap_or_else(|why| usage(&why))
}

fn usage(why: &str) -> ExitCode {
    eprintln!("pipeos: {why}\n{USAGE}");
    ExitCode::from(2)
}
