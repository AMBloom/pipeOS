//! `pipeos`, the unprivileged program and the command people type.
//!
//! It has no privilege of its own. What needs root it asks of `pipeosd`,
//! through the door.

mod announce;
mod install;
mod look;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use door::{Request, Response, Verdict};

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
  announce    answer for this box's name on the local network, until it
              is stopped; the box runs this by itself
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

fn main() -> ExitCode {
    let mut socket = PathBuf::from(door::DEFAULT_SOCKET);
    let mut command = None;
    let mut new_name = None;
    let mut script = None;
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
            _ if command.is_none() => command = Some(arg),
            _ if matches!(
                command.as_deref(),
                Some("name" | "update" | "set-job" | "run-job" | "set-clock" | "updates" | "look" | "make-stick")
            ) && new_name.is_none() =>
            {
                new_name = Some(arg);
            }
            _ if command.as_deref() == Some("set-job") && script.is_none() => script = Some(arg),
            other => return usage(&format!("unexpected argument '{other}'")),
        }
    }
    match command.as_deref() {
        Some("version") => {
            println!("pipeos {}", release::Version::built_as_text());
            match door::ask(&socket, &Request::Version {}) {
                Ok(Response::Version { version }) => println!("pipeosd {version}"),
                Ok(other) => return unexpected(other),
                Err(e) => println!("pipeosd not reached: {e}"),
            }
            ExitCode::SUCCESS
        }
        Some("hardware") => match door::ask(&socket, &Request::HardwareFacts {}) {
            Ok(Response::HardwareFacts {
                model,
                serial,
                firmware,
            }) => {
                let show = |fact: Option<String>| fact.unwrap_or_else(|| "not given".into());
                println!("model     {}", show(model));
                println!("serial    {}", show(serial));
                println!("firmware  {}", show(firmware));
                ExitCode::SUCCESS
            }
            Ok(other) => unexpected(other),
            Err(e) => {
                eprintln!("pipeos: pipeosd not reached at {}: {e}", socket.display());
                ExitCode::FAILURE
            }
        },
        // without --yes it is only said what going back would do
        Some("go-back") if !yes => match door::ask(&socket, &Request::GoBackPlan {}) {
            Ok(Response::GoBackPlan { slot, version, lost }) => {
                println!("going back restarts this box into version {version}, in slot {slot}");
                if lost.is_empty() {
                    println!("nothing saved since the update would be lost");
                }
                for part in lost {
                    println!("the {part} would be as it was before the update: changes to it since would be lost");
                }
                println!("to go back: pipeos go-back --yes");
                ExitCode::SUCCESS
            }
            Ok(other) => unexpected(other),
            Err(e) => {
                eprintln!("pipeos: pipeosd not reached at {}: {e}", socket.display());
                ExitCode::FAILURE
            }
        },
        Some("go-back") => match door::ask_within(&socket, &Request::GoBack {}, door::UPDATE_LIMIT) {
            Ok(Response::GoingBack { slot, version }) => {
                println!("going back to version {version} in slot {slot}; restarting to try it");
                ExitCode::SUCCESS
            }
            Ok(other) => unexpected(other),
            Err(e) => {
                eprintln!("pipeos: pipeosd not reached at {}: {e}", socket.display());
                ExitCode::FAILURE
            }
        },
        Some("update") => {
            let Some(file) = new_name else {
                return usage("update needs the image's file");
            };
            // pipeosd reads the file itself, so it needs the whole path
            let file = std::path::absolute(&file).map_or(file, |path| path.display().to_string());
            match door::ask_within(&socket, &Request::Update { file }, door::UPDATE_LIMIT) {
                Ok(Response::Written { slot, version }) => {
                    println!("version {version} written to slot {slot} and read back; restarting to try it");
                    ExitCode::SUCCESS
                }
                Ok(other) => unexpected(other),
                Err(e) => {
                    eprintln!("pipeos: pipeosd not reached at {}: {e}", socket.display());
                    ExitCode::FAILURE
                }
            }
        }
        Some("versions") => match door::ask(&socket, &Request::Versions {}) {
            Ok(Response::Versions {
                running,
                slot,
                good,
                waiting,
                tried,
            }) => {
                let slot = slot.map_or(String::new(), |slot| format!(" (slot {slot})"));
                println!("running   {running}{slot}");
                if let Some(good) = good {
                    println!("starts    slot {good}");
                }
                if let Some(version) = waiting {
                    println!("waiting   {version}, to be tried at the next start");
                }
                for entry in tried {
                    match entry.reason {
                        _ if entry.kept => println!("tried     {}: kept", entry.version),
                        Some(reason) => println!("tried     {}: rejected: {reason}", entry.version),
                        None => println!("tried     {}: rejected", entry.version),
                    }
                }
                ExitCode::SUCCESS
            }
            Ok(other) => unexpected(other),
            Err(e) => {
                eprintln!("pipeos: pipeosd not reached at {}: {e}", socket.display());
                ExitCode::FAILURE
            }
        },
        Some("name") => {
            let request = match new_name {
                Some(name) => Request::SetName { name },
                None => Request::Name {},
            };
            match door::ask(&socket, &request) {
                Ok(Response::Name { name }) => {
                    println!("{}", name.unwrap_or_else(|| "not named yet".into()));
                    ExitCode::SUCCESS
                }
                Ok(other) => unexpected(other),
                Err(e) => {
                    eprintln!("pipeos: pipeosd not reached at {}: {e}", socket.display());
                    ExitCode::FAILURE
                }
            }
        }
        Some("set-job") => {
            let (Some(job), Some(file)) = (new_name, script) else {
                return usage("set-job needs the job's name and the script's file");
            };
            let script = match std::fs::read_to_string(&file) {
                Ok(script) => script,
                Err(e) => {
                    eprintln!("pipeos: {file} cannot be read: {e}");
                    return ExitCode::FAILURE;
                }
            };
            match door::ask(&socket, &Request::SetJob { job, script }) {
                Ok(Response::JobSaved { job }) => {
                    println!("{job}: saved");
                    ExitCode::SUCCESS
                }
                Ok(other) => unexpected(other),
                Err(e) => {
                    eprintln!("pipeos: pipeosd not reached at {}: {e}", socket.display());
                    ExitCode::FAILURE
                }
            }
        }
        Some("installer") => install::ask(&socket),
        Some("sticks") => sticks(&socket, None),
        Some("make-stick") if !yes => match new_name {
            Some(stick) => sticks(&socket, Some(&stick)),
            None => usage("make-stick needs the stick, as `pipeos sticks` names it"),
        },
        Some("make-stick") => {
            let Some(stick) = new_name else {
                return usage("make-stick needs the stick, as `pipeos sticks` names it");
            };
            match door::ask_within(&socket, &Request::MakeStick { stick }, door::UPDATE_LIMIT) {
                Ok(Response::StickMade {}) => {
                    println!("the stick is ready, and was read back and checked");
                    ExitCode::SUCCESS
                }
                Ok(other) => unexpected(other),
                Err(e) => {
                    eprintln!("pipeos: pipeosd not reached at {}: {e}", socket.display());
                    ExitCode::FAILURE
                }
            }
        }
        Some("look") if yes => look::daily(&socket, new_name.as_deref()),
        Some("look") => match look::once(&socket, new_name.as_deref()) {
            Ok(()) => updates(&socket, None),
            Err(why) => {
                eprintln!("pipeos: {why}");
                ExitCode::FAILURE
            }
        },
        Some("updates") => updates(&socket, new_name),
        Some("clock") => match door::ask(&socket, &Request::Clock {}) {
            Ok(answer) => show_clock(answer),
            Err(e) => {
                eprintln!("pipeos: pipeosd not reached at {}: {e}", socket.display());
                ExitCode::FAILURE
            }
        },
        Some("set-clock") => {
            let Some(seconds) = new_name.and_then(|text| text.parse().ok()) else {
                return usage("set-clock needs a number of seconds since 1970");
            };
            match door::ask(&socket, &Request::SetClock { seconds }) {
                Ok(answer) => show_clock(answer),
                Err(e) => {
                    eprintln!("pipeos: pipeosd not reached at {}: {e}", socket.display());
                    ExitCode::FAILURE
                }
            }
        }
        Some("announce") => match announce::serve(&socket) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("pipeos: the name cannot be answered for: {e}");
                ExitCode::FAILURE
            }
        },
        Some("write-out") => match door::ask_within(&socket, &Request::WriteOut {}, door::HEALTH_LIMIT) {
            Ok(Response::WrittenOut {}) => {
                println!("written to the stick");
                ExitCode::SUCCESS
            }
            Ok(other) => unexpected(other),
            Err(e) => {
                eprintln!("pipeos: pipeosd not reached at {}: {e}", socket.display());
                ExitCode::FAILURE
            }
        },
        Some("run-job") => {
            let Some(job) = new_name else {
                return usage("run-job needs the job's name");
            };
            match door::ask_within(&socket, &Request::RunJob { job }, door::JOB_LIMIT + 2 * door::TIMEOUT) {
                Ok(Response::JobRan { code, output }) => {
                    println!("{}", output.trim_end_matches('\n'));
                    if code == Some(0) {
                        ExitCode::SUCCESS
                    } else {
                        ExitCode::FAILURE
                    }
                }
                Ok(other) => unexpected(other),
                Err(e) => {
                    eprintln!("pipeos: pipeosd not reached at {}: {e}", socket.display());
                    ExitCode::FAILURE
                }
            }
        }
        // anything but a pass fails: a verdict that did not arrive is not one
        Some("health") => match door::ask_within(&socket, &Request::Health {}, door::HEALTH_LIMIT + door::TIMEOUT) {
            Ok(Response::Health {
                verdict: Verdict::Pass {},
            }) => {
                println!("pass");
                if let Ok(clock @ Response::Clock { .. }) = door::ask(&socket, &Request::Clock {}) {
                    let _ = show_clock(clock);
                }
                if let Ok(Response::Offer { problem: Some(why), .. }) = door::ask(&socket, &Request::Offer {}) {
                    println!("updates   not known: {why}");
                }
                ExitCode::SUCCESS
            }
            Ok(Response::Health {
                verdict: Verdict::Fail { check, reason },
            }) => {
                println!("fail: {check}: {reason}");
                ExitCode::FAILURE
            }
            Ok(other) => unexpected(other),
            Err(e) => {
                eprintln!("pipeos: pipeosd not reached at {}: {e}", socket.display());
                ExitCode::FAILURE
            }
        },
        Some(other) => usage(&format!("unknown command '{other}'")),
        None => usage("no command given"),
    }
}

