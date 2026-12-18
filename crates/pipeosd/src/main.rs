//! `pipeosd`, the privileged program.
//!
//! It listens on a local socket and carries out requests from the fixed list
//! in the `door` crate, for one user only. It does nothing else, and nothing
//! by itself.

mod accounts;
mod boot;
mod caller;
mod certificates;
mod clock;
mod hardware;
mod health;
mod installer;
mod jobs;
mod membership;
mod offers;
mod results;
mod slots;
mod state;
mod watchdog;
mod when;
mod working;

use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::Duration;

use door::{DoorError, Request, Response};

/// How many connections are served at once. One more is told to try again.
const MAX_CONNECTIONS: usize = 16;

#[derive(Debug)]
struct Settings {
    socket: PathBuf,
    allow_uid: u32,
    sys_root: PathBuf,
    health_limit: Duration,
    state_dir: PathBuf,
    data_volume: PathBuf,
    mounts: PathBuf,
    dev_root: PathBuf,
    command_line: PathBuf,
    boot_dir: Option<PathBuf>,
    release_keys: PathBuf,
    working: working::Working,
    write_out_every: Duration,
    watchdog: Option<PathBuf>,
}

const USAGE: &str = "usage: pipeosd --allow-uid UID [--socket PATH] [--sys-root DIR] [--health-limit SECONDS]
               [--data-volume DIR] [--state-dir DIR] [--mounts FILE]
               [--dev-root DIR] [--command-line FILE] [--boot-dir DIR]
               [--release-keys DIR] [--working-dir DIR] [--write-out-every SECONDS]
               [--watchdog FILE]
       pipeosd --version

  --allow-uid UID   the one user whose requests are carried out (required)
  --socket PATH     where to listen (default /run/pipeos/door.sock)
  --sys-root DIR    read hardware facts from DIR instead of /sys
  --health-limit SECONDS
                    how long the health verdict may take (default 30)
  --data-volume DIR where the data volume is mounted (default /data)
  --state-dir DIR   where the saved state is kept (default state, in the
                    data volume)
  --mounts FILE     read what is mounted from FILE instead of /proc/mounts
  --dev-root DIR    find devices in DIR instead of /dev
  --command-line FILE
                    read the kernel command line from FILE instead of
                    /proc/cmdline
  --boot-dir DIR    the stick's first partition is mounted at DIR; without
                    this pipeosd mounts it itself for as long as it needs
  --release-keys DIR
                    the two public keys a release must be signed by are in
                    DIR instead of /etc/pipeos/release-keys
  --working-dir DIR the memory the working set is kept in (default working,
                    beside the socket)
  --write-out-every SECONDS
                    how often the working set is written to the data volume
                    (default 3600)
  --watchdog FILE   hold off the machine's watchdog, FILE, while this program
                    answers. Once it has, the machine restarts when this
                    program ends";

fn parse_args(mut args: impl Iterator<Item = String>) -> Result<Option<Settings>, String> {
    let mut socket = PathBuf::from(door::DEFAULT_SOCKET);
    let mut sys_root = PathBuf::from("/sys");
    let mut allow_uid = None;
    let mut health_limit = door::HEALTH_LIMIT;
    let mut state_dir = None;
    let mut data_volume = PathBuf::from("/data");
    let mut mounts = PathBuf::from("/proc/mounts");
    let mut dev_root = PathBuf::from("/dev");
    let mut command_line = PathBuf::from("/proc/cmdline");
    let mut boot_dir = None;
    let mut working_dir = None;
    let mut write_out_every = Duration::from_secs(3600);
    let mut watchdog = None;
    let mut release_keys = PathBuf::from(release::signature::Keys::IN_THE_IMAGE);
    while let Some(arg) = args.next() {
        let mut value = |name: &str| args.next().ok_or(format!("{name} needs a value"));
        match arg.as_str() {
            "--version" => return Ok(None),
            "--socket" => socket = value("--socket")?.into(),
            "--sys-root" => sys_root = value("--sys-root")?.into(),
            "--state-dir" => state_dir = Some(PathBuf::from(value("--state-dir")?)),
            "--data-volume" => data_volume = value("--data-volume")?.into(),
            "--mounts" => mounts = value("--mounts")?.into(),
            "--dev-root" => dev_root = value("--dev-root")?.into(),
            "--command-line" => command_line = value("--command-line")?.into(),
            "--boot-dir" => boot_dir = Some(PathBuf::from(value("--boot-dir")?)),
            "--working-dir" => working_dir = Some(PathBuf::from(value("--working-dir")?)),
            "--watchdog" => watchdog = Some(PathBuf::from(value("--watchdog")?)),
            "--release-keys" => release_keys = value("--release-keys")?.into(),
            "--allow-uid" => {
                let text = value("--allow-uid")?;
                allow_uid = Some(
                    text.parse::<u32>()
                        .map_err(|_| format!("--allow-uid: '{text}' is not a user number"))?,
                );
            }
            "--health-limit" => {
                health_limit = seconds("--health-limit", &value("--health-limit")?)?;
            }
            "--write-out-every" => {
                write_out_every = seconds("--write-out-every", &value("--write-out-every")?)?;
            }
            other => return Err(format!("unknown argument '{other}'")),
        }
    }
    let allow_uid = allow_uid.ok_or("--allow-uid is required: pipeosd serves one user and has no default")?;
    let memory = working_dir.unwrap_or_else(|| socket.with_file_name("working"));
    Ok(Some(Settings {
        working: working::Working::new(&memory, &data_volume.join("working")),
        write_out_every,
        watchdog,
        socket,
        allow_uid,
        sys_root,
        health_limit,
        state_dir: state_dir.unwrap_or_else(|| data_volume.join("state")),
        data_volume,
        mounts,
        dev_root,
        command_line,
        boot_dir,
        release_keys,
    }))
}

fn seconds(name: &str, text: &str) -> Result<Duration, String> {
    match text.parse::<u64>() {
        Ok(seconds) if seconds > 0 => Ok(Duration::from_secs(seconds)),
        _ => Err(format!("{name}: '{text}' is not a number of seconds, 1 or more")),
    }
}

