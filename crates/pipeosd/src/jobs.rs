//! Jobs, each run as a user of its own and never as root (#438).
//!
//! On the data volume:
//!
//! ```text
//! state/            root's alone
//! vault/            root's alone
//! certificate/      the dashboard's alone (the one user pipeosd answers)
//! jobs/             can be passed through, not listed
//!   NAME/           root's; the job may look in and change nothing
//!     run           what the job runs
//!     output        what it last printed; the job cannot open it
//!     last-started  when it last started, in seconds since 1970
//!     files/        the job's own, and no other job's
//! ```
//!
//! The user number of a job is the owner of its `files`. There is no second
//! record of it that could disagree. The rules for what a job may be are
//! #386's; this is only how one is kept apart from everything else.

use std::collections::BTreeSet;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt, chown};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::{Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::working::Working;

/// The user numbers jobs are given, above every number the image uses.
const FIRST_USER: u32 = 10_000;
const LAST_USER: u32 = 59_999;

/// How much of what a job printed is given back: the end of it. One byte can
/// take six in an answer, and an answer must fit in [`door::MAX_FRAME`].
const OUTPUT_SHOWN: u64 = 8 * 1024;

/// Makes the directories of the data volume and closes each to everyone but
/// the one it is for. Done at every start, and again before a job runs, so
/// that no job starts beside an open directory.
pub fn close_directories(data: &Path, state: &Path, dashboard: u32) -> Result<(), String> {
    let (vault, certificate, jobs) = (data.join("vault"), data.join("certificate"), data.join("jobs"));
    for (dir, owner, mode) in [
        (state, 0, 0o700),
        (vault.as_path(), 0, 0o700),
        (certificate.as_path(), dashboard, 0o700),
        (jobs.as_path(), 0, 0o711),
    ] {
        directory(dir, owner, mode).map_err(|e| format!("{} cannot be closed to others: {e}", dir.display()))?;
    }
    Ok(())
}

/// A directory with this owner and mode, made if it is not there.
fn directory(dir: &Path, owner: u32, mode: u32) -> io::Result<()> {
    match DirBuilder::new().mode(0o700).create(dir) {
        Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
        _ => {}
    }
    let found = fs::symlink_metadata(dir)?;
    if !found.is_dir() {
        return Err(io::Error::other("it is not a directory"));
    }
    if (found.uid(), found.gid()) != (owner, owner) {
        chown(dir, Some(owner), Some(owner))?;
    }
    if found.mode() & 0o7777 != mode {
        fs::set_permissions(dir, fs::Permissions::from_mode(mode))?;
    }
    Ok(())
}

/// Gives a job what it runs. A new job gets its folder and its user.
pub fn set(data: &Path, name: &str, script: &str) -> Result<(), String> {
    // one at a time: two new jobs must not be given the same user
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
    let jobs = data.join("jobs");
    let folder = jobs.join(name);
    let failed = |e: io::Error| format!("the job {name} was not saved: {e}");
    if folder.exists() {
        let user = user_of(&folder)?;
        return write_script(&folder, user, script).map_err(failed);
    }
    let user = next_user(&jobs)?;
    // made beside itself and renamed, so a power cut leaves no half a job;
    // a dot cannot begin a job's name
    let making = jobs.join(".making");
    let make = || {
        match fs::remove_dir_all(&making) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        directory(&making, 0, 0o750)?;
        chown(&making, None, Some(user))?;
        directory(&making.join("files"), user, 0o700)?;
        write_script(&making, user, script)?;
        fs::rename(&making, &folder)?;
        File::open(&jobs)?.sync_all()
    };
    make().map_err(failed)
}

fn write_script(folder: &Path, user: u32, script: &str) -> io::Result<()> {
    let beside = folder.join("run.new");
    let mut file = File::create(&beside)?;
    file.write_all(script.as_bytes())?;
    chown(&beside, Some(0), Some(user))?;
    file.set_permissions(fs::Permissions::from_mode(0o750))?;
    file.sync_all()?;
    fs::rename(&beside, folder.join("run"))?;
    File::open(folder)?.sync_all()
}

/// The user a job runs as. A number outside the range is refused: a folder
/// that had become root's must not make its job root.
fn user_of(folder: &Path) -> Result<u32, String> {
    let user = fs::symlink_metadata(folder.join("files"))
        .map_err(|e| format!("the job's files cannot be found: {e}"))?
        .uid();
    if (FIRST_USER..=LAST_USER).contains(&user) {
        Ok(user)
    } else {
        Err(format!("the job's files belong to user {user}, who is not a job"))
    }
}

/// One more than the highest in use.
fn next_user(jobs: &Path) -> Result<u32, String> {
    let mut next = FIRST_USER;
    for entry in fs::read_dir(jobs).map_err(|e| format!("the jobs cannot be listed: {e}"))? {
        let folder = entry.map_err(|e| format!("the jobs cannot be listed: {e}"))?.path();
        if !folder.ends_with(".making") {
            next = next.max(user_of(&folder).map_err(|e| format!("{}: {e}", folder.display()))? + 1);
        }
    }
    if next > LAST_USER {
        return Err("every user number for jobs is taken".into());
    }
    Ok(next)
}

/// How a run ended.
pub struct Ran {
    /// The number it ended with; `None` if it was stopped.
    pub code: Option<i32>,
    /// The end of what it printed.
    pub output: String,
}

/// The jobs running now. A job is not run twice at once: its user is how
/// what it leaves behind is found.
static RUNNING: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());

