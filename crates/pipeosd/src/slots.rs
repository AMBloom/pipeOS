//! The two system slots of the stick this box started from.
//!
//! The box's own stick is the disk whose partition 1 has the unique ID the
//! boot loader passed as `pipeos.disk=`; slot a is partition 2 of that disk
//! and slot b partition 3 (`docs/boot-and-update.md` section 3). A
//! partition is never chosen by its name, so a second stick with the same
//! names is not this box's (#455).
//!
//! An image is only ever written to the idle slot: the one the box did not
//! start from. Nothing here can write the running one (#374).

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use crypto::Sha512;
use release::grubenv::Slot;
use release::signature::{self, Keys, Purpose, SignatureFile};

/// How much is read and written at a time.
const CHUNK: usize = 1024 * 1024;

/// The first four bytes of a system image (a squashfs filesystem).
pub const IMAGE_BEGINS: &[u8] = b"hsqs";

/// What the boot loader told the kernel about this start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Started {
    /// The unique ID of partition 1 of the disk started from, in lower case.
    pub disk: String,
    /// The slot that is running.
    pub slot: Slot,
}

/// Reads `pipeos.disk=` and `pipeos.slot=` from the kernel command line.
pub fn started(command_line: &str) -> Result<Started, String> {
    let word = |name: &str| command_line.split_whitespace().find_map(|word| word.strip_prefix(name));
    let disk = word("pipeos.disk=")
        .filter(|id| !id.is_empty())
        .ok_or("the kernel command line names no disk (pipeos.disk=)")?
        .to_ascii_lowercase();
    let slot = match word("pipeos.slot=") {
        Some("a") => Slot::A,
        Some("b") => Slot::B,
        _ => return Err("the kernel command line names no slot (pipeos.slot=a or b)".into()),
    };
    Ok(Started { disk, slot })
}

/// The stick this box started from.
#[derive(Debug, Clone)]
pub struct Stick {
    /// Where the kernel describes devices (`/sys`).
    pub sys_root: PathBuf,
    /// Where the devices are (`/dev`).
    pub dev_root: PathBuf,
    /// This start.
    pub started: Started,
}

impl Stick {
    /// Where the kernel describes the box's own disk, whole.
    pub fn disk(&self) -> Result<PathBuf, String> {
        let id = format!("partuuid={}", self.started.disk);
        let blocks = self.sys_root.join("class/block");
        let entries = fs::read_dir(&blocks).map_err(|e| format!("{} cannot be read: {e}", blocks.display()))?;
        for entry in entries.flatten() {
            let first = entry.path();
            let is_ours = fs::read_to_string(first.join("uevent"))
                .is_ok_and(|uevent| uevent.lines().any(|line| line.to_ascii_lowercase() == id));
            if !is_ours {
                continue;
            }
            // the partitions of a disk lie side by side, inside the disk
            return fs::canonicalize(&first)
                .ok()
                .and_then(|first| first.parent().map(Path::to_path_buf))
                .ok_or("the disk this box started from could not be followed".into());
        }
        Err(format!("no disk with the ID {} is attached", self.started.disk))
    }

    /// The device of partition `number` of the box's own disk.
    pub fn partition(&self, number: u32) -> Result<PathBuf, String> {
        for sibling in fs::read_dir(self.disk()?).map_err(|e| e.to_string())?.flatten() {
            let its_number = fs::read_to_string(sibling.path().join("partition"));
            if its_number.is_ok_and(|text| text.trim() == number.to_string()) {
                return Ok(self.dev_root.join(sibling.file_name()));
            }
        }
        Err(format!("the disk {} has no partition {number}", self.started.disk))
    }

