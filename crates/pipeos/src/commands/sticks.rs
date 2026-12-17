//! Making a pipeOS stick from a running box.

use std::path::Path;
use std::process::ExitCode;

use door::{BlankStick, Request, Response};

use super::{Done, ask, ask_within, unexpected};

/// Lists the sticks that could be written.
pub fn list(socket: &Path) -> Done {
    let found = sticks(socket)?;
    if found.is_empty() {
        println!("no stick that could be written: it must be a USB stick of 8 GB or more");
    }
    for stick in &found {
        println!("{}", describe(stick));
    }
    Ok(ExitCode::SUCCESS)
}

/// Says what making `one` of them would erase.
pub fn what_is_on(socket: &Path, one: &str) -> Done {
    let found = sticks(socket)?;
    let Some(stick) = found.iter().find(|stick| stick.id == one) else {
        eprintln!("pipeos: {one} is not a stick that could be written; see pipeos sticks");
        return Err(ExitCode::FAILURE);
    };
    println!("{}", describe(stick));
    println!("everything on it would be erased");
    println!("to make it: pipeos make-stick {one} --yes");
    Ok(ExitCode::SUCCESS)
}

pub fn make(socket: &Path, stick: String) -> Done {
    match ask_within(socket, &Request::MakeStick { stick }, door::UPDATE_LIMIT)? {
        Response::StickMade {} => {
            println!("the stick is ready, and was read back and checked");
            Ok(ExitCode::SUCCESS)
        }
        other => Err(unexpected(other)),
    }
}

fn sticks(socket: &Path) -> Result<Vec<BlankStick>, ExitCode> {
    match ask(socket, &Request::Sticks {})? {
        Response::Sticks { sticks } => Ok(sticks),
        other => Err(unexpected(other)),
    }
}

fn describe(stick: &BlankStick) -> String {
    let holds = if stick.empty { "empty" } else { "has something on it" };
    format!(
        "{}  {}, {} GB, {holds}",
        stick.id,
        stick.what,
        stick.size / 1_000_000_000
    )
}
