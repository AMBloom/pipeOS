//! Jobs: giving one its script, and running it.

use std::path::Path;
use std::process::ExitCode;

use door::{Request, Response, Secret, When};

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

/// Sets allowed sites and bound secrets for a job.
pub fn egress(socket: &Path, job: String, hosts_arg: &str, secrets_arg: Option<&str>) -> Done {
    let hosts: Vec<String> = if hosts_arg == "none" {
        Vec::new()
    } else {
        hosts_arg
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_ascii_lowercase)
            .collect()
    };
    let secrets: Vec<String> = match secrets_arg {
        None | Some("none") => Vec::new(),
        Some(raw) => raw
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_ascii_lowercase)
            .collect(),
    };
    ask(
        socket,
        &Request::SetEgress {
            job,
            hosts,
            secrets,
            max_bytes: None,
        },
    )
    .and_then(saved)
}

/// Allows or blocks RFC1918 local-network addresses for a job.
pub fn egress_lan(socket: &Path, job: String, mode: &str) -> Result<Done, String> {
    let allow_lan = match mode {
        "allow" => true,
        "block" => false,
        _ => return Err("egress-lan takes `allow` or `block`".into()),
    };
    Ok(ask(
        socket,
        &Request::SetJobLan {
            job,
            allow_lan,
            by: "owner".into(),
        },
    )
    .and_then(saved))
}

/// Allows or blocks TLS 1.2 fallback for a job.
pub fn egress_tls12(socket: &Path, job: String, mode: &str) -> Result<Done, String> {
    let allow_tls12 = match mode {
        "allow" => true,
        "block" => false,
        _ => return Err("egress-tls12 takes `allow` or `block`".into()),
    };
    Ok(ask(
        socket,
        &Request::SetJobTls12 {
            job,
            allow_tls12,
            by: "owner".into(),
        },
    )
    .and_then(saved))
}

/// Lists every secret in the vault (metadata only).
pub fn list_secrets(socket: &Path) -> Done {
    let Response::Secrets { secrets } = ask(socket, &Request::Secrets {})? else {
        return Err(ExitCode::FAILURE);
    };
    for s in secrets {
        let kind = if s.bearer { "bearer" } else { "raw" };
        println!("{}  {}  {} ({kind})", s.name, s.host, s.header);
    }
    Ok(ExitCode::SUCCESS)
}

/// Saves a domain-bound secret from `file` into the vault.
pub fn set_secret(socket: &Path, name: String, host: String, file: &str, header_arg: Option<&str>) -> Done {
    let raw = std::fs::read_to_string(file).map_err(|e| {
        eprintln!("pipeos: {file} cannot be read: {e}");
        ExitCode::FAILURE
    })?;
    let value = raw.trim_end_matches(['\r', '\n']).to_string();
    let (header, bearer) = match header_arg {
        None => ("Authorization".into(), true),
        Some(h) if h.eq_ignore_ascii_case("Authorization") => ("Authorization".into(), true),
        Some(h) => match h.strip_prefix("bearer:") {
            Some(name) => (name.into(), true),
            None => (h.into(), false),
        },
    };
    match ask(
        socket,
        &Request::SetSecret {
            name,
            host,
            header,
            bearer,
            value: Secret::new(value),
        },
    )? {
        Response::SecretSaved { name } => {
            println!("{name}: saved");
            Ok(ExitCode::SUCCESS)
        }
        other => Err(unexpected(other)),
    }
}

/// Removes a secret from the vault.
pub fn remove_secret(socket: &Path, name: String) -> Done {
    match ask(socket, &Request::RemoveSecret { name })? {
        Response::SecretSaved { name } => {
            println!("{name}: removed");
            Ok(ExitCode::SUCCESS)
        }
        other => Err(unexpected(other)),
    }
}