fn main() -> ExitCode {
    let settings = match parse_args(std::env::args().skip(1)) {
        Ok(Some(settings)) => settings,
        Ok(None) => {
            println!("pipeosd {}", release::Version::built_as_text());
            return ExitCode::SUCCESS;
        }
        Err(why) => {
            eprintln!("pipeosd: {why}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    match serve(settings) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("pipeosd: {e}");
            ExitCode::FAILURE
        }
    }
}

/// Makes the socket and answers until killed.
fn serve(settings: Settings) -> io::Result<()> {
    let start = meet_slots(&settings);
    // from the wrong slot the saved state is not touched: this may be an
    // older version than the one that last wrote it
    if !matches!(start, Some(boot::Start::WrongSlot | boot::Start::WrongSlotAgain)) {
        meet_saved_state(&settings, after_rejected_update(start.as_ref()));
    }
    if let Err(why) = close_directories(&settings) {
        eprintln!("pipeosd: {why}");
    }
    if let Err(why) = health::data_volume_is_mounted(&places(&settings)).and_then(|()| settings.working.fill()) {
        eprintln!("pipeosd: working set: {why}");
    }
    let listener = listen(&settings.socket)?;
    eprintln!(
        "pipeosd: listening on {} for user {}",
        settings.socket.display(),
        settings.allow_uid
    );
    if let Some(watchdog) = &settings.watchdog {
        watchdog::hold_off(watchdog.clone(), settings.socket.clone());
    }
    let settings = Arc::new(settings);
    if let Some(boot::Start::Trial(trying)) = start {
        // the door is open now, which the verdict's first check needs
        let settings = Arc::clone(&settings);
        thread::spawn(move || {
            decide_trial(&settings, &trying);
            run_jobs_on_time(&settings);
        });
    } else {
        let settings = Arc::clone(&settings);
        thread::spawn(move || run_jobs_on_time(&settings));
    }
    {
        let settings = Arc::clone(&settings);
        thread::spawn(move || {
            loop {
                thread::sleep(settings.write_out_every);
                // saves when a time server last set it
                clock::look(&settings.state_dir);
                if let Err(why) = write_out(&settings) {
                    eprintln!("pipeosd: working set: {why}");
                }
            }
        });
    }
    let busy = Arc::new(AtomicUsize::new(0));
    for stream in listener.incoming() {
        let stream = match stream {
            Ok(stream) => stream,
            Err(e) => {
                eprintln!("pipeosd: a connection failed before it began: {e}");
                continue;
            }
        };
        if busy.fetch_add(1, Ordering::SeqCst) >= MAX_CONNECTIONS {
            busy.fetch_sub(1, Ordering::SeqCst);
            refuse(&stream, "too many requests at once; try again");
            continue;
        }
        let (settings, busy) = (Arc::clone(&settings), Arc::clone(&busy));
        thread::spawn(move || {
            answer(&stream, &settings);
            busy.fetch_sub(1, Ordering::SeqCst);
        });
    }
    Ok(())
}

/// Binds the socket. A socket file left behind by an earlier run is
/// replaced; one that another `pipeosd` is answering on is not.
///
/// The socket file is open to every local user on purpose: who may ask is
/// decided by [`caller::who`] on each connection, from what the kernel says,
/// and not by the file's permissions.
fn listen(socket: &Path) -> io::Result<UnixListener> {
    let at = |e: io::Error, what: &str| io::Error::new(e.kind(), format!("cannot {what} {}: {e}", socket.display()));
    if UnixStream::connect(socket).is_ok() {
        return Err(io::Error::new(
            io::ErrorKind::AddrInUse,
            format!("another pipeosd is already answering on {}", socket.display()),
        ));
    }
    match fs::remove_file(socket) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(at(e, "replace")),
    }
    let listener = UnixListener::bind(socket).map_err(|e| at(e, "listen on"))?;
    fs::set_permissions(socket, fs::Permissions::from_mode(0o666)).map_err(|e| at(e, "open up"))?;
    Ok(listener)
}

/// Handles one connection: checks who is asking, reads one request, answers.
fn answer(stream: &UnixStream, settings: &Settings) {
    let _ = stream.set_read_timeout(Some(door::TIMEOUT));
    let _ = stream.set_write_timeout(Some(door::TIMEOUT));
    match caller::who(stream) {
        Ok((uid, _)) if uid == settings.allow_uid => {}
        // pipeosd asking itself, for the health verdict's first check
        Ok((_, pid)) if pid == std::process::id() => {}
        Ok((uid, _)) => {
            eprintln!("pipeosd: refused user {uid}");
            return refuse(stream, "this user may not ask pipeosd for anything");
        }
        Err(e) => {
            eprintln!("pipeosd: could not tell who is asking: {e}");
            return refuse(stream, "could not tell who is asking");
        }
    }
    let response = match door::read_frame(stream).and_then(|line| door::parse_request(&line)) {
        Ok(request) => carry_out(&request, settings),
        Err(DoorError::Malformed(_)) => Response::Refused {
            reason: "not a request on the list".into(),
        },
        Err(DoorError::TooLong) => Response::Refused {
            reason: "the request is too long".into(),
        },
        // nothing arrived, or the caller went away: there is nobody to answer
        Err(DoorError::Closed | DoorError::Io(_)) => return,
    };
    let _ = door::write_frame(stream, &response);
}

fn refuse(stream: &UnixStream, reason: &str) {
    let _ = door::write_frame(stream, &Response::Refused { reason: reason.into() });
}

