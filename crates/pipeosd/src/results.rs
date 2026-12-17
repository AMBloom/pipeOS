//! What jobs leave for people, and who let it out (#389).
//!
//! ```text
//! results/               root's; the dashboard may read, and change nothing
//!   held/JOB/RUN/        waits for somebody to approve it
//!   published/JOB/RUN/   approved, or from a job an Owner trusts
//!   decisions            who decided what, and when
//! ```
//!
//! A job writes to a folder of its own. When it has ended, and everything it
//! started has been stopped, what is there is copied here, where the job
//! cannot reach it: what somebody approves is what they saw. A run is named
//! by the second it started.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, chown};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use crate::jobs::directory;

/// The most that one run may leave.
const MOST_FILES: usize = 50;
const MOST_BYTES: u64 = 20 * 1024 * 1024;

/// How many runs of one job may wait. A job nobody looks at must not fill
/// the stick.
const MOST_WAITING: usize = 20;

/// Held while something here is moved or written.
static ONE: Mutex<()> = Mutex::new(());

pub fn folder(data: &Path) -> PathBuf {
    data.join("results")
}

/// Copies what a run left in `from`, which belongs to `user`. It says how
/// many files there were.
pub fn gather(data: &Path, job: &str, run: u64, from: &Path, user: u32, trusted: bool) -> Result<usize, String> {
    let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
    let names = left(from, user)?;
    if names.is_empty() {
        return Ok(0);
    }
    let results = folder(data);
    let side = results.join(if trusted { "published" } else { "held" });
    let failed = |e: io::Error| format!("what it left cannot be kept: {e}");
    let copy = || {
        let group = fs::metadata(&results)?.gid();
        let open = |dir: &Path| directory(dir, 0, group, 0o750);
        open(&side)?;
        open(&side.join(job))?;
        if !trusted && fs::read_dir(side.join(job))?.count() >= MOST_WAITING {
            return Err(io::Error::other(format!(
                "{MOST_WAITING} results of this job wait already"
            )));
        }
        // beside, and renamed when it is whole
        let making = results.join(".making");
        remove(&making)?;
        open(&making)?;
        for name in &names {
            let to = making.join(name);
            let mut file = OpenOptions::new().write(true).create_new(true).mode(0o640).open(&to)?;
            io::copy(&mut File::open(from.join(name))?.take(MOST_BYTES), &mut file)?;
            chown(&to, Some(0), Some(group))?;
            file.sync_all()?;
        }
        File::open(&making)?.sync_all()?;
        fs::rename(&making, side.join(job).join(run.to_string()))?;
        File::open(side.join(job))?.sync_all()
    };
    copy().map_err(failed)?;
    Ok(names.len())
}

/// The files a run left: plain ones, of its own, with names that can be
/// shown. Anything else refuses the whole of it.
fn left(from: &Path, user: u32) -> Result<Vec<String>, String> {
    let failed = |e: io::Error| format!("what it left cannot be read: {e}");
    let (mut names, mut bytes) = (Vec::new(), 0);
    for entry in fs::read_dir(from).map_err(failed)? {
        let entry = entry.map_err(failed)?;
        let found = fs::symlink_metadata(entry.path()).map_err(failed)?;
        let name = entry.file_name().into_string().unwrap_or_default();
        if !is_a_file_name(&name) {
            return Err("it left a file with a name this box does not take".into());
        }
        if !found.is_file() || found.uid() != user || found.nlink() != 1 {
            return Err(format!("it left {name}, which is not a plain file"));
        }
        bytes += found.len();
        names.push(name);
        if names.len() > MOST_FILES || bytes > MOST_BYTES {
            return Err(format!(
                "it left more than {MOST_FILES} files or {} MB",
                MOST_BYTES / 1024 / 1024
            ));
        }
    }
    names.sort();
    Ok(names)
}

fn is_a_file_name(name: &str) -> bool {
    (1..=100).contains(&name.len()) && !name.starts_with('.') && !name.chars().any(|c| c.is_control() || c == '/')
}

pub fn remove(dir: &Path) -> io::Result<()> {
    match fs::remove_dir_all(dir) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Lets a run out, or throws it away. Who did is written down first: what
/// has been published always has a name to it.
pub fn decide(data: &Path, job: &str, run: u64, approve: bool, by: &str, now: u64) -> Result<(), String> {
    let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
    let results = folder(data);
    let held = results.join("held").join(job).join(run.to_string());
    if !held.is_dir() {
        return Err("somebody has decided about that already".into());
    }
    let did = if approve { "approved" } else { "rejected" };
    write_down(&results, job, Some(run), did, by, now)?;
    let act = || {
        if !approve {
            return fs::remove_dir_all(&held);
        }
        let group = fs::metadata(&results)?.gid();
        let side = results.join("published");
        directory(&side, 0, group, 0o750)?;
        directory(&side.join(job), 0, group, 0o750)?;
        fs::rename(&held, side.join(job).join(run.to_string()))?;
        File::open(side.join(job))?.sync_all()
    };
    act().map_err(|e| format!("it could not be {did}: {e}"))
}

/// Writes down that somebody trusted a job, or no longer does.
pub fn trusted(data: &Path, job: &str, trusted: bool, by: &str, now: u64) -> Result<(), String> {
    let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
    let did = if trusted { "trusted" } else { "not trusted" };
    write_down(&folder(data), job, None, did, by, now)
}

/// One line of JSON for each decision.
fn write_down(results: &Path, job: &str, run: Option<u64>, did: &str, by: &str, now: u64) -> Result<(), String> {
    let line = serde_json::json!({"when": now, "by": by, "did": did, "job": job, "run": run});
    let path = results.join("decisions");
    let write = || {
        let mut file = OpenOptions::new().append(true).create(true).mode(0o640).open(&path)?;
        chown(&path, Some(0), Some(fs::metadata(results)?.gid()))?;
        writeln!(file, "{line}")?;
        file.sync_all()
    };
    write().map_err(|e| format!("who decided cannot be written down, so nothing was done: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_files_of_the_jobs_own_are_taken() {
        let dir = tempdir();
        let me = fs::metadata(&dir).unwrap().uid();
        fs::write(dir.join("report.txt"), "1").unwrap();
        fs::write(dir.join("a b.csv"), "2").unwrap();
        assert_eq!(left(&dir, me).unwrap(), ["a b.csv", "report.txt"]);
        assert!(left(&dir, me + 1).is_err(), "somebody else's");
        // a link to what the job may not read would be read by root
        std::os::unix::fs::symlink("/etc/shadow", dir.join("link")).unwrap();
        assert!(left(&dir, me).is_err(), "a link");
        fs::remove_file(dir.join("link")).unwrap();
        fs::hard_link(dir.join("report.txt"), dir.join("again")).unwrap();
        assert!(left(&dir, me).is_err(), "a second name for a file");
        fs::remove_file(dir.join("again")).unwrap();
        fs::create_dir(dir.join("more")).unwrap();
        assert!(left(&dir, me).is_err(), "a folder");
        fs::remove_dir_all(&dir).unwrap();
    }

    fn tempdir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("pipeosd-results-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }
}
