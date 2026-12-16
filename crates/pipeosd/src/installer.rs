//! Makes a new stick from the running box (#426): the same four partitions
//! on every stick, with the version that is running in slot a
//! (`docs/boot-and-update.md` sections 3 and 8).
//!
//! It writes to a USB stick that was named, never to an internal drive and
//! never to the stick the box started from. A stick is named by what the
//! kernel calls it and a number that is new each time one is plugged in, so
//! that a stick put in the place of another is not the one that was named.
//!
//! The partition table is written last. Until then the stick has none, so
//! one that was cut off half way starts nothing and is simply made again.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Mutex;

use release::grubenv::Slot;
use release::signature::{self, Keys, Purpose, SignatureFile};

use crate::slots::{self, Stick};

/// The first partition of every stick, whole: GRUB, its menu, and its
/// settings with slot a as the good one. The build puts it in the image.
pub const BOOT_PARTITION: &str = "/usr/share/pipeos/boot-partition";

const MB: u64 = 1024 * 1024;
/// Where each partition begins, and the first one's and a slot's size.
const BOOT: u64 = MB;
const BOOT_SIZE: u64 = 64 * MB;
const SLOT_SIZE: u64 = 3072 * MB;
const SLOT_A: u64 = BOOT + BOOT_SIZE;
const SLOT_B: u64 = SLOT_A + SLOT_SIZE;
const DATA: u64 = SLOT_B + SLOT_SIZE;
/// Left free at the end, where the table's second copy goes.
const END: u64 = MB;
/// The smallest stick: an "8 GB" one, which leaves a little for data.
const SMALLEST: u64 = DATA + 1024 * MB + END;

/// The running box's side of it.
#[derive(Debug)]
pub struct Installer<'a> {
    /// The stick the box started from.
    pub own: Stick,
    /// The list of what is mounted.
    pub mounts: &'a Path,
    /// The keys the image must be signed by.
    pub keys: Keys,
    /// [`BOOT_PARTITION`].
    pub boot_partition: &'a Path,
}

/// Every stick that could be written.
pub fn sticks(own: &Stick, mounts: &Path) -> Result<Vec<door::BlankStick>, String> {
    let own_disk = own.disk()?;
    let mounted = fs::read_to_string(mounts).map_err(|e| format!("what is mounted could not be read: {e}"))?;
    let blocks = own.sys_root.join("block");
    let entries = fs::read_dir(&blocks).map_err(|e| format!("{} cannot be read: {e}", blocks.display()))?;
    let mut found = Vec::new();
    for entry in entries.flatten() {
        let Ok(disk) = fs::canonicalize(entry.path()) else {
            continue;
        };
        let name = entry.file_name().to_string_lossy().into_owned();
        let read = |file: &str| {
            fs::read_to_string(disk.join(file))
                .map(|text| text.trim().to_owned())
                .unwrap_or_default()
        };
        // on USB, by where the kernel says it is attached
        let on_usb = disk
            .components()
            .any(|part| part.as_os_str().to_string_lossy().starts_with("usb"));
        let device = own.dev_root.join(&name).display().to_string();
        let in_use = mounted.lines().any(|line| line.starts_with(&device));
        let size = read("size").parse::<u64>().unwrap_or(0) * 512;
        if !on_usb || disk == own_disk || in_use || size < SMALLEST || read("ro") == "1" {
            continue;
        }
        let empty = !fs::read_dir(&disk).is_ok_and(|mut inside| {
            inside.any(|inside| inside.is_ok_and(|inside| inside.path().join("partition").exists()))
        });
        found.push(door::BlankStick {
            id: format!("{name}-{}", read("diskseq")),
            what: format!("{} {}", read("device/vendor"), read("device/model"))
                .trim()
                .into(),
            size,
            empty,
        });
    }
    found.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(found)
}