/// The whole of what `pipeosd` can do. One arm per request on the list.
fn carry_out(request: &Request, settings: &Settings) -> Response {
    match request {
        Request::Version {} => Response::Version {
            version: release::Version::built_as_text(),
        },
        Request::HardwareFacts {} => hardware::facts(&settings.sys_root),
        Request::Update { file } => match update(Path::new(file), settings) {
            Ok((slot, version)) => Response::Written {
                slot: slot.letter().into(),
                version,
            },
            Err(reason) => Response::Refused { reason },
        },
        Request::GoBackPlan {} => match go_back_plan(settings) {
            Ok((slot, version, lost)) => Response::GoBackPlan {
                slot: slot.letter().into(),
                version,
                lost,
            },
            Err(reason) => Response::Refused { reason },
        },
        Request::GoBack {} => match go_back(settings) {
            Ok((slot, version)) => Response::GoingBack {
                slot: slot.letter().into(),
                version,
            },
            Err(reason) => Response::Refused { reason },
        },
        Request::Versions {} => versions(settings),
        Request::Name {} => name(settings),
        Request::SetName { name: new } => {
            match membership::Cluster::of(state::State::at(&settings.state_dir)).name_this_box(new) {
                Ok(()) => name(settings),
                Err(reason) => Response::Refused { reason },
            }
        }
        Request::WriteOut {} => {
            clock::look(&settings.state_dir);
            match write_out(settings) {
                Ok(()) => Response::WrittenOut {},
                Err(reason) => Response::Refused { reason },
            }
        }
        Request::Sticks {} => match own_stick(settings).and_then(|own| installer::sticks(&own, &settings.mounts)) {
            Ok(sticks) => Response::Sticks { sticks },
            Err(reason) => Response::Refused { reason },
        },
        Request::MakeStick { stick } => match make_stick(stick, settings) {
            Ok(()) => Response::StickMade {},
            Err(reason) => Response::Refused { reason },
        },
        Request::Offer {} => the_offer(settings),
        Request::AcceptList { list, signature } => {
            let accepted = release::signature::Keys::read(&settings.release_keys)
                .map_err(|e| format!("this version's release keys cannot be read: {e}"))
                .and_then(|keys| {
                    health::data_volume_is_mounted(&places(settings))?;
                    offers::accept(&settings.state_dir, &keys, list, signature)
                });
            match accepted {
                Ok(()) => the_offer(settings),
                Err(reason) => Response::Refused { reason },
            }
        }
        Request::Clock {} => the_clock(settings),
        Request::SetClock { seconds } => match clock::set(&settings.state_dir, *seconds) {
            Ok(()) => the_clock(settings),
            Err(reason) => Response::Refused { reason },
        },
        Request::SetJob { job, script } => match with_jobs(job, settings, |data| jobs::set(data, job, script)) {
            Ok(()) => Response::JobSaved { job: job.clone() },
            Err(reason) => Response::Refused { reason },
        },
        Request::Jobs {} => {
            match close_directories(settings).and_then(|()| jobs::list(&settings.data_volume, &settings.working)) {
                Ok(jobs) => Response::Jobs {
                    jobs,
                    results: results::folder(&settings.data_volume).display().to_string(),
                },
                Err(reason) => Response::Refused { reason },
            }
        }
        Request::Script { job } => match with_jobs(job, settings, |data| jobs::script(data, job)) {
            Ok(script) => Response::Script { script },
            Err(reason) => Response::Refused { reason },
        },
        Request::SetSchedule { job, .. }
        | Request::SetTrusted { job, .. }
        | Request::RemoveJob { job }
        | Request::Decide { job, .. } => {
            let done = with_jobs(job, settings, |data| match request {
                Request::SetSchedule { when, .. } => jobs::set_schedule(data, job, when.as_ref()),
                Request::SetTrusted { trusted, by, .. } => jobs::set_trusted(data, job, *trusted, by),
                Request::Decide { run, approve, by, .. } => {
                    let now = clock::look(&settings.state_dir).now;
                    results::decide(data, job, *run, *approve, by, now)
                }
                _ => jobs::remove(data, job, &settings.working),
            });
            match done {
                Ok(()) => Response::JobSaved { job: job.clone() },
                Err(reason) => Response::Refused { reason },
            }
        }
        Request::RunJob { job } => match with_jobs(job, settings, |data| {
            jobs::run(data, job, door::JOB_LIMIT, &settings.working)
        }) {
            Ok(jobs::Ran { code, output }) => Response::JobRan { code, output },
            Err(reason) => Response::Refused { reason },
        },
        Request::Certificates {} => {
            let made = health::data_volume_is_mounted(&places(settings))
                .and_then(|()| certificates::all(&state::State::at(&settings.state_dir)));
            match made {
                Ok(certificates) => Response::Certificates { certificates },
                Err(reason) => Response::Refused { reason },
            }
        }
        Request::Identity {}
        | Request::Cluster {}
        | Request::AddMember { .. }
        | Request::RenameMember { .. }
        | Request::RemoveMember { .. }
        | Request::MergeMembers { .. }
        | Request::SharedAuthority { .. }
        | Request::TakeAuthority { .. }
        | Request::Join { .. } => health::data_volume_is_mounted(&places(settings))
            .and_then(|()| membership::answer(request, state::State::at(&settings.state_dir)))
            .unwrap_or_else(|reason| Response::Refused { reason }),
        Request::ShowDigits { digits } => {
            let digits = digits % 1_000_000;
            eprintln!(
                "pipeosd: a box on this network may ask this one to join it; its page shows {:03} {:03}",
                digits / 1000,
                digits % 1000
            );
            Response::Shown {}
        }
        Request::Accounts {}
        | Request::FirstOwner { .. }
        | Request::SignIn { .. }
        | Request::Recover { .. }
        | Request::NewRecoveryCode {}
        | Request::RecoveryCodeKept {}
        | Request::AddAccount { .. }
        | Request::SetRole { .. }
        | Request::SetPassword { .. }
        | Request::RemoveAccount { .. }
        | Request::CopyOfAccount { .. }
        | Request::SetCopies { .. }
        | Request::TakeAccount { .. }
        | Request::DropAccount { .. } => {
            about_accounts(request, settings).unwrap_or_else(|reason| Response::Refused { reason })
        }
        Request::Health {} => Response::Health {
            verdict: health::verdict(health::checks(&places(settings)), settings.health_limit),
        },
    }
}