    /// Writes the image in `file`, and its signature file after it, to the
    /// idle slot, and reads both back from the stick. Returns the slot
    /// written.
    ///
    /// Before a byte is written the file must begin as a system image, be
    /// the file its signature file (`file` with `.sig` after its name) was
    /// made for, signed by both of `keys`, and fit the slot with its
    /// signature (`docs/releases.md`, "The signature file").
    ///
    /// What is trusted afterwards is the slot, not the file: the slot is
    /// read back from the stick and checked against the signature again. A
    /// slot that does not pass has its beginning wiped so that it cannot
    /// be started.
    ///
    /// `before_writing` is called once the file has been found fit to
    /// write and before the first byte goes to the slot: from then on the
    /// slot no longer holds what it held.
    pub fn write_idle(
        &self,
        file: &Path,
        keys: &Keys,
        before_writing: impl FnOnce() -> Result<(), String>,
    ) -> Result<Slot, String> {
        let idle = self.started.slot.other();
        let number = match idle {
            Slot::A => 2,
            Slot::B => 3,
        };
        let device = self.partition(number)?;
        let mut image = File::open(file).map_err(|e| format!("{} cannot be read: {e}", file.display()))?;
        let mut begins = [0; 4];
        if image.read_exact(&mut begins).is_err() || begins != IMAGE_BEGINS {
            return Err(format!("{} is not a system image", file.display()));
        }
        let (signature, written_beside) = signature_beside(file)?;
        image.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
        let (size, sha512) =
            signature::measure(&mut image).map_err(|e| format!("{} cannot be read: {e}", file.display()))?;
        signature
            .check(keys, size, &sha512)
            .map_err(|refused| format!("{} is not a signed release: {refused}", file.display()))?;

        let at = |e: io::Error| format!("slot {} ({}): {e}", idle.letter(), device.display());
        let mut slot = OpenOptions::new().write(true).open(&device).map_err(at)?;
        let room = slot.seek(SeekFrom::End(0)).map_err(at)?;
        let whole = size + written_beside.len() as u64;
        if whole > room {
            return Err(format!(
                "the image with its signature is {whole} bytes and slot {} holds {room}",
                idle.letter()
            ));
        }
        before_writing()?;
        image.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
        slot.seek(SeekFrom::Start(0)).map_err(at)?;
        io::copy(&mut Read::by_ref(&mut image).take(size), &mut slot).map_err(at)?;
        slot.write_all(&written_beside).map_err(at)?;
        slot.sync_all().map_err(at)?;
        drop(slot);

        let read_back = match read_back(&device, 0, size, written_beside.len()) {
            Err(e) => Err(at(e)),
            Ok(None) => Err("it ends before the image does".to_owned()),
            Ok(Some((_, after))) if after != written_beside => {
                Err("what follows the image is not its signature file".to_owned())
            }
            Ok(Some((sha512, _))) => signature
                .check(keys, size, &sha512)
                .map_err(|refused| refused.to_string()),
        };
        read_back.map(|()| idle).map_err(|why| {
            // not the release: make sure nothing starts from it
            if let Ok(mut slot) = OpenOptions::new().write(true).open(&device) {
                let _ = slot.write_all(&[0; 4096]).and_then(|()| slot.sync_all());
            }
            format!(
                "slot {} ({}), read back, is not the image that was written: {why}",
                idle.letter(),
                device.display()
            )
        })
    }
}

/// The signature file beside an image, read to its bound and found well
/// formed, with its bytes as they are to be written after the image.
fn signature_beside(file: &Path) -> Result<(SignatureFile, Vec<u8>), String> {
    let mut name = file.as_os_str().to_owned();
    name.push(".sig");
    let path = PathBuf::from(name);
    let unsigned = |why: String| format!("{} is not a signed release: {}: {why}", file.display(), path.display());
    let mut bytes = Vec::new();
    File::open(&path)
        .and_then(|beside| beside.take(signature::LARGEST as u64 + 1).read_to_end(&mut bytes))
        .map_err(|e| unsigned(e.to_string()))?;
    if bytes.len() > signature::LARGEST {
        return Err(unsigned("it is too long to be a signature file".into()));
    }
    let read = SignatureFile::parse(&bytes, Purpose::Image).map_err(|refused| unsigned(refused.to_string()))?;
    Ok((read, bytes))
}

