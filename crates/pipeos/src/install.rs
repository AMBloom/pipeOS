//! The installer's screen (#426): asks at the keyboard which stick to make,
//! says what would be erased, asks again, and has `pipeosd` make it. The
//! making is the same as on a running box (`crates/pipeosd/src/installer.rs`).

use std::io::{self, Write};
use std::path::Path;
use std::process::ExitCode;

use door::{BlankStick, Request, Response};

/// Asks until the keyboard is gone, so that several can be made.
pub fn ask(socket: &Path) -> ExitCode {
    println!("\n\npipeOS {}: make a stick\n", release::Version::built_as_text());
    println!("Put a second USB stick of 8 GB or more in this machine. It will be erased.");
    println!("The drive inside the machine is not touched.");
    loop {
        let Some(answer) = typed("\nPress Enter when the stick is in: ") else {
            return ExitCode::SUCCESS;
        };
        drop(answer);
        let sticks = match door::ask(socket, &Request::Sticks {}) {
            Ok(Response::Sticks { sticks }) => sticks,
            Ok(Response::Refused { reason }) => {
                println!("The sticks could not be listed: {reason}");
                continue;
            }
            other => {
                println!("The sticks could not be listed: {other:?}");
                continue;
            }
        };
        if sticks.is_empty() {
            println!("No stick found. It must be a USB stick of 8 GB or more.");
            continue;
        }
        println!();
        for (number, stick) in (1..).zip(&sticks) {
            println!("  {number}  {}", describe(stick));
        }
        let Some(number) = typed("\nType the number of the stick to erase: ") else {
            return ExitCode::SUCCESS;
        };
        let Some(stick) = chosen(&sticks, &number) else {
            println!("Nothing was chosen.");
            continue;
        };
        println!("\nEverything on this stick will be erased: {}", describe(stick));
        match typed("Type yes to erase it: ") {
            None => return ExitCode::SUCCESS,
            Some(answer) if answer == "yes" => {}
            Some(_) => {
                println!("Nothing was erased.");
                continue;
            }
        }
        println!("\nMaking the stick. This can take several minutes. Leave both sticks in.");
        let request = Request::MakeStick {
            stick: stick.id.clone(),
        };
        match door::ask_within(socket, &request, door::UPDATE_LIMIT) {
            Ok(Response::StickMade {}) => {
                println!("\nThe stick is ready.");
                println!("Switch this machine off, take the installer's stick out, and switch it on.");
                println!("Or make another: put the next stick in.");
            }
            Ok(Response::Refused { reason }) => println!("\nThe stick was not made: {reason}"),
            other => println!("\nThe stick was not made: {other:?}"),
        }
    }
}

fn describe(stick: &BlankStick) -> String {
    let holds = if stick.empty { "empty" } else { "has something on it" };
    format!("{}, {} GB, {holds}", stick.what, stick.size / 1_000_000_000)
}

/// The stick a number typed means: only one on the list.
fn chosen<'a>(sticks: &'a [BlankStick], typed: &str) -> Option<&'a BlankStick> {
    sticks.get(typed.parse::<usize>().ok()?.checked_sub(1)?)
}

/// A line from the keyboard, or nothing when there is no more to come.
fn typed(prompt: &str) -> Option<String> {
    print!("{prompt}");
    io::stdout().flush().ok()?;
    let mut line = String::new();
    match io::stdin().read_line(&mut line) {
        Ok(0) | Err(_) => None,
        Ok(_) => Some(line.trim().to_owned()),
    }
}