/// The requests about accounts. Without its data volume a box cannot see who
/// its Owner is, and says so: it must not be taken for one that nobody has.
fn about_accounts(request: &Request, settings: &Settings) -> Result<Response, String> {
    health::data_volume_is_mounted(&places(settings))?;
    let accounts = accounts::Accounts::of(state::State::at(&settings.state_dir));
    match request {
        Request::FirstOwner { name, password } => {
            // not while the box joins a cluster
            let _one = membership::one_at_a_time();
            // through it a stranger would be an Owner of the whole cluster
            if membership::Cluster::of(state::State::at(&settings.state_dir)).has_others()? {
                return Err("this box is in a cluster, and nobody has an account on it yet".into());
            }
            let code = accounts.first_owner(name, password)?;
            return Ok(Response::RecoveryCode { code });
        }
        Request::NewRecoveryCode {} => {
            let code = accounts.new_recovery_code()?;
            return Ok(Response::RecoveryCode { code });
        }
        Request::SignIn { name, password } => {
            let account = accounts.sign_in(name, password)?;
            return Ok(Response::SignedIn { account });
        }
        Request::Recover { code, name, password } => accounts.recover(code, name, password)?,
        Request::RecoveryCodeKept {} => accounts.code_is_kept()?,
        Request::AddAccount { name, role, password } => accounts.add(name, *role, password)?,
        Request::SetRole { name, role } => accounts.set_role(name, *role)?,
        Request::SetPassword { name, password } => accounts.set_password(name, password)?,
        Request::RemoveAccount { name } => accounts.remove(name)?,
        Request::SetCopies { name, to } => accounts.set_copies(name, to)?,
        Request::CopyOfAccount { name, to: other }
        | Request::TakeAccount {
            from: other,
            account: door::AccountCopy { name, .. },
        }
        | Request::DropAccount { from: other, name } => {
            // not while that box is being removed
            let _one = membership::one_at_a_time();
            if !membership::Cluster::of(state::State::at(&settings.state_dir)).has_other(other)? {
                return Err("that box is not in the cluster".into());
            }
            match request {
                Request::CopyOfAccount { .. } => {
                    let account = accounts.copy_of(name)?;
                    return Ok(Response::AccountCopy { account });
                }
                Request::TakeAccount { account, .. } => {
                    accounts.take(other, account)?;
                    eprintln!("pipeosd: the account of {name:?} was copied here from the box {other}");
                }
                _ => {
                    accounts.drop_copied(other, name)?;
                    eprintln!("pipeosd: a copied account was taken away by the box {other}");
                }
            }
        }
        _ => {}
    }
    let (accounts, recovered, code_kept) = accounts.list()?;
    Ok(Response::Accounts {
        accounts,
        recovered,
        code_kept,
    })
}

fn make_stick(id: &str, settings: &Settings) -> Result<(), String> {
    installer::Installer {
        own: own_stick(settings)?,
        mounts: &settings.mounts,
        keys: release::signature::Keys::read(&settings.release_keys)
            .map_err(|e| format!("this version's release keys cannot be read: {e}"))?,
        boot_partition: Path::new(installer::BOOT_PARTITION),
    }
    .make(id)
}

fn the_offer(settings: &Settings) -> Response {
    let offer = offers::look(&settings.state_dir, release::Version::built_as());
    Response::Offer {
        running: release::Version::built_as_text(),
        newer: offer.newer.map(|version| version.to_string()),
        signed: offer.signed.map(|day| day.to_string()),
        problem: offer.problem,
    }
}

fn the_clock(settings: &Settings) -> Response {
    let clock::Clock { now, last_set, wrong } = clock::look(&settings.state_dir);
    Response::Clock { now, last_set, wrong }
}

/// Does `work` for a job, on a data volume that is mounted and whose other
/// directories are closed to the job; otherwise says why not.
fn with_jobs<T>(job: &str, settings: &Settings, work: impl FnOnce(&Path) -> Result<T, String>) -> Result<T, String> {
    if !state::is_a_box_name(job) {
        return Err("a job's name is 1 to 63 of a to z, 0 to 9 and -, and does not begin or end with -".into());
    }
    close_directories(settings)?;
    work(&settings.data_volume)
}

/// Runs each job when its time comes, for as long as the box is on. Not by
/// a clock that cannot be right.
fn run_jobs_on_time(settings: &Arc<Settings>) {
    /// How long a job that could not be started is left alone.
    const AGAIN: Duration = Duration::from_secs(10 * 60);
    let mut said = String::new();
    let failed: Arc<std::sync::Mutex<std::collections::BTreeMap<String, std::time::Instant>>> = Arc::default();
    loop {
        thread::sleep(Duration::from_secs(5));
        let due = health::data_volume_is_mounted(&places(settings)).and_then(|()| {
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
            let (due, ahead) = jobs::due(&settings.data_volume, now.map_or(0, |now| now.as_secs()))?;
            if due.is_empty() && ahead.is_empty() {
                return Ok(due);
            }
            if let Some(why) = clock::look(&settings.state_dir).wrong {
                return Err(format!("jobs wait, because the clock is wrong: {why}"));
            }
            // the clock was ahead once: from now on they run by this one
            for job in ahead {
                jobs::begin_now(&settings.data_volume, &job)?;
            }
            let mut failed = failed.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            failed.retain(|_, at| at.elapsed() < AGAIN);
            Ok(due.into_iter().filter(|job| !failed.contains_key(job)).collect())
        });
        match due {
            Ok(due) => {
                said.clear();
                for job in due {
                    let (settings, failed) = (Arc::clone(settings), Arc::clone(&failed));
                    let run = move || match carry_out(&Request::RunJob { job: job.clone() }, &settings) {
                        Response::JobRan { code: Some(0), .. } => {}
                        Response::JobRan { .. } => eprintln!("pipeosd: the job {job} ran and did not work"),
                        Response::Refused { reason } => {
                            // it may not have started at all, and would be due again at once
                            eprintln!("pipeosd: the job {job}: {reason}");
                            let mut failed = failed.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                            failed.insert(job, std::time::Instant::now());
                        }
                        _ => {}
                    };
                    if let Err(e) = thread::Builder::new().spawn(run) {
                        eprintln!("pipeosd: a job was not started: {e}");
                    }
                }
            }
            Err(why) if why != said => {
                eprintln!("pipeosd: {why}");
                said = why;
            }
            Err(_) => {}
        }
    }
}

