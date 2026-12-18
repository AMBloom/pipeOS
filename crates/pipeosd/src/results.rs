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

use door::{Decided, Decision, EgressSummary};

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
    // each opened once, and looked at and copied through that one opening:
    // something of the job's may have outlived it and swap a name meanwhile
    let files = left(from, user)?;
    if files.is_empty() {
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
        // a file may have grown since it was measured
        let mut room = MOST_BYTES;
        for (name, opened) in &files {
            let to = making.join(name);
            let mut file = OpenOptions::new().write(true).create_new(true).mode(0o640).open(&to)?;
            let copied = io::copy(&mut opened.take(room + 1), &mut file)?;
            if copied > room {
                return Err(io::Error::other(format!("more than {} MB", MOST_BYTES / 1024 / 1024)));
            }
            room -= copied;
            chown(&to, Some(0), Some(group))?;
            file.sync_all()?;
        }
        File::open(&making)?.sync_all()?;
        fs::rename(&making, side.join(job).join(run.to_string()))?;
        File::open(side.join(job))?.sync_all()
    };
    copy().map_err(failed)?;
    Ok(files.len())
}

/// The files a run left, each opened: plain ones, of its own, with names
/// that can be shown. Anything else refuses the whole of it.
fn left(from: &Path, user: u32) -> Result<Vec<(String, File)>, String> {
    let failed = |e: io::Error| format!("what it left cannot be read: {e}");
    let (mut names, mut bytes) = (Vec::new(), 0);
    for entry in fs::read_dir(from).map_err(failed)? {
        let entry = entry.map_err(failed)?;
        let name = entry.file_name().into_string().unwrap_or_default();
        if !is_a_file_name(&name) {
            return Err("it left a file with a name this box does not take".into());
        }
        // a link is not followed, and a pipe is not waited for
        let opened = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(entry.path());
        let not_plain = || "it left something that is not a plain file of its own".to_string();
        let opened = opened.map_err(|_| not_plain())?;
        let found = opened.metadata().map_err(failed)?;
        if !found.is_file() || found.uid() != user || found.nlink() != 1 {
            return Err(not_plain());
        }
        bytes += found.len();
        names.push((name, opened));
        if names.len() > MOST_FILES || bytes > MOST_BYTES {
            return Err(format!(
                "it left more than {MOST_FILES} files or {} MB",
                MOST_BYTES / 1024 / 1024
            ));
        }
    }
    names.sort_by(|one, other| one.0.cmp(&other.0));
    Ok(names)
}

fn is_a_file_name(name: &str) -> bool {
    // nor what turns the direction of writing, which can hide an ending
    let turns = |c: char| matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{200e}' | '\u{200f}');
    (1..=100).contains(&name.len())
        && !name.starts_with('.')
        && !name.chars().any(|c| c.is_control() || c == '/' || turns(c))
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
    let did = if approve { Decided::Approved } else { Decided::Rejected };
    write_down(&results, job, Some(run), did, by, now)?;
    let act = || {
        if !approve {
            let _ = fs::remove_file(results.join("meta").join(job).join(format!("{run}.json")));
            return fs::remove_dir_all(&held);
        }
        let group = fs::metadata(&results)?.gid();
        let side = results.join("published");
        directory(&side, 0, group, 0o750)?;
        directory(&side.join(job), 0, group, 0o750)?;
        fs::rename(&held, side.join(job).join(run.to_string()))?;
        File::open(side.join(job))?.sync_all()
    };
    act().map_err(|e| format!("it could not be {}: {e}", if approve { "approved" } else { "rejected" }))
}

/// Writes down that somebody trusted a job, or no longer does.
pub fn trusted(data: &Path, job: &str, trusted: bool, by: &str, now: u64) -> Result<(), String> {
    let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
    let did = if trusted { Decided::Trusted } else { Decided::NotTrusted };
    write_down(&folder(data), job, None, did, by, now)
}

/// Writes down that somebody allowed or blocked local-network access for a job.
pub fn lan(data: &Path, job: &str, allow_lan: bool, by: &str, now: u64) -> Result<(), String> {
    let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
    let did = if allow_lan {
        Decided::LanAllowed
    } else {
        Decided::LanBlocked
    };
    write_down(&folder(data), job, None, did, by, now)
}

/// Writes down that somebody allowed or blocked TLS 1.2 fallback for a job.
pub fn tls12(data: &Path, job: &str, allow_tls12: bool, by: &str, now: u64) -> Result<(), String> {
    let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
    let did = if allow_tls12 {
        Decided::Tls12Allowed
    } else {
        Decided::Tls12Blocked
    };
    write_down(&folder(data), job, None, did, by, now)
}

/// Saves the tamper-proof network activity summary for a job run under
/// `results/meta/JOB/RUN.json` (`0o640`, readable by the dashboard, unreachable
/// by jobs).
pub fn save_egress_meta(data: &Path, job: &str, run: u64, summary: &EgressSummary) -> Result<(), String> {
    let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
    let results = folder(data);
    let failed = |e: io::Error| format!("the egress summary could not be kept: {e}");
    let save = || {
        let group = fs::metadata(&results)?.gid();
        let meta = results.join("meta");
        directory(&meta, 0, group, 0o750)?;
        let of_job = meta.join(job);
        directory(&of_job, 0, group, 0o750)?;
        let json = serde_json::to_string(summary).map_err(io::Error::other)?;
        let beside = of_job.join(format!("{run}.json.new"));
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o640)
            .open(&beside)?;
        file.write_all(json.as_bytes())?;
        file.write_all(b"\n")?;
        chown(&beside, Some(0), Some(group))?;
        file.sync_all()?;
        fs::rename(&beside, of_job.join(format!("{run}.json")))?;
        File::open(&of_job)?.sync_all()
    };
    save().map_err(failed)
}

/// One line of JSON for each decision.
fn write_down(results: &Path, job: &str, run: Option<u64>, did: Decided, by: &str, now: u64) -> Result<(), String> {
    let (by, job) = (by.into(), job.into());
    let decision = Decision {
        by,
        did,
        job,
        run,
        when: now,
    };
    let line = serde_json::to_string(&decision).map_err(|e| e.to_string())?;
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
        let names = |left: Vec<(String, File)>| left.into_iter().map(|one| one.0).collect::<Vec<_>>();
        assert_eq!(names(left(&dir, me).unwrap()), ["a b.csv", "report.txt"]);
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
        fs::remove_dir(dir.join("more")).unwrap();
        // one that nobody writes to would be waited for without end
        let pipe = std::process::Command::new("mkfifo").arg(dir.join("pipe")).status();
        assert!(pipe.unwrap().success());
        assert!(left(&dir, me).is_err(), "a pipe");
        fs::remove_dir_all(&dir).unwrap();
    }

    fn tempdir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("pipeosd-results-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }
}