/// Lists the sticks that could be written, or says what making `one` of
/// them would erase.
fn sticks(socket: &Path, one: Option<&str>) -> ExitCode {
    let found = match door::ask(socket, &Request::Sticks {}) {
        Ok(Response::Sticks { sticks }) => sticks,
        Ok(other) => return unexpected(other),
        Err(e) => {
            eprintln!("pipeos: pipeosd not reached at {}: {e}", socket.display());
            return ExitCode::FAILURE;
        }
    };
    let holds = |stick: &door::BlankStick| if stick.empty { "empty" } else { "has something on it" };
    let Some(one) = one else {
        if found.is_empty() {
            println!("no stick that could be written: it must be a USB stick of 8 GB or more");
        }
        for stick in found {
            let size = stick.size / 1_000_000_000;
            println!("{}  {}, {size} GB, {}", stick.id, stick.what, holds(&stick));
        }
        return ExitCode::SUCCESS;
    };
    let Some(stick) = found.iter().find(|stick| stick.id == one) else {
        eprintln!("pipeos: {one} is not a stick that could be written; see pipeos sticks");
        return ExitCode::FAILURE;
    };
    println!(
        "{}  {}, {} GB, {}",
        one,
        stick.what,
        stick.size / 1_000_000_000,
        holds(stick)
    );
    println!("everything on it would be erased");
    println!("to make it: pipeos make-stick {one} --yes");
    ExitCode::SUCCESS
}

