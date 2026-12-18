//! Jobs: giving one its script, and running it.

use std::path::Path;
use std::process::ExitCode;

use door::{Request, Response, When};

use super::{Done, ask, ask_within, unexpected};

/// Gives the job the script in `file`.
pub fn set(socket: &Path, job: String, file: &str) -> Done {
    let script = std::fs::read_to_string(file).map_err(|e| {
        eprintln!("pipeos: {file} cannot be read: {e}");
        ExitCode::FAILURE
    })?;
    match ask(socket, &Request::SetJob { job, script })? {
        Response::JobSaved { job } => {
            println!("{job}: saved");
            Ok(ExitCode::SUCCESS)
        }
        other => Err(unexpected(other)),
    }
}

/// Runs a job now. It fails if the job did.
pub fn run(socket: &Path, job: String) -> Done {
    match ask_within(socket, &Request::RunJob { job }, door::JOB_LIMIT + 2 * door::TIMEOUT)? {
        Response::JobRan { code, output } => {
            println!("{}", output.trim_end_matches('\n'));
            Ok(if code == Some(0) {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            })
        }
        other => Err(unexpected(other)),
    }
}

/// What was typed after a job's name: days, a time and a zone, or `never`.
pub fn when(words: &[String]) -> Result<Option<When>, String> {
    const DAYS: [&str; 7] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];
    let usage = "schedule needs a job, days, a time and a time zone, such as: report mon,fri 16:00 Europe/London";
    let (days, time, zone) = match words {
        [never] if never == "never" => return Ok(None),
        [days, time, zone] => (days, time, zone),
        _ => return Err(usage.into()),
    };
    let number = |day: &str| {
        DAYS.iter()
            .position(|one| *one == day)
            .and_then(|at| u8::try_from(at).ok())
    };
    let days: Option<Vec<u8>> = days.split(',').map(number).collect();
    let time = time
        .split_once(':')
        .and_then(|(hour, minute)| Some((hour.parse().ok()?, minute.parse().ok()?)));
    let (Some(days), Some((hour, minute))) = (days, time) else {
        return Err(usage.into());
    };
    Ok(Some(When {
        days,
        hour,
        minute,
        zone: zone.clone(),
    }))
}

/// Has a job run by itself at these times, or never.
pub fn schedule(socket: &Path, job: String, when: Option<When>) -> Done {
    ask(socket, &Request::SetSchedule { job, when }).and_then(saved)
}

/// Takes a job away.
pub fn remove(socket: &Path, job: String) -> Done {
    ask(socket, &Request::RemoveJob { job }).and_then(saved)
}

fn saved(answer: Response) -> Done {
    match answer {
        Response::JobSaved { job } => {
            println!("{job}: done");
            Ok(ExitCode::SUCCESS)
        }
        other => Err(unexpected(other)),
    }
}

/// Every job, in a line each.
pub fn list(socket: &Path) -> Done {
    let Response::Jobs { jobs, .. } = ask(socket, &Request::Jobs {})? else {
        return Err(ExitCode::FAILURE);
    };
    for job in jobs {
        let next = job.next.unwrap_or_else(|| "no schedule".into());
        let last = match job.runs.first() {
            None => "has not run".into(),
            Some(run) => format!("last {}: {}", run.at, run.problem.as_deref().unwrap_or("worked")),
        };
        println!("{}  next: {next}  {last}", job.name);
    }
    Ok(ExitCode::SUCCESS)
}
