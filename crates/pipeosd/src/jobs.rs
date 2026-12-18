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
//!     plan          when it runs by itself, and whether it is trusted
//!     files/        the job's own, and no other job's
//!     results/      the job's own, and empty at each start: what it leaves
//!                   here is for people (`results.rs`)
//! results/          what is for people, where no job can reach it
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

use door::{EgressPolicy, EgressSummary, Job, JobRun, When};
use serde::{Deserialize, Serialize};

use crate::working::Working;
use crate::{egress, results, state, vault, when};

/// The most jobs a box has, so that all of them fit in one answer.
const MOST_JOBS: usize = 50;

/// How many of its last runs a job is shown with.
const RUNS_SHOWN: usize = 5;

/// The largest file a job can write, in bytes. How much it writes in all
/// has no limit yet.
const LARGEST_FILE: u64 = 64 * 1024 * 1024;

/// How many processes a job has at once.
const MOST_PROCESSES: u32 = 512;

/// How much of why a run did not work is kept: a job has a say in it.
const WHY_SHOWN: usize = 120;

/// The longest script: as JSON it must fit in a request.
const LONGEST_SCRIPT: usize = 32 * 1024;

/// Maximum allowed hosts and bound secrets per job.
const MOST_HOSTS: usize = 20;
const MOST_JOB_SECRETS: usize = 20;
const MIN_EGRESS_BYTES: u64 = 1024;
const MAX_EGRESS_BYTES: u64 = 500 * 1024 * 1024;

/// Held while a job is made, changed or removed: two new ones must not be
/// given the same user.
static ONE: Mutex<()> = Mutex::new(());

/// What a job's `plan` says. A field that another version added is no
/// reason not to run it.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Plan {
    when: Option<When>,
    /// When that was set: a time that was before it is not caught up with.
    since: u64,
    trusted: bool,
    egress: EgressPolicy,
}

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
    let results = results::folder(data);
    for (dir, owner, group, mode) in [
        (state, 0, 0, 0o700),
        (vault.as_path(), 0, 0, 0o700),
        (certificate.as_path(), dashboard, dashboard, 0o700),
        (jobs.as_path(), 0, 0, 0o711),
        (results.as_path(), 0, dashboard, 0o750),
    ] {
        directory(dir, owner, group, mode).map_err(|e| format!("{} cannot be closed to others: {e}", dir.display()))?;
    }
    Ok(())
}

/// A directory with this owner, group and mode, made if it is not there.
pub fn directory(dir: &Path, owner: u32, group: u32, mode: u32) -> io::Result<()> {
    match DirBuilder::new().mode(0o700).create(dir) {
        Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
        _ => {}
    }
    let found = fs::symlink_metadata(dir)?;
    if !found.is_dir() {
        return Err(io::Error::other("it is not a directory"));
    }
    if (found.uid(), found.gid()) != (owner, group) {
        chown(dir, Some(owner), Some(group))?;
    }
    if found.mode() & 0o7777 != mode {
        fs::set_permissions(dir, fs::Permissions::from_mode(mode))?;
    }
    Ok(())
}

