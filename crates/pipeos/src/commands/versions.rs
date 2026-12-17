//! Versions: updating, going back, and whether there is a newer one.

use std::path::Path;
use std::process::ExitCode;

use door::{Request, Response};

use super::{Done, ask, ask_within, unexpected};

pub fn update(socket: &Path, file: &str) -> Done {
    // pipeosd reads the file itself, so it needs the whole path
    let file = std::path::absolute(file).map_or_else(|_| file.into(), |path| path.display().to_string());
    match ask_within(socket, &Request::Update { file }, door::UPDATE_LIMIT)? {
        Response::Written { slot, version } => {
            println!("version {version} written to slot {slot} and read back; restarting to try it");
            Ok(ExitCode::SUCCESS)
        }
        other => Err(unexpected(other)),
    }
}

/// Only says what going back would do.
pub fn go_back_plan(socket: &Path) -> Done {
    match ask(socket, &Request::GoBackPlan {})? {
        Response::GoBackPlan { slot, version, lost } => {
            println!("going back restarts this box into version {version}, in slot {slot}");
            if lost.is_empty() {
                println!("nothing saved since the update would be lost");
            }
            for part in lost {
                println!("the {part} would be as it was before the update: changes to it since would be lost");
            }
            println!("to go back: pipeos go-back --yes");
            Ok(ExitCode::SUCCESS)
        }
        other => Err(unexpected(other)),
    }
}

pub fn go_back(socket: &Path) -> Done {
    match ask_within(socket, &Request::GoBack {}, door::UPDATE_LIMIT)? {
        Response::GoingBack { slot, version } => {
            println!("going back to version {version} in slot {slot}; restarting to try it");
            Ok(ExitCode::SUCCESS)
        }
        other => Err(unexpected(other)),
    }
}

pub fn versions(socket: &Path) -> Done {
    match ask(socket, &Request::Versions {})? {
        Response::Versions {
            running,
            slot,
            good,
            waiting,
            tried,
        } => {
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
            Ok(ExitCode::SUCCESS)
        }
        other => Err(unexpected(other)),
    }
}

/// Fetches the version list, and says whether there is a newer version.
pub fn look(socket: &Path, from: Option<&str>) -> Done {
    crate::look::once(socket, from).map_err(|why| {
        eprintln!("pipeos: {why}");
        ExitCode::FAILURE
    })?;
    updates(socket, None)
}

/// Says whether there is a newer version, after giving `pipeosd` the version
/// list in `file`, if there is one.
pub fn updates(socket: &Path, file: Option<String>) -> Done {
    let request = match file {
        None => Request::Offer {},
        Some(file) => {
            let read = |name: String| {
                std::fs::read_to_string(&name).map_err(|e| {
                    eprintln!("pipeos: {name}: {e}");
                    ExitCode::FAILURE
                })
            };
            Request::AcceptList {
                list: read(file.clone())?,
                signature: read(format!("{file}.sig"))?,
            }
        }
    };
    let (running, newer, signed, problem) = match ask(socket, &request)? {
        Response::Offer {
            running,
            newer,
            signed,
            problem,
        } => (running, newer, signed, problem),
        other => return Err(unexpected(other)),
    };
    println!("running   {running}");
    if let Some(why) = problem {
        println!("updates   not known: {why}");
        return Ok(ExitCode::FAILURE);
    }
    let newer = newer.map_or("none newer".into(), |newer| format!("{newer} is newer"));
    println!("updates   {newer}, by the list of {}", signed.unwrap_or_default());
    Ok(ExitCode::SUCCESS)
}