/// A job that is running now, if one is.
pub fn running() -> Option<String> {
    let running = RUNNING.lock().unwrap_or_else(PoisonError::into_inner);
    let name = running.first()?.file_name()?;
    Some(name.to_string_lossy().into_owned())
}

struct Running(PathBuf);

impl Running {
    fn begin(folder: &Path) -> Option<Self> {
        let mut running = RUNNING.lock().unwrap_or_else(PoisonError::into_inner);
        running.insert(folder.into()).then(|| Running(folder.into()))
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        RUNNING.lock().unwrap_or_else(PoisonError::into_inner).remove(&self.0);
    }
}

/// Writes down that a job starts now, straight to the stick: after a power
/// cut the box must not think it has yet to run, and run it twice (#520).
fn write_started(folder: &Path) -> io::Result<u64> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    let beside = folder.join("last-started.new");
    let mut file = File::create(&beside)?;
    writeln!(file, "{now}")?;
    file.sync_all()?;
    fs::rename(&beside, folder.join("last-started"))?;
    File::open(folder)?.sync_all()?;
    Ok(now)
}

/// Runs a job as its own user, and waits for it. Whatever it started and
/// left running is stopped with it.
pub fn run(data: &Path, name: &str, limit: Duration, working: &Working) -> Result<Ran, String> {
    let folder = data.join("jobs").join(name);
    if !folder.is_dir() {
        return Err(format!("there is no job {name}"));
    }
    let user = user_of(&folder)?;
    let Some(_running) = Running::begin(&folder) else {
        return Err(format!("the job {name} is already running"));
    };
    let mut output = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(folder.join("output"))
        .map_err(|e| format!("what the job prints cannot be kept: {e}"))?;
    let printed = |file: &File| file.try_clone().map_err(|e| e.to_string());
    let files = folder.join("files");
    let started_at = write_started(&folder).map_err(|e| format!("the job {name} was not started: {e}"))?;
    // Another user with no groups of root's, which the standard library
    // sees to, and no way back: setpriv makes a set-uid program powerless.
    let started = Command::new("setpriv")
        .arg("--no-new-privs")
        .arg(folder.join("run"))
        .env_clear()
        .env("PATH", "/usr/local/bin:/usr/bin:/bin")
        .env("HOME", &files)
        .current_dir(&files)
        .stdin(Stdio::null())
        .stdout(printed(&output)?)
        .stderr(printed(&output)?)
        .uid(user)
        .gid(user)
        .spawn();
    let mut child = started.map_err(|e| format!("the job {name} did not start: {e}"))?;
    let began = Instant::now();
    let ended = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) if began.elapsed() < limit => thread::sleep(Duration::from_millis(50)),
            Ok(None) => break Err(format!("the job {name} was stopped after {} seconds", limit.as_secs())),
            Err(e) => break Err(format!("the job {name} could not be waited for: {e}")),
        }
    };
    let swept = stop_all_of(user);
    let code = ended.as_ref().ok().and_then(ExitStatus::code);
    let line = serde_json::json!({"started": started_at, "seconds": began.elapsed().as_secs(), "code": code});
    if let Err(why) = working.add_to_history(name, &line.to_string()) {
        eprintln!("pipeosd: {why}");
    }
    if ended.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    swept?;
    let status = ended?;
    let length = output.metadata().map_or(0, |found| found.len());
    let mut end = Vec::new();
    output
        .seek(SeekFrom::Start(length.saturating_sub(OUTPUT_SHOWN)))
        .and_then(|_| output.take(OUTPUT_SHOWN).read_to_end(&mut end))
        .map_err(|e| format!("what the job printed cannot be read: {e}"))?;
    let mut output = String::from_utf8_lossy(&end).into_owned();
    if let Some(signal) = status.signal() {
        output.push_str(&format!("\nstopped by signal {signal}"));
    }
    Ok(Ran {
        code: status.code(),
        output,
    })
}

