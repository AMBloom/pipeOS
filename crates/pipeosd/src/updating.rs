//! The two slots of the stick: meeting them at the start, deciding about a
//! version that is being tried, updating, and going back.

use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use door::Response;

use super::{Settings, WRONG_SLOT, places, restart};
use crate::{boot, health, jobs, slots, state};

/// The stick this box started from, or why that cannot be told.
pub(super) fn own_stick(settings: &Settings) -> Result<slots::Stick, String> {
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
pub(super) fn meet_slots(settings: &Settings) -> Option<boot::Start> {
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
pub(super) fn decide_trial(settings: &Settings, trying: &boot::Trying) {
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
pub(super) fn versions(settings: &Settings) -> Response {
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
pub(super) fn update(file: &Path, settings: &Settings) -> Result<(release::grubenv::Slot, String), String> {
    if !file.is_absolute() {
        return Err("the image must be named by its whole path".into());
    }
    try_other_slot(Some(file), settings)
}

/// Going back (`docs/boot-and-update.md` section 5, #377): the version in
/// the other slot is set to be tried once, as an update's is, and the box
/// restarts. Nothing is written to either slot. The older version meets
/// the saved state by its own rule when it starts (section 7).
pub(super) fn go_back(settings: &Settings) -> Result<(release::grubenv::Slot, String), String> {
    try_other_slot(None, settings)
}

/// What going back would do, and nothing done: the slot and the version,
/// and the parts of the saved state whose changes since the update would
/// be lost (section 7). Refused when going back would be.
pub(super) fn go_back_plan(settings: &Settings) -> Result<(release::grubenv::Slot, String, Vec<String>), String> {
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