/// Says whether there is a newer version, after giving `pipeosd` the version
/// list in `file`, if there is one.
fn updates(socket: &Path, file: Option<String>) -> ExitCode {
    let request = match file {
        None => Request::Offer {},
        Some(file) => {
            let read = |name: String| std::fs::read_to_string(&name).map_err(|e| format!("{name}: {e}"));
            match (read(file.clone()), read(format!("{file}.sig"))) {
                (Ok(list), Ok(signature)) => Request::AcceptList { list, signature },
                (Err(e), _) | (_, Err(e)) => {
                    eprintln!("pipeos: {e}");
                    return ExitCode::FAILURE;
                }
            }
        }
    };
    let (running, newer, signed, problem) = match door::ask(socket, &request) {
        Ok(Response::Offer {
            running,
            newer,
            signed,
            problem,
        }) => (running, newer, signed, problem),
        Ok(other) => return unexpected(other),
        Err(e) => {
            eprintln!("pipeos: pipeosd not reached at {}: {e}", socket.display());
            return ExitCode::FAILURE;
        }
    };
    println!("running   {running}");
    if let Some(why) = problem {
        println!("updates   not known: {why}");
        return ExitCode::FAILURE;
    }
    let newer = newer.map_or("none newer".into(), |newer| format!("{newer} is newer"));
    println!("updates   {newer}, by the list of {}", signed.unwrap_or_default());
    ExitCode::SUCCESS
}

/// Prints what is known about the clock. One that cannot be right is a
/// failure.
fn show_clock(answer: Response) -> ExitCode {
    let Response::Clock { now, last_set, wrong } = answer else {
        return unexpected(answer);
    };
    let time = |seconds: u64| {
        let (hour, minute) = (seconds / 3600 % 24, seconds / 60 % 60);
        format!("{} {hour:02}:{minute:02} UTC", release::list::Day::from_clock(seconds))
    };
    let set = last_set.map_or("never set".into(), |set| format!("last set {}", time(set)));
    println!("clock     {}, {set}", time(now));
    match wrong {
        Some(why) => {
            println!("clock     wrong: {why}");
            ExitCode::FAILURE
        }
        None => ExitCode::SUCCESS,
    }
}

fn usage(why: &str) -> ExitCode {
    eprintln!("pipeos: {why}\n{USAGE}");
    ExitCode::from(2)
}

fn unexpected(response: Response) -> ExitCode {
    match response {
        Response::Refused { reason } => eprintln!("pipeos: refused: {reason}"),
        other => eprintln!("pipeos: pipeosd gave an answer to a different question: {other:?}"),
    }
    ExitCode::FAILURE
}
