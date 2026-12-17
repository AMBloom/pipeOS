//! The box itself: what it is, whether it is well, its name and its clock.

use std::net::SocketAddr;
use std::path::Path;
use std::process::ExitCode;

use door::{Request, Response, Verdict};

use super::{Done, ask, ask_within, unexpected};

pub fn version(socket: &Path) -> Done {
    println!("pipeos {}", release::Version::built_as_text());
    // not reached is an answer here, not a failure
    match door::ask(socket, &Request::Version {}) {
        Ok(Response::Version { version }) => println!("pipeosd {version}"),
        Ok(other) => return Err(unexpected(other)),
        Err(e) => println!("pipeosd not reached: {e}"),
    }
    Ok(ExitCode::SUCCESS)
}

pub fn hardware(socket: &Path) -> Done {
    match ask(socket, &Request::HardwareFacts {})? {
        Response::HardwareFacts {
            model,
            serial,
            firmware,
        } => {
            let show = |fact: Option<String>| fact.unwrap_or_else(|| "not given".into());
            println!("model     {}", show(model));
            println!("serial    {}", show(serial));
            println!("firmware  {}", show(firmware));
            Ok(ExitCode::SUCCESS)
        }
        other => Err(unexpected(other)),
    }
}

/// Anything but a pass fails: a verdict that did not arrive is not one.
pub fn health(socket: &Path) -> Done {
    match ask_within(socket, &Request::Health {}, door::HEALTH_LIMIT + door::TIMEOUT)? {
        Response::Health {
            verdict: Verdict::Pass {},
        } => {
            println!("pass");
            if let Ok(clock @ Response::Clock { .. }) = door::ask(socket, &Request::Clock {}) {
                let _ = show_clock(clock);
            }
            if let Ok(Response::Offer { problem: Some(why), .. }) = door::ask(socket, &Request::Offer {}) {
                println!("updates   not known: {why}");
            }
            Ok(ExitCode::SUCCESS)
        }
        Response::Health {
            verdict: Verdict::Fail { check, reason },
        } => {
            println!("fail: {check}: {reason}");
            Ok(ExitCode::FAILURE)
        }
        other => Err(unexpected(other)),
    }
}

/// Says the box's name, after giving it `new` if there is one.
pub fn name(socket: &Path, new: Option<String>) -> Done {
    let request = new.map_or(Request::Name {}, |name| Request::SetName { name });
    match ask(socket, &request)? {
        Response::Name { name } => {
            println!("{}", name.unwrap_or_else(|| "not named yet".into()));
            Ok(ExitCode::SUCCESS)
        }
        other => Err(unexpected(other)),
    }
}

/// Asks about the clock, or sets it, and says what it says.
pub fn clock(socket: &Path, request: &Request) -> Done {
    show_clock(ask(socket, request)?)
}

/// Prints what is known about the clock. One that cannot be right is a
/// failure.
fn show_clock(answer: Response) -> Done {
    let Response::Clock { now, last_set, wrong } = answer else {
        return Err(unexpected(answer));
    };
    let time = |seconds: u64| {
        let (hour, minute) = (seconds / 3600 % 24, seconds / 60 % 60);
        format!("{} {hour:02}:{minute:02} UTC", release::list::Day::from_clock(seconds))
    };
    let set = last_set.map_or("never set".into(), |set| format!("last set {}", time(set)));
    println!("clock     {}, {set}", time(now));
    Ok(match wrong {
        Some(why) => {
            println!("clock     wrong: {why}");
            ExitCode::FAILURE
        }
        None => ExitCode::SUCCESS,
    })
}

pub fn announce(socket: &Path) -> Done {
    crate::announce::serve(socket).map_err(|e| {
        eprintln!("pipeos: the name cannot be answered for: {e}");
        ExitCode::FAILURE
    })?;
    Ok(ExitCode::SUCCESS)
}

pub fn dashboard(socket: &Path, secure: SocketAddr, plain: SocketAddr) -> Done {
    crate::web::serve(socket, secure, plain).map_err(|e| {
        eprintln!("pipeos: the dashboard cannot be served: {e}");
        ExitCode::FAILURE
    })?;
    Ok(ExitCode::SUCCESS)
}

pub fn write_out(socket: &Path) -> Done {
    match ask_within(socket, &Request::WriteOut {}, door::HEALTH_LIMIT)? {
        Response::WrittenOut {} => {
            println!("written to the stick");
            Ok(ExitCode::SUCCESS)
        }
        other => Err(unexpected(other)),
    }
}
