//! The door, tried from outside: a real `pipeosd` on a real socket.

use std::fs;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use door::{Request, Response};

struct Daemon {
    child: Child,
    dir: PathBuf,
    socket: PathBuf,
}

impl Daemon {
    /// Starts `pipeosd` for `allow_uid`, with a made-up hardware tree.
    fn start(name: &str, allow_uid: u32) -> Daemon {
        let dir = std::env::temp_dir().join(format!("pipeosd-door-{}-{name}", std::process::id()));
        let dmi = dir.join("sys/class/dmi/id");
        fs::create_dir_all(&dmi).unwrap();
        fs::write(dmi.join("product_name"), "ThinkCentre M920q\n").unwrap();
        fs::write(dmi.join("product_serial"), "MJ0TEST1\n").unwrap();
        fs::write(dmi.join("bios_version"), "M1UKT77A\n").unwrap();
        let socket = dir.join("door.sock");
        let child = Command::new(env!("CARGO_BIN_EXE_pipeosd"))
            .args(["--allow-uid", &allow_uid.to_string(), "--socket"])
            .arg(&socket)
            .arg("--sys-root")
            .arg(dir.join("sys"))
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let started = Instant::now();
        while UnixStream::connect(&socket).is_err() {
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "pipeosd did not start listening"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        Daemon { child, dir, socket }
    }

    /// Sends raw bytes and returns whatever comes back before the close.
    fn raw(&self, bytes: &[u8]) -> String {
        let mut stream = UnixStream::connect(&self.socket).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        // the daemon may answer and close before everything is written
        let _ = stream.write_all(bytes);
        let mut back = String::new();
        let _ = stream.read_to_string(&mut back);
        back
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn me() -> u32 {
    use std::os::unix::fs::MetadataExt;
    fs::metadata("/proc/self").unwrap().uid()
}

fn refused(answer: &str) -> bool {
    answer.starts_with(r#"{"answer":"refused""#)
}

#[test]
fn the_allowed_user_is_answered() {
    let daemon = Daemon::start("allowed", me());
    assert_eq!(
        door::ask(&daemon.socket, &Request::HardwareFacts {}).unwrap(),
        Response::HardwareFacts {
            model: Some("ThinkCentre M920q".into()),
            serial: Some("MJ0TEST1".into()),
            firmware: Some("M1UKT77A".into()),
        }
    );
    assert_eq!(
        door::ask(&daemon.socket, &Request::Version {}).unwrap(),
        Response::Version {
            version: release::Version::built_as_text()
        }
    );
}

#[test]
fn any_other_user_is_refused_everything() {
    let daemon = Daemon::start("other-user", me() + 1);
    for request in [Request::Version {}, Request::HardwareFacts {}] {
        let Response::Refused { reason } = door::ask(&daemon.socket, &request).unwrap() else {
            panic!("a user who is not the allowed one was answered");
        };
        assert!(reason.contains("may not ask"), "{reason}");
    }
    // and learns nothing from a request that is not on the list either
    assert!(daemon.raw(b"{\"request\":\"run\"}\n").contains("may not ask"));
}

#[test]
fn a_request_not_on_the_list_is_refused_and_the_daemon_carries_on() {
    let daemon = Daemon::start("unknown", me());
    for bad in [
        &b"{\"request\":\"run\",\"command\":\"id\"}\n"[..],
        b"{\"request\":\"version\",\"as\":\"root\"}\n",
        b"{\"request\":\"hardware-facts\"} trailing\n",
        b"not json at all\n",
        b"\n",
        b"\xff\xfe\x00\n",
    ] {
        let answer = daemon.raw(bad);
        assert!(
            refused(&answer),
            "{:?} was answered with {answer:?}",
            String::from_utf8_lossy(bad)
        );
        assert!(answer.contains("not a request on the list"), "{answer}");
    }
    assert!(matches!(
        door::ask(&daemon.socket, &Request::Version {}),
        Ok(Response::Version { .. })
    ));
}

#[test]
fn a_caller_that_says_nothing_does_not_hold_up_the_next() {
    let daemon = Daemon::start("silent", me());
    let silent: Vec<UnixStream> = (0..4).map(|_| UnixStream::connect(&daemon.socket).unwrap()).collect();
    let asked = Instant::now();
    assert!(matches!(
        door::ask(&daemon.socket, &Request::Version {}),
        Ok(Response::Version { .. })
    ));
    assert!(
        asked.elapsed() < Duration::from_secs(2),
        "the answer waited behind the silent callers"
    );
    drop(silent);
}

#[test]
fn a_caller_that_leaves_mid_request_does_no_harm() {
    let daemon = Daemon::start("leaves", me());
    let mut stream = UnixStream::connect(&daemon.socket).unwrap();
    stream.write_all(b"{\"request\":\"ver").unwrap();
    drop(stream);
    assert!(matches!(
        door::ask(&daemon.socket, &Request::Version {}),
        Ok(Response::Version { .. })
    ));
}

#[test]
fn more_callers_than_it_serves_at_once_are_told_to_try_again() {
    let daemon = Daemon::start("crowd", me());
    // Sixteen callers that say nothing, each one being served. A caller the
    // daemon turned away is replaced: on a slow machine the connection that
    // `Daemon::start` made to see the socket was up can still be counted
    // when the first of these arrive, and one of them is refused in its
    // place.
    let mut crowd: Vec<UnixStream> = Vec::new();
    let filling = Instant::now();
    while crowd.len() < 16 {
        assert!(
            filling.elapsed() < Duration::from_secs(10),
            "the daemon never held sixteen callers"
        );
        while crowd.len() < 16 {
            crowd.push(UnixStream::connect(&daemon.socket).unwrap());
        }
        // give the daemon a moment to take them, then keep the ones it has
        // said nothing to: a refusal, or a close, is something to read
        std::thread::sleep(Duration::from_millis(200));
        crowd.retain(|caller| {
            caller.set_nonblocking(true).unwrap();
            let waiting = matches!(
                (&*caller).read(&mut [0u8; 1]),
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock
            );
            caller.set_nonblocking(false).unwrap();
            waiting
        });
    }
    let Response::Refused { reason } = door::ask(&daemon.socket, &Request::Version {}).unwrap() else {
        panic!("the seventeenth caller was served");
    };
    assert!(reason.contains("try again"), "{reason}");
    drop(crowd);
    let started = Instant::now();
    loop {
        if matches!(
            door::ask(&daemon.socket, &Request::Version {}),
            Ok(Response::Version { .. })
        ) {
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the daemon did not recover after the crowd left"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn it_will_not_start_without_being_told_whom_to_serve() {
    let out = Command::new(env!("CARGO_BIN_EXE_pipeosd")).output().unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("--allow-uid is required"));
}

#[test]
fn a_socket_left_by_a_run_that_died_is_replaced() {
    let mut daemon = Daemon::start("stale", me());
    daemon.child.kill().unwrap();
    daemon.child.wait().unwrap();
    assert!(
        daemon.socket.exists(),
        "the killed daemon should have left its socket file"
    );
    assert!(door::ask(&daemon.socket, &Request::Version {}).is_err());
    let again = Daemon::start("stale", me());
    assert!(matches!(
        door::ask(&again.socket, &Request::Version {}),
        Ok(Response::Version { .. })
    ));
}

#[test]
fn a_second_daemon_does_not_take_over_from_a_running_one() {
    let first = Daemon::start("second", me());
    let socket: &Path = &first.socket;
    let out = Command::new(env!("CARGO_BIN_EXE_pipeosd"))
        .args(["--allow-uid", &(me() + 1).to_string(), "--socket"])
        .arg(socket)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("already answering"));
    // the first is still the one answering, for its own user
    assert!(matches!(
        door::ask(socket, &Request::Version {}),
        Ok(Response::Version { .. })
    ));
}
