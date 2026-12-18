//! Egress vault & policy requests over the real `pipeosd` door socket.

use std::fs;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use door::{Request, Response, Secret};

struct Daemon {
    child: Child,
    dir: PathBuf,
    socket: PathBuf,
}

impl Daemon {
    fn start(name: &str, allow_uid: u32) -> Daemon {
        let dir = std::env::temp_dir().join(format!("pipeosd-egress-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let dmi = dir.join("sys/class/dmi/id");
        let data = dir.join("data");
        fs::create_dir_all(&dmi).unwrap();
        fs::create_dir_all(&data).unwrap();
        fs::write(dmi.join("product_name"), "ThinkCentre M920q\n").unwrap();
        fs::write(dmi.join("product_serial"), "MJ0TEST1\n").unwrap();
        fs::write(dmi.join("bios_version"), "M1UKT77A\n").unwrap();
        let mounts = dir.join("mounts");
        fs::write(
            &mounts,
            format!("/dev/sda4 {} ext4 rw,nosuid,nodev 0 0\n", data.display()),
        )
        .unwrap();
        let socket = dir.join("door.sock");
        let child = Command::new(env!("CARGO_BIN_EXE_pipeosd"))
            .args(["--allow-uid", &allow_uid.to_string(), "--socket"])
            .arg(&socket)
            .arg("--sys-root")
            .arg(dir.join("sys"))
            .arg("--data-volume")
            .arg(&data)
            .arg("--mounts")
            .arg(&mounts)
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

#[test]
fn vault_secrets_roundtrip_through_the_door_without_revealing_values() {
    let daemon = Daemon::start("vault", me());
    assert_eq!(
        door::ask(&daemon.socket, &Request::Secrets {}).unwrap(),
        Response::Secrets { secrets: vec![] }
    );
    let saved = door::ask(
        &daemon.socket,
        &Request::SetSecret {
            name: "anthropic".into(),
            host: "api.anthropic.com".into(),
            header: "x-api-key".into(),
            bearer: false,
            value: Secret::new("sk-ant-top-secret".into()),
        },
    )
    .unwrap();
    assert_eq!(
        saved,
        Response::SecretSaved {
            name: "anthropic".into()
        }
    );
    let Response::Secrets { secrets } = door::ask(&daemon.socket, &Request::Secrets {}).unwrap() else {
        panic!("expected Secrets response");
    };
    assert_eq!(secrets.len(), 1);
    assert_eq!(secrets[0].name, "anthropic");
    assert_eq!(secrets[0].host, "api.anthropic.com");
    assert_eq!(secrets[0].header, "x-api-key");
    assert!(!secrets[0].bearer);
    let raw = fs::read_to_string(daemon.dir.join("data/vault/secrets.json")).unwrap();
    assert!(!raw.contains("sk-ant-top-secret"));

    let removed = door::ask(
        &daemon.socket,
        &Request::RemoveSecret {
            name: "anthropic".into(),
        },
    )
    .unwrap();
    assert_eq!(
        removed,
        Response::SecretSaved {
            name: "anthropic".into()
        }
    );
    assert_eq!(
        door::ask(&daemon.socket, &Request::Secrets {}).unwrap(),
        Response::Secrets { secrets: vec![] }
    );
}