/// Writes the working set to the stick, if the data volume is mounted.
fn write_out(settings: &Settings) -> Result<(), String> {
    health::data_volume_is_mounted(&places(settings))?;
    settings.working.write_out()
}

/// Closes the data volume's directories, if it is mounted.
fn close_directories(settings: &Settings) -> Result<(), String> {
    health::data_volume_is_mounted(&places(settings))?;
    jobs::close_directories(&settings.data_volume, &settings.state_dir, settings.allow_uid)
}

/// Where the checks look.
fn places(settings: &Settings) -> health::Places {
    health::Places {
        socket: settings.socket.clone(),
        data_volume: settings.data_volume.clone(),
        mounts: settings.mounts.clone(),
        state_dir: settings.state_dir.clone(),
        wrong_slot: WRONG_SLOT.get().cloned(),
    }
}

/// Set once, at the start, if the box is on a slot it should not be on and
/// a repair of GRUB's file did not change that.
static WRONG_SLOT: OnceLock<String> = OnceLock::new();

/// Restarts the box.
fn restart(why: &str) {
    eprintln!("pipeosd: restarting: {why}");
    if let Err(e) = std::process::Command::new("reboot").status() {
        eprintln!("pipeosd: the box could not be restarted: {e}");
    }
}

/// Whether a saved state that a newer version wrote was written by one that
/// was tried and rejected, and not by one the Owner went back from
/// (`docs/boot-and-update.md` section 7). That is the start after an update
/// that did not last; and an ordinary start too, because if the power went
/// while the saved state was being put back, the next start is an ordinary
/// one with the newer version's state still there. A version gone back to
/// on purpose is being tried at its first start, which is neither.
fn after_rejected_update(start: Option<&boot::Start>) -> bool {
    match start {
        Some(boot::Start::DidNotLast(trying)) => trying.purpose == boot::Purpose::Update,
        Some(boot::Start::Ordinary) => true,
        _ => false,
    }
}

/// Lets this version meet the saved state, once, before anything is asked:
/// a newer version copies it and upgrades it, an older one going back takes
/// from the copy what it cannot read, and an older one that is back because
/// the newer was rejected puts the whole copy back. A build that is not a
/// release has no version to compare and leaves the state alone; so does a
/// box whose data volume is not mounted, which the health verdict reports.
fn meet_saved_state(settings: &Settings, after_rejected: bool) {
    let Some(running) = release::Version::built_as() else {
        return;
    };
    if let Err(why) = health::data_volume_is_mounted(&places(settings)) {
        eprintln!("pipeosd: the saved state was not looked at: {why}");
        return;
    }
    let state = state::State::at(&settings.state_dir);
    let arrival = if after_rejected {
        state.arrive_after_rejected(running, state::PARTS)
    } else {
        state.arrive(running, state::PARTS)
    };
    match arrival {
        Ok(arrival) => {
            if let Some(copy) = &arrival.copied_to {
                eprintln!(
                    "pipeosd: saved state: copied to {} before {running} changed it",
                    copy.display()
                );
            }
            for part in &arrival.upgraded {
                eprintln!("pipeosd: saved state: the {part} was upgraded");
            }
            for part in &arrival.taken_from_copy {
                eprintln!(
                    "pipeosd: saved state: the {part} was taken from the copy; changes since the update are lost"
                );
            }
            for part in &arrival.put_back {
                eprintln!(
                    "pipeosd: saved state: the {part} was put back as it was before the update; changes made while the new version was tried are lost"
                );
            }
            for part in &arrival.unreadable {
                eprintln!("pipeosd: saved state: the {part} cannot be read by {running} and there is no copy");
            }
        }
        Err(e) => eprintln!("pipeosd: {e}"),
    }
}

/// The stick this box started from, or why that cannot be told.
fn own_stick(settings: &Settings) -> Result<slots::Stick, String> {
    let command_line = fs::read_to_string(&settings.command_line)
        .map_err(|e| format!("{} cannot be read: {e}", settings.command_line.display()))?;
    Ok(slots::Stick {
        sys_root: settings.sys_root.clone(),
        dev_root: settings.dev_root.clone(),
        started: slots::started(&command_line)?,
    })
}

/// The directory pipeosd keeps its own short-lived things in: the one its
/// socket is in.
fn run_dir(settings: &Settings) -> &Path {
    settings.socket.parent().unwrap_or(Path::new("/run/pipeos"))
}

/// Mounts `device` at a directory of pipeosd's own for as long as `work`
/// takes, and no longer.
fn with_mounted<T>(
    settings: &Settings,
    device: &Path,
    kind: &str,
    options: &str,
    work: impl FnOnce(&Path) -> T,
) -> Result<T, String> {
    let dir = run_dir(settings).join(format!("mounted-{kind}"));
    fs::create_dir_all(&dir).map_err(|e| format!("{} cannot be made: {e}", dir.display()))?;
    let run = |program: &str, args: &[&std::ffi::OsStr]| {
        let done = std::process::Command::new(program).args(args).status();
        match done {
            Ok(status) if status.success() => Ok(()),
            Ok(status) => Err(format!("{program} failed for {}: {status}", device.display())),
            Err(e) => Err(format!("{program} could not be run: {e}")),
        }
    };
    run(
        "mount",
        &[
            "-t".as_ref(),
            kind.as_ref(),
            "-o".as_ref(),
            options.as_ref(),
            device.as_ref(),
            dir.as_ref(),
        ],
    )?;
    let result = work(&dir);
    run("umount", &[dir.as_ref()])?;
    Ok(result)
}

