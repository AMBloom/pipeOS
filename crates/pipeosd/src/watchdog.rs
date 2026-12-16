//! Holds off the machine's watchdog: a timer in the hardware that restarts
//! the box when nobody has written to it for a while (#529).
//!
//! The start-up image starts it (`image/startup/init`) and says how long it
//! waits. From then on it is held off here and nowhere else, and only while
//! `pipeosd` answers at its own door. A box that freezes, or whose `pipeosd`
//! does, restarts; if it was trying a new version, that brings the old one
//! back.

use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::thread;
use std::time::Duration;

use door::Request;

/// How often. The timer waits many times this long, so one slow answer is
/// not a frozen box.
const EVERY: Duration = Duration::from_secs(5);

/// Holds off `watchdog` for as long as `socket` answers, in a thread of its
/// own. When this program ends the timer runs on: the file is closed
/// without the letter that would stop it.
pub fn hold_off(watchdog: PathBuf, socket: PathBuf) {
    thread::spawn(move || {
        let mut file = match OpenOptions::new().write(true).open(&watchdog) {
            Ok(file) => file,
            Err(e) => {
                eprintln!("pipeosd: no watchdog, so nothing restarts this box if it freezes: {e}");
                return;
            }
        };
        loop {
            // "too many requests at once" is an answer too
            let held = match door::ask(&socket, &Request::Version {}) {
                Ok(_) => file.write_all(b".").map_err(|e| e.to_string()),
                Err(e) => Err(format!("pipeosd does not answer: {e}")),
            };
            if let Err(why) = held {
                eprintln!("pipeosd: the watchdog was not held off: {why}");
            }
            thread::sleep(EVERY);
        }
    });
}