impl Installer<'_> {
    /// Makes the stick `id`, one of those [`sticks`] gave.
    pub fn make(&self, id: &str) -> Result<(), String> {
        static ONE: Mutex<()> = Mutex::new(());
        let Ok(_one) = ONE.try_lock() else {
            return Err("a stick is being made already".into());
        };
        // what will be written is checked before anything is
        let running = self.own.partition(match self.own.started.slot {
            Slot::A => 2,
            Slot::B => 3,
        })?;
        let (size, signature) = signed_image(&running, &self.keys)?;
        let mut boot = File::open(self.boot_partition)
            .map_err(|e| format!("this version carries no first partition for a stick: {e}"))?;

        if !sticks(&self.own, self.mounts)?.iter().any(|stick| stick.id == id) {
            return Err(format!(
                "{id} is not a stick that can be written: look at the list again"
            ));
        }
        let name = id.rsplit_once('-').map_or(id, |(name, _)| name);
        let device = self.own.dev_root.join(name);
        let failed = |what: &str| format!("the stick {id} is not finished, and starts nothing: {what}");
        let at = |e: io::Error| failed(&e.to_string());

        eprintln!("pipeosd: making a stick: erasing {id}");
        let mut stick = OpenOptions::new().write(true).open(&device).map_err(at)?;
        let whole = stick.seek(SeekFrom::End(0)).map_err(at)?;
        // no table, in either place it is kept, and nothing in slot b
        for place in [0, whole - END, SLOT_B] {
            stick.seek(SeekFrom::Start(place)).map_err(at)?;
            stick.write_all(&vec![0; MB as usize]).map_err(at)?;
        }
        stick.sync_all().map_err(at)?;
        eprintln!("pipeosd: making a stick: writing {id}");
        stick.seek(SeekFrom::Start(SLOT_A)).map_err(at)?;
        let image = File::open(&running).map_err(at)?;
        io::copy(&mut image.take(size), &mut stick).map_err(at)?;
        stick.write_all(&signature).map_err(at)?;
        stick.seek(SeekFrom::Start(BOOT)).map_err(at)?;
        io::copy(&mut Read::by_ref(&mut boot).take(BOOT_SIZE), &mut stick).map_err(at)?;
        stick.sync_all().map_err(at)?;
        drop(stick);

        let data = (whole - END - DATA) / 1024;
        let options = format!("root_owner=0:0,offset={DATA}");
        let device_name = device.display().to_string();
        run(
            "mke2fs",
            &[
                "-q",
                "-F",
                "-t",
                "ext4",
                "-L",
                "PIPEOS-DATA",
                "-E",
                &options,
                &device_name,
                &format!("{data}k"),
            ],
            "",
        )
        .map_err(|e| failed(&e))?;

        // the slot, read back from the stick, is the signed release
        match slots::read_back(&device, SLOT_A, size, signature.len()).map_err(at)? {
            Some((sha512, after)) if after == signature => read_signature(&signature)
                .and_then(|read| read.check(&self.keys, size, &sha512).map_err(|e| e.to_string()))
                .map_err(|e| failed(&format!("read back, it is not what was written: {e}")))?,
            _ => return Err(failed("read back, it is not what was written")),
        }

        let table = table(data * 1024);
        run("sfdisk", &["-q", "--wipe", "never", &device_name], &table).map_err(|e| failed(&e))?;
        eprintln!("pipeosd: making a stick: {id} is ready");
        Ok(())
    }
}

/// The table, as sfdisk reads it: in sectors of 512 bytes.
fn table(data: u64) -> String {
    let line = |start: u64, size: u64, rest: &str| format!("start={}, size={}, {rest}\n", start / 512, size / 512);
    [
        "label: gpt\n".into(),
        line(BOOT, BOOT_SIZE, "type=U, name=PIPEOS-BOOT"),
        line(SLOT_A, SLOT_SIZE, "name=PIPEOS-A"),
        line(SLOT_B, SLOT_SIZE, "name=PIPEOS-B"),
        line(DATA, data, "name=PIPEOS-DATA"),
    ]
    .concat()
}

/// How long the image in a slot is, and the signature file that follows it.
/// Both are checked: what runs is not copied unless it is a release.
fn signed_image(slot: &Path, keys: &Keys) -> Result<(u64, Vec<u8>), String> {
    let no = |why: &str| format!("the running version cannot be copied to a stick: {why}");
    let at = |e: io::Error| no(&e.to_string());
    let mut file = File::open(slot).map_err(at)?;
    let mut begins = [0; 48];
    file.read_exact(&mut begins).map_err(at)?;
    // a squashfs says how many bytes it uses, and is filled up to 4096
    let used = u64::from_le_bytes(begins[40..48].try_into().unwrap_or_default());
    if !begins.starts_with(slots::IMAGE_BEGINS) || used > SLOT_SIZE {
        return Err(no("its slot holds no system image"));
    }
    let size = used.next_multiple_of(4096);
    file.seek(SeekFrom::Start(size)).map_err(at)?;
    let mut after = Vec::new();
    file.take(signature::LARGEST as u64)
        .read_to_end(&mut after)
        .map_err(at)?;
    let end = after
        .iter()
        .position(|byte| *byte == b'\n')
        .ok_or(no("no signature follows it"))?;
    after.truncate(end + 1);
    let read = read_signature(&after).map_err(|e| no(&e))?;
    let (measured, sha512) = signature::measure(File::open(slot).map_err(at)?.take(size)).map_err(at)?;
    read.check(keys, measured, &sha512).map_err(|e| no(&e.to_string()))?;
    Ok((size, after))
}

fn read_signature(bytes: &[u8]) -> Result<SignatureFile, String> {
    SignatureFile::parse(bytes, Purpose::Image).map_err(|e| e.to_string())
}

fn run(program: &str, arguments: &[&str], input: &str) -> Result<(), String> {
    let at = |e: io::Error| format!("{program}: {e}");
    let mut child = Command::new(program)
        .args(arguments)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(at)?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(input.as_bytes()).map_err(at)?;
    }
    let said = child.wait_with_output().map_err(at)?;
    if said.status.success() {
        return Ok(());
    }
    Err(format!("{program}: {}", String::from_utf8_lossy(&said.stderr).trim()))
}