/// Gives a job what it runs. A new job gets its folder and its user.
pub fn set(data: &Path, name: &str, script: &str) -> Result<(), String> {
    if script.len() > LONGEST_SCRIPT {
        return Err(format!("a script is at most {} KB", LONGEST_SCRIPT / 1024));
    }
    if !script.starts_with("#!") {
        return Err("a script's first line says what runs it, such as #!/bin/sh".into());
    }
    // what a browser sends has other line ends, and the first line would
    // name a program that is not there
    let script = &script.replace("\r\n", "\n");
    let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
    let jobs = data.join("jobs");
    let folder = jobs.join(name);
    let failed = |e: io::Error| format!("the job {name} was not saved: {e}");
    if folder.exists() {
        let user = user_of(&folder)?;
        return write_script(&folder, user, script).map_err(failed);
    }
    if names(data)?.len() >= MOST_JOBS {
        return Err(format!("a box has at most {MOST_JOBS} jobs"));
    }
    let user = next_user(&jobs)?;
    // made beside itself and renamed, so a power cut leaves no half a job;
    // a dot cannot begin a job's name
    let making = jobs.join(".making");
    let make = || {
        results::remove(&making)?;
        directory(&making, 0, user, 0o750)?;
        directory(&making.join("files"), user, user, 0o700)?;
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

/// The names of the jobs.
fn names(data: &Path) -> Result<Vec<String>, String> {
    let failed = |e: io::Error| format!("the jobs cannot be listed: {e}");
    let mut names = Vec::new();
    for entry in fs::read_dir(data.join("jobs")).map_err(failed)? {
        let name = entry.map_err(failed)?.file_name().into_string().unwrap_or_default();
        if crate::state::is_a_box_name(&name) {
            names.push(name);
        }
    }
    names.sort();
    Ok(names)
}

/// The folder of a job that there is.
fn folder_of(data: &Path, name: &str) -> Result<PathBuf, String> {
    let folder = data.join("jobs").join(name);
    if folder.is_dir() {
        Ok(folder)
    } else {
        Err(format!("there is no job {name}"))
    }
}

fn plan_of(folder: &Path) -> Plan {
    match fs::read(folder.join("plan")) {
        Ok(text) => serde_json::from_slice(&text).unwrap_or_else(|e| {
            eprintln!("pipeosd: {}: its plan cannot be read: {e}", folder.display());
            Plan::default()
        }),
        Err(_) => Plan::default(),
    }
}

fn change_plan(data: &Path, name: &str, change: impl FnOnce(&mut Plan)) -> Result<(), String> {
    let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
    let folder = folder_of(data, name)?;
    let mut plan = plan_of(&folder);
    change(&mut plan);
    let text = serde_json::to_string(&plan).map_err(|e| e.to_string())?;
    write_whole(&folder, "plan", &text).map_err(|e| format!("the job {name} was not changed: {e}"))
}

/// Has a job run by itself at these times, or never.
pub fn set_schedule(data: &Path, name: &str, when: Option<&When>) -> Result<(), String> {
    if let Some(when) = when {
        when::check(when, Path::new(when::ZONES))?;
    }
    change_plan(data, name, |plan| {
        plan.when = when.cloned();
        plan.since = now();
    })
}

/// Has what a job leaves published at once, or held.
pub fn set_trusted(data: &Path, name: &str, trusted: bool, by: &str) -> Result<(), String> {
    folder_of(data, name)?;
    results::trusted(data, name, trusted, by, now())?;
    change_plan(data, name, |plan| plan.trusted = trusted)
}

/// Sets where a job may reach on the network and which bound secrets it may use.
pub fn set_egress(
    data: &Path,
    name: &str,
    hosts: &[String],
    secrets: &[String],
    max_bytes: Option<u64>,
) -> Result<(), String> {
    let folder = folder_of(data, name)?;
    let allow_lan = plan_of(&folder).egress.allow_lan;
    if hosts.len() > MOST_HOSTS {
        return Err(format!("a job may allow at most {MOST_HOSTS} sites"));
    }
    if secrets.len() > MOST_JOB_SECRETS {
        return Err(format!("a job may use at most {MOST_JOB_SECRETS} secrets"));
    }
    if let Some(limit) = max_bytes
        && !(MIN_EGRESS_BYTES..=MAX_EGRESS_BYTES).contains(&limit)
    {
        return Err(format!(
            "the data limit must be between {MIN_EGRESS_BYTES} bytes and {} MB",
            MAX_EGRESS_BYTES / 1024 / 1024
        ));
    }
    let mut clean_hosts = Vec::new();
    for raw in hosts {
        let h = vault::check_host(raw, allow_lan)?;
        if !clean_hosts.contains(&h) {
            clean_hosts.push(h);
        }
    }
    let known = vault::list(data)?;
    let mut clean_secrets = Vec::new();
    for raw in secrets {
        let s = raw.trim().to_ascii_lowercase();
        if !state::is_a_box_name(&s) || !known.iter().any(|k| k.name == s) {
            return Err(format!("there is no secret {raw}"));
        }
        if !clean_secrets.contains(&s) {
            clean_secrets.push(s);
        }
    }
    change_plan(data, name, |plan| {
        plan.egress.hosts = clean_hosts;
        plan.egress.secrets = clean_secrets;
        plan.egress.max_bytes = max_bytes;
    })
}

/// Allows or blocks a job from reaching RFC1918 local-network addresses.
pub fn set_allow_lan(data: &Path, name: &str, allow_lan: bool, by: &str) -> Result<(), String> {
    let folder = folder_of(data, name)?;
    if !allow_lan
        && plan_of(&folder)
            .egress
            .hosts
            .iter()
            .any(|h| vault::host_requires_lan(h))
    {
        return Err("take local-network sites off this job's allowed sites first".into());
    }
    results::lan(data, name, allow_lan, by, now())?;
    change_plan(data, name, |plan| plan.egress.allow_lan = allow_lan)
}

/// Allows or blocks a job from falling back to TLS 1.2 for older sites.
pub fn set_allow_tls12(data: &Path, name: &str, allow_tls12: bool, by: &str) -> Result<(), String> {
    folder_of(data, name)?;
    results::tls12(data, name, allow_tls12, by, now())?;
    change_plan(data, name, |plan| plan.egress.allow_tls12 = allow_tls12)
}

/// Takes a job away, with its files, its history and what waits. What it
/// published stays.
pub fn remove(data: &Path, name: &str, working: &Working) -> Result<(), String> {
    let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
    let folder = folder_of(data, name)?;
    let Some(_not_meanwhile) = Running::begin(&folder) else {
        return Err(format!("the job {name} is running; remove it when it has ended"));
    };
    let making = data.join("jobs/.making");
    let remove = || {
        results::remove(&making)?;
        fs::rename(&folder, &making)?;
        File::open(data.join("jobs"))?.sync_all()?;
        results::remove(&making)?;
        results::remove(&results::folder(data).join("held").join(name))?;
        results::remove(&results::folder(data).join("meta").join(name))
    };
    remove().map_err(|e| format!("the job {name} was not removed: {e}"))?;
    working.forget_history(name);
    Ok(())
}

/// What a job runs.
pub fn script(data: &Path, name: &str) -> Result<String, String> {
    let file = folder_of(data, name)?.join("run");
    fs::read_to_string(file).map_err(|e| format!("what the job {name} runs cannot be read: {e}"))
}

/// Every job, and how it is getting on.
pub fn list(data: &Path, working: &Working) -> Result<Vec<Job>, String> {
    let jobs = names(data)?.into_iter().map(|name| {
        let folder = data.join("jobs").join(&name);
        let plan = plan_of(&folder);
        let zone = plan
            .when
            .as_ref()
            .and_then(|when| when::Zone::named(&when.zone, Path::new(when::ZONES)).ok());
        let next = match (&plan.when, &zone) {
            (Some(when), Some(zone)) => when::around(when, zone, now()).1.map(|next| zone.says(next)),
            _ => None,
        };
        let runs = working.last_of_history(&name, RUNS_SHOWN);
        let runs = runs.iter().filter_map(|line| run_of(line, zone.as_ref())).collect();
        let running = RUNNING.lock().unwrap_or_else(PoisonError::into_inner).contains(&folder);
        Job {
            name,
            when: plan.when,
            next,
            trusted: plan.trusted,
            running,
            runs,
            egress: plan.egress,
        }
    });
    Ok(jobs.collect())
}

/// One line of a job's history, as it is kept. The fields are in the order
/// of the alphabet, as the lines have had them from the first.
#[derive(serde::Serialize, serde::Deserialize)]
struct Kept {
    /// What the script ended with; none when it was stopped.
    code: Option<i32>,
    problem: Option<String>,
    seconds: u64,
    /// In seconds since 1970.
    started: u64,
}

/// One line of a history.
fn run_of(line: &str, zone: Option<&when::Zone>) -> Option<JobRun> {
    let line: Kept = serde_json::from_str(line).ok()?;
    let started = line.started;
    let at = match zone {
        Some(zone) => zone.says(started),
        None => {
            let (day, hour, minute) = (
                release::list::Day::from_clock(started),
                started / 3600 % 24,
                started / 60 % 60,
            );
            format!("{day} {hour:02}:{minute:02} UTC")
        }
    };
    let problem = match (line.problem, line.code) {
        (Some(why), _) => Some(why.chars().take(WHY_SHOWN).collect()),
        (None, Some(0)) => None,
        (None, Some(code)) => Some(format!("it ended with {code}")),
        (None, None) => Some("it was stopped".into()),
    };
    Some(JobRun {
        at,
        seconds: line.seconds,
        problem,
    })
}

/// The jobs whose time has come, and those that say they last started
/// after now: the clock was ahead then, or is behind now. One that was
/// missed, because the box was off, is run when it is on again, once.
pub fn due(data: &Path, now: u64) -> Result<(Vec<String>, Vec<String>), String> {
    let (mut due, mut ahead) = (Vec::new(), Vec::new());
    for name in names(data)? {
        let folder = data.join("jobs").join(&name);
        let plan = plan_of(&folder);
        let Some(when) = plan.when else { continue };
        let Ok(zone) = when::Zone::named(&when.zone, Path::new(when::ZONES)) else {
            continue;
        };
        let started = last_started(&folder);
        if started.is_some_and(|started| started > now) || plan.since > now {
            ahead.push(name);
        } else if is_time(when::around(&when, &zone, now).0, plan.since, started) {
            due.push(name);
        }
    }
    Ok((due, ahead))
}

fn last_started(folder: &Path) -> Option<u64> {
    let text = fs::read_to_string(folder.join("last-started")).ok()?;
    text.trim().parse().ok()
}

/// Has a job's schedule begin now: nothing before now is caught up with.
/// For one whose times are after now, once the clock is known to be right.
pub fn begin_now(data: &Path, name: &str) -> Result<(), String> {
    let folder = folder_of(data, name)?;
    let now = now();
    if last_started(&folder).is_some_and(|started| started > now) {
        write_whole(&folder, "last-started", &now.to_string()).map_err(|e| e.to_string())?;
    }
    change_plan(data, name, |plan| plan.since = plan.since.min(now))
}

/// Whether the last time it should have started, it did not.
fn is_time(should: Option<u64>, since: u64, started: Option<u64>) -> bool {
    should.is_some_and(|should| should >= since && started.is_none_or(|started| started < should))
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// Writes a small file of root's whole, or leaves the one that was there.
fn write_whole(folder: &Path, name: &str, text: &str) -> io::Result<()> {
    let beside = folder.join(format!("{name}.new"));
    let mut file = File::create(&beside)?;
    writeln!(file, "{text}")?;
    file.set_permissions(fs::Permissions::from_mode(0o600))?;
    file.sync_all()?;
    fs::rename(&beside, folder.join(name))?;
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
    let now = now();
    write_whole(folder, "last-started", &now.to_string())?;
    Ok(now)
}

/// Runs a job as its own user, and waits for it. Whatever it started and
/// left running is stopped with it.
pub fn run(
    data: &Path,
    name: &str,
    limit: Duration,
    working: &Working,
    ca_bundle: &Path,
    egress_test: &egress::TestOptions,
) -> Result<Ran, String> {
    let folder = data.join("jobs").join(name);
    if !folder.is_dir() {
        return Err(format!("there is no job {name}"));
    }
    let Some(_running) = Running::begin(&folder) else {
        return Err(format!("the job {name} is already running"));
    };
    // only now: until here the job could be removed, and another made
    let user = user_of(&folder)?;
    let plan = plan_of(&folder);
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
    let leaves = folder.join("results");
    results::remove(&leaves)
        .and_then(|()| directory(&leaves, user, user, 0o700))
        .map_err(|e| format!("the job {name} has nowhere to leave results: {e}"))?;
    let proxy = if plan.egress.hosts.is_empty() {
        None
    } else {
        Some(egress::RunningProxy::start(
            plan.egress.clone(),
            data.to_path_buf(),
            ca_bundle.to_path_buf(),
            Instant::now() + limit,
            egress_test.clone(),
        )?)
    };
    let started_at = write_started(&folder).map_err(|e| format!("the job {name} was not started: {e}"))?;
    // Another user with no groups of root's, which the standard library
    // sees to, and no way back: setpriv makes a set-uid program powerless.
    let mut command = Command::new("prlimit");
    command
        // what it prints is a file too, and root's
        .arg(format!("--fsize={LARGEST_FILE}"))
        // so many that no script notices, and too few to fill the table of
        // processes, with which nothing else could be started
        .arg(format!("--nproc={MOST_PROCESSES}"))
        .args(["setpriv", "--no-new-privs"])
        .arg(folder.join("run"))
        .env_clear()
        .env("PATH", "/usr/local/bin:/usr/bin:/bin")
        .env("HOME", &files)
        .env("RESULTS", &leaves)
        .current_dir(&files)
        .stdin(Stdio::null())
        .stdout(printed(&output)?)
        .stderr(printed(&output)?)
        .uid(user)
        .gid(user);
    if let Some(proxy) = &proxy {
        for (k, v) in proxy.env_vars() {
            command.env(k, v);
        }
    }
    let started = command.spawn();
    let mut child = match started {
        Ok(child) => child,
        Err(e) => {
            if let Some(proxy) = proxy {
                let _ = proxy.finish();
            }
            return Err(format!("the job {name} did not start: {e}"));
        }
    };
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
    let egress_summary = proxy.map_or_else(EgressSummary::default, egress::RunningProxy::finish);
    let code = ended.as_ref().ok().and_then(ExitStatus::code);
    // only once nothing of the job's is left running to change it
    let gathered = match (&swept, code) {
        (Ok(()), Some(0)) => results::gather(data, name, started_at, &leaves, user, plan.trusted),
        _ => Ok(0),
    };
    let has_egress = !egress_summary.allowed.is_empty()
        || !egress_summary.blocked.is_empty()
        || !egress_summary.secrets_used.is_empty();
    let meta_saved = if has_egress || matches!(gathered, Ok(count) if count > 0) {
        results::save_egress_meta(data, name, started_at, &egress_summary)
    } else {
        Ok(())
    };
    let gathered = gathered.map(drop).and(meta_saved);
    let problem = ended
        .as_ref()
        .err()
        .or(swept.as_ref().err())
        .or(gathered.as_ref().err());
    let line = Kept {
        code,
        problem: problem.cloned(),
        seconds: began.elapsed().as_secs(),
        started: started_at,
    };
    let line = serde_json::to_string(&line).unwrap_or_default();
    if let Err(why) = working.add_to_history(name, &line) {
        eprintln!("pipeosd: {why}");
    }
    if ended.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    swept?;
    let status = ended?;
    gathered?;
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
        // all of them in one step, by one of their own: looking for them
        // one after another could miss one that was just started
        let helper = Command::new("kill")
            .args(["-KILL", "-1"])
            .uid(user)
            .gid(user)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        // the job can stop its own, this one too: it is not waited for long
        if let Ok(mut helper) = helper {
            let began = Instant::now();
            while matches!(helper.try_wait(), Ok(None)) && began.elapsed() < Duration::from_secs(2) {
                thread::sleep(Duration::from_millis(5));
            }
            let _ = helper.kill();
            let _ = helper.wait();
        }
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
    fn a_line_of_history_is_kept_as_the_lines_in_the_file_are() {
        let line = r#"{"code":2,"problem":null,"seconds":3,"started":86400}"#;
        let kept: Kept = serde_json::from_str(line).unwrap();
        assert_eq!(serde_json::to_string(&kept).unwrap(), line);
        let run = run_of(line, None).unwrap();
        assert_eq!((run.seconds, run.problem.as_deref()), (3, Some("it ended with 2")));
        assert!(run.at.ends_with("00:00 UTC"), "{}", run.at);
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

    #[test]
    fn a_job_is_run_once_for_each_time_also_when_the_box_was_off() {
        let (monday, friday) = (1_000_000, 1_400_000);
        assert!(is_time(Some(friday), monday, None));
        assert!(is_time(Some(friday), monday, Some(monday + 9)), "it was off then");
        assert!(!is_time(Some(friday), monday, Some(friday + 2)), "it has run");
        assert!(!is_time(Some(monday), friday, None), "that was before it was set");
    }
}