/// Runs `work` on GRUB's settings file. The stick's first partition is
/// mounted only for as long as that takes: it is a FAT filesystem, which a
/// power cut can damage while it is mounted for writing.
fn with_grub_file<T>(settings: &Settings, stick: &slots::Stick, work: impl FnOnce(&Path) -> T) -> Result<T, String> {
    const FILE: &str = "EFI/pipeos/grubenv";
    if let Some(dir) = &settings.boot_dir {
        return Ok(work(&dir.join(FILE)));
    }
    let device = stick.partition(1)?;
    with_mounted(settings, &device, "vfat", "rw,nodev,nosuid,noexec,sync", |dir| {
        work(&dir.join(FILE))
    })
}

/// Writes GRUB's two words as `words` has them.
fn tell_grub(settings: &Settings, stick: &slots::Stick, words: &boot::Words) -> Result<(), String> {
    let (good, trying) = boot::for_grub(words, false);
    with_grub_file(settings, stick, |file| {
        // a file that cannot be read is written afresh
        let mut grub = release::grubenv::read(file).unwrap_or_default();
        grub.set_slot("good", good)
            .and_then(|()| grub.set_slot("try", trying))
            .map_err(|e| e.to_string())?;
        release::grubenv::write_in_place(file, &grub).map_err(|e| e.to_string())
    })?
}

/// At a start: compares the slot the box is running, the copy of the two
/// slot words on the data volume, and GRUB's file, says which of the starts
/// in `docs/boot-and-update.md` section 5 this is, and does what that start
/// calls for, short of the health verdict, which needs the door open
/// ([`decide_trial`]). Returns the start, or `None` on a machine that was
/// not started as a box.
fn meet_slots(settings: &Settings) -> Option<boot::Start> {
    let stick = own_stick(settings).ok()?;
    if let Err(why) = health::data_volume_is_mounted(&places(settings)) {
        eprintln!("pipeosd: slots: not looked at: {why}");
        // Without the copy this version cannot know whether it is being
        // tried, and can give no verdict. GRUB's file can still say that
        // the box starts from the other slot: then GRUB started this one to
        // try it, has cleared its `try`, and starts the other one next. A
        // version that cannot use its data volume is not one to stay on.
        let running = stick.started.slot;
        if let Ok(Ok(grub)) = with_grub_file(settings, &stick, release::grubenv::read)
            && let Some(good) = grub.slot("good")
            && good != running
        {
            restart(&format!(
                "this version cannot use its data volume, and the box starts from slot {}, not slot {}",
                good.letter(),
                running.letter()
            ));
        }
        return None;
    }
    let path = boot::copy_path(&settings.data_volume);
    let tried = boot::tried_path(&settings.data_volume);
    let copy = boot::read_copy(&path);
    let grub = match with_grub_file(settings, &stick, release::grubenv::read) {
        Ok(Ok(grub)) => Some(grub),
        Ok(Err(e)) => {
            eprintln!("pipeosd: slots: GRUB's settings file cannot be read: {e}");
            None
        }
        Err(why) => {
            eprintln!("pipeosd: slots: GRUB's settings file was not reached: {why}");
            None
        }
    };
    let running = stick.started.slot;
    let (start, words) = boot::at_start(running, copy.clone(), grub.as_ref());
    eprintln!("pipeosd: slots: running slot {}; {start:?}", running.letter());
    let not_kept = |trying: &boot::Trying, reason: &str| {
        let entry = door::Tried {
            version: trying.version.clone(),
            kept: false,
            reason: Some(reason.into()),
        };
        if let Err(e) = boot::remember(&tried, entry) {
            eprintln!("pipeosd: slots: what was tried could not be recorded: {e}");
        }
    };
    // What was not kept is recorded before the copy stops saying it was
    // being tried: cut off between the two, the next start finds the copy
    // as it was and records it then. The other way round, a power cut
    // there left a version rejected and nothing to say so.
    match &start {
        boot::Start::DidNotLast(trying) => not_kept(trying, "it was started and did not stay up"),
        boot::Start::Interrupted(trying) => {
            not_kept(
                trying,
                "the update was interrupted before the restart; nothing was tried",
            );
        }
        _ => {}
    }
    if copy.as_ref() != Some(&words)
        && let Err(e) = boot::write_copy(&path, &words)
    {
        eprintln!("pipeosd: slots: the copy could not be written: {e}");
        return Some(start);
    }
    let during_trial = matches!(start, boot::Start::Trial(_));
    match &start {
        boot::Start::DidNotLast(_) | boot::Start::Interrupted(_) => {}
        boot::Start::WrongSlotAgain => {
            let why = format!(
                "it started from slot {} and should start from slot {}; GRUB's settings file was rewritten and that did not help",
                running.letter(),
                words.good
            );
            let _ = WRONG_SLOT.set(why);
            return Some(start);
        }
        boot::Start::Ordinary | boot::Start::NoCopy | boot::Start::Trial(_) | boot::Start::WrongSlot => {}
    }
    if !boot::grub_agrees(&words, during_trial, grub.as_ref()) {
        let mut as_grub_has_it = words.clone();
        if during_trial {
            // GRUB cleared its own `try` before it started this slot
            as_grub_has_it.trying = None;
        }
        match tell_grub(settings, &stick, &as_grub_has_it) {
            Ok(()) => eprintln!("pipeosd: slots: GRUB's settings file was put right from the copy"),
            Err(why) => eprintln!("pipeosd: slots: GRUB's settings file could not be put right: {why}"),
        }
    }
    if start == boot::Start::WrongSlot {
        restart(&format!(
            "this is slot {} and the box starts from slot {}",
            running.letter(),
            words.good
        ));
    }
    Some(start)
}

