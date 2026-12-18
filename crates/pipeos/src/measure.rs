//! Measuring from the command line (#549): `pipeos measure` asks the
//! dashboard that runs on this box, which is the program that speaks to the
//! other boxes.
//!
//! The dashboard listens at a socket in a folder beside `pipeosd`'s door.
//! Folder and socket are for the user the dashboard runs as, and nobody
//! else: whoever can ask here could sign in as that user anyway. One thing
//! can be asked for, a measurement, as a line; what comes back is a line a
//! second for how far it is, and one at the end.

use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::Duration;

use crate::boxes::Boxes;

/// How many may ask at once. One more is not answered.
const AT_ONCE: usize = 4;

/// How long the one who asks waits for a line, which comes every second.
const QUIET: Duration = Duration::from_secs(30);

/// Where the dashboard listens, for a `pipeosd` that listens at `door`.
fn place(door: &Path) -> PathBuf {
    door.parent().unwrap_or(Path::new(".")).join("dashboard/ask.sock")
}

/// Answers `pipeos measure`, on threads of its own. Without it the pages
/// work as they do: it is said, and no more.
pub fn serve(boxes: Arc<Boxes>, door: &Path) {
    let at = place(door);
    let listen = || {
        let folder = at.parent().unwrap_or(Path::new("."));
        fs::create_dir_all(folder)?;
        fs::set_permissions(folder, fs::Permissions::from_mode(0o700))?;
        // left by a dashboard that was stopped
        let _ = fs::remove_file(&at);
        let listener = UnixListener::bind(&at)?;
        fs::set_permissions(&at, fs::Permissions::from_mode(0o600))?;
        Ok::<_, io::Error>(listener)
    };
    let listener = match listen() {
        Ok(listener) => listener,
        Err(why) => {
            eprintln!("pipeos: `pipeos measure` will not be answered: {}: {why}", at.display());
            return;
        }
    };
    let asking = Arc::new(AtomicUsize::new(0));
    let answers = move || {
        for stream in listener.incoming().flatten() {
            if asking.fetch_add(1, Ordering::SeqCst) >= AT_ONCE {
                asking.fetch_sub(1, Ordering::SeqCst);
                continue;
            }
            let (boxes, asking) = (boxes.clone(), asking.clone());
            let one = move || {
                // whoever asked may have gone: the measurement goes on
                let _ = answer(&boxes, stream);
                asking.fetch_sub(1, Ordering::SeqCst);
            };
            if thread::Builder::new().spawn(one).is_err() {
                // the count is taken back by nobody then, and three are left
                eprintln!("pipeos: no thread for `pipeos measure`");
            }
        }
    };
    if let Err(why) = thread::Builder::new().spawn(answers) {
        eprintln!("pipeos: `pipeos measure` will not be answered: {why}");
    }
}

fn answer(boxes: &Arc<Boxes>, mut stream: UnixStream) -> io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;
    let mut asked = String::new();
    BufReader::new(stream.try_clone()?.take(64)).read_line(&mut asked)?;
    let limit = asked
        .trim()
        .strip_prefix("measure ")
        .and_then(|limit| limit.parse().ok());
    let number = match limit
        .ok_or_else(|| "that is not asked here".to_string())
        .and_then(|limit| boxes.begin_count(limit))
    {
        Ok(number) => number,
        Err(why) => return writeln!(stream, "no {why}"),
    };
    loop {
        thread::sleep(Duration::from_secs(1));
        let (now, before) = boxes.count_now();
        if let Some(measured) = before.iter().find(|one| one.number == number) {
            let right = if measured.right { "right" } else { "wrong" };
            return writeln!(stream, "done {right} {}", measured.line());
        }
        let Some(now) = now else {
            return writeln!(stream, "no it was stopped");
        };
        let who = if now.together { "together" } else { "alone" };
        writeln!(stream, "at {who} {:.0}", (now.progress * 100.0).floor())?;
    }
}

/// `pipeos measure`: has the dashboard measure, says how far it is, and at
/// the end prints the result's one line.
pub fn ask(door: &Path, limit: u64) -> ExitCode {
    let at = place(door);
    let failed = |why: &dyn std::fmt::Display| {
        eprintln!("pipeos: {why}");
        ExitCode::FAILURE
    };
    let mut stream = match UnixStream::connect(&at) {
        Ok(stream) => stream,
        Err(why) => return failed(&format!("the dashboard was not reached at {}: {why}", at.display())),
    };
    let asked = stream
        .set_read_timeout(Some(QUIET))
        .and_then(|()| writeln!(stream, "measure {limit}"));
    if let Err(why) = asked {
        return failed(&why);
    }
    for line in BufReader::new(stream).lines() {
        let line = match line {
            Ok(line) => line,
            Err(why) => return failed(&format!("the dashboard stopped answering: {why}")),
        };
        match line.split_once(' ') {
            Some(("at", how)) => {
                let (who, percent) = how.split_once(' ').unwrap_or((how, ""));
                let who = if who == "alone" { "this box alone" } else { "every box" };
                eprintln!("{who}: {percent} percent");
            }
            Some(("done", result)) => {
                let (right, line) = result.split_once(' ').unwrap_or((result, ""));
                println!("{line}");
                return if right == "right" {
                    ExitCode::SUCCESS
                } else {
                    ExitCode::FAILURE
                };
            }
            Some(("no", why)) => return failed(&why),
            _ => return failed(&"the dashboard gave an answer to a different question"),
        }
    }
    failed(&"the dashboard stopped before it was done")
}
