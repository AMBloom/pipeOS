//! Jobs: giving one its script, and running it.

use std::path::Path;
use std::process::ExitCode;

use door::{Request, Response};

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