/// The new version has started: the health verdict decides whether the box
/// stays on it. Pass: this slot becomes the one the box starts from, in the
/// copy and then in GRUB's file. Fail: the reason is recorded, and the box
/// restarts; GRUB has already cleared its `try`, so it starts the old slot.
fn decide_trial(settings: &Settings, trying: &boot::Trying) {
    let path = boot::copy_path(&settings.data_volume);
    let tried = boot::tried_path(&settings.data_volume);
    let verdict = health::verdict(health::checks(&places(settings)), settings.health_limit);
    let (kept, reason) = match verdict {
        door::Verdict::Pass {} => (true, None),
        door::Verdict::Fail { check, reason } => (false, Some(format!("{check}: {reason}"))),
    };
    if let Some(reason) = &reason {
        eprintln!(
            "pipeosd: update: version {} failed its health check: {reason}",
            trying.version
        );
    }
    let entry = door::Tried {
        version: trying.version.clone(),
        kept,
        reason,
    };
    if let Err(e) = boot::remember(&tried, entry) {
        eprintln!("pipeosd: update: what was tried could not be recorded: {e}");
    }
    if !kept {
        return restart("the version being tried is not healthy");
    }
    let slot = if trying.slot == "b" {
        release::grubenv::Slot::B
    } else {
        release::grubenv::Slot::A
    };
    // the slot the box came from holds the version it ran until now, whole:
    // that is the one to go back to
    let mut words = boot::Words::settled(slot);
    let stick = own_stick(settings);
    words.previous = match stick
        .as_ref()
        .map_err(String::clone)
        .and_then(|stick| version_in(settings, stick, slot.other()))
    {
        Ok(version) => Some(boot::Previous {
            slot: slot.other().letter().into(),
            version,
        }),
        Err(why) => {
            eprintln!("pipeosd: update: there will be no version to go back to: {why}");
            None
        }
    };
    if let Err(e) = boot::write_copy(&path, &words) {
        // nothing has changed: the box starts the old slot next time
        eprintln!("pipeosd: update: the new slot could not be saved as the one to start from: {e}");
        return;
    }
    let told = stick.and_then(|stick| tell_grub(settings, &stick, &words));
    if let Err(why) = told {
        // the copy is the authority: the next start puts GRUB's file right
        eprintln!("pipeosd: update: GRUB's settings file could not be written: {why}");
    }
    eprintln!(
        "pipeosd: update: version {} passed its health check; slot {} is now the slot this box starts from",
        trying.version, trying.slot
    );
}

/// What `pipeos versions` shows.
fn versions(settings: &Settings) -> Response {
    let copy = boot::read_copy(&boot::copy_path(&settings.data_volume));
    Response::Versions {
        running: release::Version::built_as_text(),
        slot: own_stick(settings).ok().map(|stick| stick.started.slot.letter().into()),
        good: copy.as_ref().map(|words| words.good.clone()),
        waiting: copy.and_then(|words| words.trying).map(|trying| trying.version),
        tried: boot::read_tried(&boot::tried_path(&settings.data_volume)),
    }
}

/// One image is written at a time.
static WRITING: AtomicBool = AtomicBool::new(false);

/// An update from a file (`docs/boot-and-update.md` section 5, steps 2 to
/// 5): the image is written to the idle slot and read back; the slot is
/// mounted to see that it holds a system and which version; the slot is set
/// to be tried once, in the copy on the data volume and then in GRUB's
/// file; and the box is restarted. The saved state is copied by the new
/// version itself, before it uses it (section 7).
///
/// Returns the slot and the version in it.
fn update(file: &Path, settings: &Settings) -> Result<(release::grubenv::Slot, String), String> {
    if !file.is_absolute() {
        return Err("the image must be named by its whole path".into());
    }
    try_other_slot(Some(file), settings)
}

/// Going back (`docs/boot-and-update.md` section 5, #377): the version in
/// the other slot is set to be tried once, as an update's is, and the box
/// restarts. Nothing is written to either slot. The older version meets
/// the saved state by its own rule when it starts (section 7).
fn go_back(settings: &Settings) -> Result<(release::grubenv::Slot, String), String> {
    try_other_slot(None, settings)
}

/// What going back would do, and nothing done: the slot and the version,
/// and the parts of the saved state whose changes since the update would
/// be lost (section 7). Refused when going back would be.
fn go_back_plan(settings: &Settings) -> Result<(release::grubenv::Slot, String, Vec<String>), String> {
    let stick = own_stick(settings)?;
    health::data_volume_is_mounted(&places(settings))?;
    let words = boot::read_copy(&boot::copy_path(&settings.data_volume))
        .unwrap_or_else(|| boot::Words::settled(stick.started.slot));
    may_try_other_slot(&words, &stick)?;
    let (slot, version) = previous_version(settings, &stick, &words)?;
    // a build that is not a release has no version, and made no copy
    let lost = match release::Version::built_as() {
        Some(running) => state::State::at(&settings.state_dir)
            .lost_by_going_back(running, state::PARTS)
            .map_err(|e| e.to_string())?,
        None => Vec::new(),
    };
    Ok((slot, version, lost.into_iter().map(String::from).collect()))
}

/// Whether the other slot may be set to be tried now.
fn may_try_other_slot(words: &boot::Words, stick: &slots::Stick) -> Result<(), String> {
    if let Some(waiting) = &words.trying {
        return Err(format!("version {} is already waiting to be tried", waiting.version));
    }
    if words.good != stick.started.slot.letter() {
        return Err("this box is not running the slot it starts from; restart it first".into());
    }
    Ok(())
}

/// The version in `slot`, as the system in it says.
fn version_in(settings: &Settings, stick: &slots::Stick, slot: release::grubenv::Slot) -> Result<String, String> {
    let device = stick.partition(if slot == release::grubenv::Slot::A { 2 } else { 3 })?;
    let version = with_mounted(settings, &device, "squashfs", "ro", |dir| {
        fs::read_to_string(dir.join("etc/pipeos-release"))
    })
    .and_then(|read| read.map_err(|e| e.to_string()))
    .map_err(|why| format!("slot {} holds no system this box can start: {why}", slot.letter()))?;
    let version = version.trim().to_string();
    if version.parse::<release::Version>().is_err() {
        return Err(format!("slot {} does not say which version it holds", slot.letter()));
    }
    Ok(version)
}