/// Stops every process of a job's user, until there are none: one may start
/// another while it is being stopped.
fn stop_all_of(user: u32) -> Result<(), String> {
    for _ in 0..100 {
        let left = processes_of(user).map_err(|e| format!("what is running cannot be listed: {e}"))?;
        if left.is_empty() {
            return Ok(());
        }
        // one that ended meanwhile makes kill fail, which is no matter
        let _ = Command::new("kill")
            .arg("-KILL")
            .args(&left)
            .stderr(Stdio::null())
            .status();
        thread::sleep(Duration::from_millis(20));
    }
    Err(format!("what the job started could not all be stopped (user {user})"))
}

/// The live processes of a user, from what the kernel says of each. The
/// owner of the files in `/proc` is not used: a process can change it.
fn processes_of(user: u32) -> io::Result<Vec<String>> {
    let mut found = Vec::new();
    for entry in fs::read_dir("/proc")? {
        let entry = entry?;
        let Ok(number) = entry.file_name().into_string() else {
            continue;
        };
        if !number.bytes().all(|byte| byte.is_ascii_digit()) {
            continue;
        }
        // gone since it was listed
        let Ok(status) = fs::read_to_string(entry.path().join("status")) else {
            continue;
        };
        if is_live_and_of(&status, user) {
            found.push(number);
        }
    }
    Ok(found)
}

fn is_live_and_of(status: &str, user: u32) -> bool {
    let field = |name: &str| {
        status
            .lines()
            .find_map(|line| line.strip_prefix(name))
            .and_then(|rest| rest.split_whitespace().next())
    };
    field("Uid:") == Some(user.to_string().as_str()) && field("State:") != Some("Z")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_process_is_told_by_its_user_and_not_counted_once_dead() {
        let status = |state: &str, uid: u32| format!("Name:\tx\nState:\t{state} (x)\nUid:\t{uid}\t0\t0\t0\n");
        assert!(is_live_and_of(&status("S", 10_001), 10_001));
        assert!(!is_live_and_of(&status("S", 1_000), 10_001));
        assert!(!is_live_and_of(&status("Z", 10_001), 10_001));
    }

    #[test]
    fn a_job_is_not_begun_twice_at_once() {
        let folder = Path::new("/jobs/twice");
        let first = Running::begin(folder);
        assert!(first.is_some());
        assert!(Running::begin(folder).is_none());
        drop(first);
        assert!(Running::begin(folder).is_some());
    }
}
