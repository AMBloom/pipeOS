//! What each command does. They are kept by what they are about, one file
//! for each, and every one asks `pipeosd` through [`ask`] and [`ask_within`].

mod jobs;
mod sticks;
mod the_box;
mod versions;

use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

use door::{Request, Response};

/// How many words a command takes after its name.
pub fn takes(command: &str) -> usize {
    match command {
        "schedule" | "set-secret" => 4,
        "egress" => 3,
        "set-job" | "dashboard" | "egress-lan" | "egress-tls12" => 2,
        "remove-job" | "remove-secret" | "name" | "update" | "run-job" | "set-clock" | "updates" | "look"
        | "make-stick" | "measure" => 1,
        _ => 0,
    }
}

/// Runs a command with the words `given` after its name. `yes` is its `--yes`
/// or, for `look`, its `--daily`. An error is a command typed wrongly.
pub fn run(command: &str, socket: &Path, given: Vec<String>, yes: bool) -> Result<ExitCode, String> {
    let mut given = given.into_iter();
    let first = given.next();
    let needs = |what: &str| first.clone().ok_or_else(|| format!("{command} needs {what}"));
    let done = match command {
        "version" => the_box::version(socket),
        "hardware" => the_box::hardware(socket),
        "health" => the_box::health(socket),
        "name" => the_box::name(socket, first),
        "clock" => the_box::clock(socket, &Request::Clock {}),
        "set-clock" => {
            let Some(seconds) = first.and_then(|text| text.parse().ok()) else {
                return Err("set-clock needs a number of seconds since 1970".into());
            };
            the_box::clock(socket, &Request::SetClock { seconds })
        }
        "measure" => {
            let limit = match first.as_deref() {
                None => crate::boxes::STANDARD,
                Some("short") => crate::boxes::SHORT,
                Some(other) => return Err(format!("measure takes `short` or nothing, not '{other}'")),
            };
            Ok(crate::measure::ask(socket, limit))
        }
        "pages" => {
            crate::web::print_table();
            Ok(ExitCode::SUCCESS)
        }
        "dashboard" => {
            let address = |given: Option<String>, usual: &str| {
                let given = given.unwrap_or_else(|| usual.into());
                given
                    .parse()
                    .map_err(|_| format!("'{given}' is not an address and a port"))
            };
            let (secure, plain) = (address(first, "0.0.0.0:443")?, address(given.next(), "0.0.0.0:80")?);
            the_box::dashboard(socket, secure, plain)
        }
        "write-out" => the_box::write_out(socket),
        "update" => versions::update(socket, &needs("the image's file")?),
        "go-back" if yes => versions::go_back(socket),
        "go-back" => versions::go_back_plan(socket),
        "versions" => versions::versions(socket),
        "updates" => versions::updates(socket, first),
        "look" if yes => crate::look::daily(socket, first.as_deref()),
        "look" => versions::look(socket, first.as_deref()),
        "set-job" => {
            let (Some(job), Some(file)) = (first, given.next()) else {
                return Err("set-job needs the job's name and the script's file".into());
            };
            jobs::set(socket, job, &file)
        }
        "jobs" => jobs::list(socket),
        "schedule" => {
            let job = needs("the job's name")?;
            let words: Vec<String> = given.collect();
            jobs::schedule(socket, job, jobs::when(&words)?)
        }
        "remove-job" => jobs::remove(socket, needs("the job's name")?),
        "run-job" => jobs::run(socket, needs("the job's name")?),
        "egress" => {
            let (Some(job), Some(hosts)) = (first, given.next()) else {
                return Err("egress needs the job's name and allowed sites (or `none`)".into());
            };
            let secrets = given.next();
            jobs::egress(socket, job, &hosts, secrets.as_deref())
        }
        "egress-lan" => {
            let (Some(job), Some(mode)) = (first, given.next()) else {
                return Err("egress-lan needs the job's name and `allow` or `block`".into());
            };
            jobs::egress_lan(socket, job, &mode)?
        }
        "egress-tls12" => {
            let (Some(job), Some(mode)) = (first, given.next()) else {
                return Err("egress-tls12 needs the job's name and `allow` or `block`".into());
            };
            jobs::egress_tls12(socket, job, &mode)?
        }
        "secrets" => jobs::list_secrets(socket),
        "set-secret" => {
            let (Some(name), Some(host), Some(file)) = (first, given.next(), given.next()) else {
                return Err("set-secret needs NAME HOST FILE [HEADER]".into());
            };
            let header = given.next();
            jobs::set_secret(socket, name, host, &file, header.as_deref())
        }
        "remove-secret" => jobs::remove_secret(socket, needs("the secret's name")?),
        "installer" => Ok(crate::install::ask(socket)),
        "sticks" => sticks::list(socket),
        "make-stick" => {
            let stick = needs("the stick, as `pipeos sticks` names it")?;
            if yes {
                sticks::make(socket, stick)
            } else {
                sticks::what_is_on(socket, &stick)
            }
        }
        other => return Err(format!("unknown command '{other}'")),
    };
    Ok(done.unwrap_or_else(|failed| failed))
}

/// How a command ended. Both are exit codes: an `Err` has already said why
/// on the way out, so that `?` can be used for it.
type Done = Result<ExitCode, ExitCode>;

/// Asks `pipeosd`, and says so if it was not reached.
fn ask(socket: &Path, request: &Request) -> Result<Response, ExitCode> {
    door::ask(socket, request).map_err(|e| not_reached(socket, &e))
}

/// The same for something that takes longer than an ordinary answer.
fn ask_within(socket: &Path, request: &Request, limit: Duration) -> Result<Response, ExitCode> {
    door::ask_within(socket, request, limit).map_err(|e| not_reached(socket, &e))
}

fn not_reached(socket: &Path, why: &dyn std::fmt::Display) -> ExitCode {
    eprintln!("pipeos: pipeosd not reached at {}: {why}", socket.display());
    ExitCode::FAILURE
}

/// Says why an answer is not the one that was asked for.
fn unexpected(response: Response) -> ExitCode {
    match response {
        Response::Refused { reason } => eprintln!("pipeos: refused: {reason}"),
        other => eprintln!("pipeos: pipeosd gave an answer to a different question: {other:?}"),
    }
    ExitCode::FAILURE
}