/// The version to go back to: the one the copy says this box ran before,
/// if the other slot still holds it.
fn previous_version(
    settings: &Settings,
    stick: &slots::Stick,
    words: &boot::Words,
) -> Result<(release::grubenv::Slot, String), String> {
    let other = stick.started.slot.other();
    let Some(previous) = words
        .previous
        .as_ref()
        .filter(|previous| previous.slot == other.letter())
    else {
        return Err(format!(
            "there is no version to go back to: slot {} does not hold one this box ran and kept",
            other.letter()
        ));
    };
    let version = version_in(settings, stick, other)?;
    if version != previous.version {
        return Err(format!(
            "there is no version to go back to: slot {} holds version {version}, and this box ran {} before",
            other.letter(),
            previous.version
        ));
    }
    Ok((other, version))
}

/// Sets the other slot to be tried once and restarts: after writing `file`
/// to it, or, with no file, as it is.
fn try_other_slot(file: Option<&Path>, settings: &Settings) -> Result<(release::grubenv::Slot, String), String> {
    let stick = own_stick(settings)?;
    health::data_volume_is_mounted(&places(settings))?;
    let path = boot::copy_path(&settings.data_volume);
    let mut words = boot::read_copy(&path).unwrap_or_else(|| boot::Words::settled(stick.started.slot));
    may_try_other_slot(&words, &stick)?;
    // the restart would cut it off
    if let Some(job) = jobs::running() {
        return Err(format!("the job {job} is running; wait for it to finish"));
    }
    let save = |words: &boot::Words| {
        boot::write_copy(&path, words).map_err(|e| format!("the slot to try could not be saved: {e}"))
    };
    let (slot, version) = match file {
        // going back: only to the version this box ran before
        None => previous_version(settings, &stick, &words)?,
        Some(file) => {
            // a box takes only what both release keys signed (#360): the
            // keys are the running image's own
            let keys = release::signature::Keys::read(&settings.release_keys)
                .map_err(|e| format!("this version's release keys cannot be read: {e}"))?;
            if WRITING.swap(true, Ordering::SeqCst) {
                return Err("another image is being written; wait for it".into());
            }
            // from the first byte written, the slot no longer holds a
            // version to go back to
            let written = stick.write_idle(file, &keys, || {
                if words.previous.take().is_some() {
                    save(&words)?;
                }
                eprintln!("pipeosd: update: writing slot {}", stick.started.slot.other().letter());
                Ok(())
            });
            WRITING.store(false, Ordering::SeqCst);
            let slot = written?;
            (slot, version_in(settings, &stick, slot)?)
        }
    };
    if file.is_some() {
        eprintln!(
            "pipeosd: update: version {version} written to slot {} and read back",
            slot.letter()
        );
    }

    // the copy first, GRUB's file second, and then the copy says GRUB knows
    let mut trying = boot::Trying {
        slot: slot.letter().into(),
        version: version.clone(),
        purpose: if file.is_some() {
            boot::Purpose::Update
        } else {
            boot::Purpose::GoBack
        },
        handed_over: false,
    };
    words.trying = Some(trying.clone());
    save(&words)?;
    trying.handed_over = true;
    let mut handed = words.clone();
    handed.trying = Some(trying);
    if let Err(why) = tell_grub(settings, &stick, &handed) {
        words.trying = None;
        save(&words)?;
        return Err(format!("GRUB could not be told to try slot {}: {why}", slot.letter()));
    }
    save(&handed)?;
    eprintln!(
        "pipeosd: update: slot {} is set to be tried once; restarting",
        slot.letter()
    );
    // after the answer has gone out
    thread::spawn(|| {
        thread::sleep(Duration::from_secs(1));
        restart("to try the new version");
    });
    Ok((slot, version))
}

/// The box's name as it is saved now.
fn name(settings: &Settings) -> Response {
    match state::State::at(&settings.state_dir).read(&state::NAME) {
        Ok(None) => Response::Name { name: None },
        Ok(Some(serde_json::Value::String(name))) => Response::Name { name: Some(name) },
        Ok(Some(_)) => Response::Refused {
            reason: state::StateError::Damaged(state::NAME.name).to_string(),
        },
        Err(e) => Response::Refused { reason: e.to_string() },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Result<Option<Settings>, String> {
        parse_args(list.iter().map(|s| s.to_string()))
    }

    #[test]
    fn only_a_start_after_an_update_that_did_not_last_puts_the_saved_state_back() {
        let trying = |purpose| boot::Trying {
            slot: "b".into(),
            version: "2027.04".into(),
            purpose,
            handed_over: true,
        };
        let update = trying(boot::Purpose::Update);
        let go_back = trying(boot::Purpose::GoBack);
        assert!(after_rejected_update(Some(&boot::Start::DidNotLast(update.clone()))));
        // the power went while it was being put back
        assert!(after_rejected_update(Some(&boot::Start::Ordinary)));
        for on_purpose in [
            None,
            Some(boot::Start::Trial(go_back.clone())),
            Some(boot::Start::Trial(update)),
            Some(boot::Start::DidNotLast(go_back)),
            Some(boot::Start::NoCopy),
        ] {
            assert!(!after_rejected_update(on_purpose.as_ref()), "{on_purpose:?}");
        }
    }

    #[test]
    fn the_arguments_name_one_user_and_a_whole_number_of_seconds() {
        let served = args(&["--allow-uid", "1000"]).unwrap().unwrap();
        assert_eq!((served.allow_uid, served.health_limit), (1000, door::HEALTH_LIMIT));
        let two = args(&["--allow-uid", "1", "--health-limit", "2"]).unwrap().unwrap();
        assert_eq!(two.health_limit, Duration::from_secs(2));
        // no default user, no user by name, no limit of nothing, nothing unknown
        for refused in [
            &[][..],
            &["--socket", "/tmp/x"],
            &["--allow-uid", "root"],
            &["--allow-uid", "1", "--health-limit", "0"],
            &["--allow-uid", "1", "--allow-all"],
        ] {
            assert!(args(refused).is_err(), "{refused:?}");
        }
    }
}