/// Reads `size` bytes of `device`, from `start`, for their SHA-512, and the
/// `after` bytes that follow them. `None` when the device ends first.
///
/// The device is read past the kernel's own copy of what was just written
/// (`O_DIRECT`), so that it is the stick that answers. Where that is not
/// possible (a file standing in for a device, in a test) it is read the
/// ordinary way.
pub fn read_back(device: &Path, start: u64, size: u64, after: usize) -> io::Result<Option<([u8; 64], Vec<u8>)>> {
    const BLOCK: usize = 4096;
    let direct = OpenOptions::new().read(true).custom_flags(libc::O_DIRECT).open(device);
    let mut written = match direct {
        Ok(file) => file,
        Err(_) => File::open(device)?,
    };
    written.seek(SeekFrom::Start(start))?;
    // a direct read needs memory that starts on a block's edge
    let mut space = vec![0u8; CHUNK + BLOCK];
    let skip = space.as_ptr().align_offset(BLOCK);
    let back = &mut space[skip..skip + CHUNK];
    let mut digest = Sha512::new();
    let mut following = Vec::with_capacity(after);
    let mut left = size + after as u64;
    while left > 0 {
        let now = usize::try_from(left).map_or(CHUNK, |left| left.min(CHUNK));
        // whole blocks are asked for; the device may give fewer at a time
        let ask = now.div_ceil(BLOCK) * BLOCK;
        let mut got = 0;
        while got < now {
            match written.read(&mut back[got..ask])? {
                0 => return Ok(None),
                more => got += more,
            }
        }
        // how much of this piece is still the image
        let of_image = usize::try_from(left.saturating_sub(after as u64)).map_or(now, |image| image.min(now));
        digest.update(&back[..of_image]);
        following.extend_from_slice(&back[of_image..now]);
        left -= now as u64;
    }
    Ok(Some((digest.finish(), following)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_command_line_names_the_disk_and_the_slot() {
        let line = "console=ttyS0 pipeos.disk=89745AF9-37B1-4A8F-89C4-74B611FBC2BF pipeos.slot=b panic=10\n";
        assert_eq!(
            started(line).unwrap(),
            Started {
                disk: "89745af9-37b1-4a8f-89c4-74b611fbc2bf".into(),
                slot: Slot::B
            }
        );
        assert!(started("pipeos.slot=a").is_err());
        assert!(started("pipeos.disk= pipeos.slot=a").is_err());
        assert!(started("pipeos.disk=x").is_err());
        assert!(started("pipeos.disk=x pipeos.slot=c").is_err());
    }

    /// A stand-in for /sys and /dev: disks, each with four partitions, each
    /// partition a file of `size` bytes.
    fn machine(name: &str, disks: &[(&str, &str)], size: usize) -> (PathBuf, PathBuf) {
        let root = std::env::temp_dir().join(format!("slots-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let (sys, dev) = (root.join("sys"), root.join("dev"));
        fs::create_dir_all(sys.join("class/block")).unwrap();
        fs::create_dir_all(&dev).unwrap();
        for (disk, id) in disks {
            for number in 1..=4 {
                let part = format!("{disk}{number}");
                let dir = sys.join("devices").join(disk).join(&part);
                fs::create_dir_all(&dir).unwrap();
                fs::write(dir.join("partition"), format!("{number}\n")).unwrap();
                let uevent = format!("DEVNAME={part}\nPARTN={number}\nPARTUUID={id}-0{number}\nPARTNAME=PIPEOS-X\n");
                fs::write(dir.join("uevent"), uevent).unwrap();
                std::os::unix::fs::symlink(&dir, sys.join("class/block").join(&part)).unwrap();
                fs::write(dev.join(&part), vec![number; size]).unwrap();
            }
        }
        (sys, dev)
    }

    fn stick(sys: &Path, dev: &Path, disk: &str, slot: Slot) -> Stick {
        Stick {
            sys_root: sys.into(),
            dev_root: dev.into(),
            started: Started {
                disk: format!("{disk}-01"),
                slot,
            },
        }
    }

    fn signing(seeds: u8) -> [crypto::SigningKey; 2] {
        crypto::Algorithm::BOTH.map(|algorithm| crypto::SigningKey::from_seed(algorithm, &[seeds; 32]).unwrap())
    }

    /// The keys a box in these tests carries.
    fn keys() -> Keys {
        let [ed25519, ml_dsa_87] = signing(1);
        Keys {
            ed25519: ed25519.public_key(),
            ml_dsa_87: ml_dsa_87.public_key(),
        }
    }

    /// An image of `len` bytes with its signature file beside it, signed
    /// with the secrets of the box's keys, or with others.
    fn image_signed_with(dir: &Path, len: usize, seeds: u8) -> PathBuf {
        let mut bytes = b"hsqs".to_vec();
        bytes.extend((0..len - 4).map(|i| (i % 251) as u8));
        let path = dir.join("image");
        fs::write(&path, &bytes).unwrap();
        let (size, sha512) = signature::measure(&bytes[..]).unwrap();
        let line = signature::write(Purpose::Image, size, &sha512, &signing(seeds)).unwrap();
        fs::write(dir.join("image.sig"), line).unwrap();
        path
    }

    fn image(dir: &Path, len: usize) -> PathBuf {
        image_signed_with(dir, len, 1)
    }

    #[test]
    fn the_idle_slot_is_written_and_the_running_one_is_not() {
        let (sys, dev) = machine("idle", &[("sda", "aaaa")], 3 * CHUNK);
        let file = image(&dev, 2 * CHUNK + 777);
        let on_a = stick(&sys, &dev, "aaaa", Slot::A);
        assert_eq!(on_a.write_idle(&file, &keys(), || Ok(())).unwrap(), Slot::B);
        let written = fs::read(dev.join("sda3")).unwrap();
        let (image, after) = written.split_at(2 * CHUNK + 777);
        assert_eq!(image, fs::read(&file).unwrap());
        // the signature file straight after the image, and then what was there
        let beside = fs::read(dev.join("image.sig")).unwrap();
        assert_eq!(after[..beside.len()], beside[..]);
        assert!(
            after[beside.len()..].iter().all(|byte| *byte == 3),
            "past the signature"
        );
        assert_eq!(fs::read(dev.join("sda2")).unwrap(), vec![2; 3 * CHUNK]);

        let on_b = stick(&sys, &dev, "aaaa", Slot::B);
        assert_eq!(on_b.write_idle(&file, &keys(), || Ok(())).unwrap(), Slot::A);
        assert_eq!(
            fs::read(dev.join("sda3")).unwrap(),
            written,
            "the running slot was written"
        );
        fs::remove_dir_all(sys.parent().unwrap()).unwrap();
    }

    #[test]
    fn a_second_stick_is_never_written_whatever_order_they_come_in() {
        let (sys, dev) = machine("two", &[("sda", "other"), ("sdb", "ours")], CHUNK);
        let file = image(&dev, 4096);
        let ours = stick(&sys, &dev, "ours", Slot::A);
        assert_eq!(ours.partition(4).unwrap(), dev.join("sdb4"));
        ours.write_idle(&file, &keys(), || Ok(())).unwrap();
        for number in 1..=4u8 {
            let theirs = fs::read(dev.join(format!("sda{number}"))).unwrap();
            assert_eq!(theirs, vec![number; CHUNK]);
        }
        assert!(fs::read(dev.join("sdb3")).unwrap().starts_with(b"hsqs"));
        fs::remove_dir_all(sys.parent().unwrap()).unwrap();
    }

    #[test]
    fn what_is_not_an_image_not_signed_or_does_not_fit_writes_nothing() {
        let (sys, dev) = machine("refused", &[("sda", "aaaa")], CHUNK);
        let on_a = stick(&sys, &dev, "aaaa", Slot::A);
        let not_one = dev.join("notes");
        fs::write(&not_one, b"some text, not an image").unwrap();
        // and what is done before the first byte is written is not done
        let never = || -> Result<(), String> { panic!("a refused file got as far as being written") };
        let refused = |file: &Path| on_a.write_idle(file, &keys(), never).unwrap_err();
        assert!(refused(&not_one).contains("is not a system image"));
        assert!(refused(&image(&dev, CHUNK + 1)).contains("slot b holds"));
        // an image and its signature that fit only without the signature
        assert!(refused(&image(&dev, CHUNK - 100)).contains("slot b holds"));
        assert!(refused(&dev.join("missing")).contains("cannot be read"));

        // signed by other keys, changed after it was signed, and not signed
        assert!(refused(&image_signed_with(&dev, 4096, 2)).contains("rule 4: the ed25519 signature"));
        let changed = image(&dev, 4096);
        fs::write(&changed, [&b"hsqs"[..], &[7; 4092]].concat()).unwrap();
        assert!(refused(&changed).contains("rule 3: the file's SHA-512"));
        fs::remove_file(dev.join("image.sig")).unwrap();
        assert!(refused(&changed).contains("is not a signed release"));
        assert_eq!(fs::read(dev.join("sda3")).unwrap(), vec![3; CHUNK]);

        let gone = stick(&sys, &dev, "bbbb", Slot::A);
        assert!(
            gone.write_idle(&image(&dev, 4096), &keys(), || Ok(()))
                .unwrap_err()
                .contains("no disk with the ID")
        );
        fs::remove_dir_all(sys.parent().unwrap()).unwrap();
    }

    #[test]
    fn reading_back_finds_one_wrong_byte_and_a_slot_cut_short() {
        let (sys, dev) = machine("differs", &[("sda", "aaaa")], 8);
        let size = CHUNK + 5000;
        let mut bytes = fs::read(image(&dev, size + 300)).unwrap();
        let copy = dev.join("copy");
        let read = |bytes: &[u8]| {
            fs::write(&copy, bytes).unwrap();
            read_back(&copy, 0, size as u64, 300).unwrap()
        };
        let (_, wanted) = signature::measure(&bytes[..size]).unwrap();
        assert_eq!(read(&bytes), Some((wanted, bytes[size..].to_vec())));
        bytes[size - 1] ^= 1;
        assert_ne!(read(&bytes).unwrap().0, wanted);
        assert_eq!(read(&bytes[..size + 299]), None);
        fs::remove_dir_all(sys.parent().unwrap()).unwrap();
    }
}
