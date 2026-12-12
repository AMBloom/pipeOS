//! Which slot the box starts from: the copy of GRUB's two words on the
//! data volume, and what to do at a start when the running slot, that copy
//! and GRUB's own file do not agree (`docs/boot-and-update.md` section 5).
//!
//! The copy is the authority. Every change is written to it first and to
//! GRUB's file second, so after a power cut the copy is never behind.
//! It is not part of the saved state: it is never copied before an update
//! nor put back after one that failed.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use release::grubenv::{Settings, Slot};
use serde::{Deserialize, Serialize};

/// The format number of the copy.
const FORMAT: u32 = 1;

/// Why a slot is being tried.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Purpose {
    /// A new version, written to the idle slot.
    Update,
    /// The Owner asked for the version in the other slot.
    GoBack,
}

/// A slot that is to be started once.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct Trying {
    /// The slot, `a` or `b`.
    pub slot: String,
    /// The version in it.
    pub version: String,
    /// Why.
    pub purpose: Purpose,
    /// Whether GRUB's file has been told. Until it has, nothing was tried.
    pub handed_over: bool,
}

/// The version this box ran before the one it is on, whole in the other
/// slot: what going back goes back to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct Previous {
    /// The slot it is in, `a` or `b`.
    pub slot: String,
    /// The version.
    pub version: String,
}

/// The copy on the data volume.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct Words {
    format: u32,
    /// The slot the box starts from, `a` or `b`.
    pub good: String,
    /// The slot to start once, if any.
    pub trying: Option<Trying>,
    /// How many times in a row GRUB's file was repaired because the box
    /// had started from the wrong slot.
    pub repairs: u32,
    /// The version to go back to, if there is one. It is set when a version
    /// that was tried is kept, and taken away before an update writes to
    /// the slot it is in: a slot that holds a rejected version, or part of
    /// an image, is not a version this box ran.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous: Option<Previous>,
}

impl Words {
    /// A copy that says the box starts from `good` and tries nothing.
    pub fn settled(good: Slot) -> Self {
        Words {
            format: FORMAT,
            good: good.letter().into(),
            trying: None,
            repairs: 0,
            previous: None,
        }
    }
}

/// Where the copy is kept on the data volume.
pub fn copy_path(data_volume: &Path) -> PathBuf {
    data_volume.join("system/slots")
}

/// Reads the copy: `None` if there is none, or if it cannot be understood.
/// It is renamed into place, so that means a new stick or a damaged volume.
pub fn read_copy(path: &Path) -> Option<Words> {
    let words: Words = serde_json::from_slice(&fs::read(path).ok()?).ok()?;
    let slot = |text: &str| matches!(text, "a" | "b");
    (words.format == FORMAT
        && slot(&words.good)
        && words.trying.as_ref().is_none_or(|trying| slot(&trying.slot))
        && words.previous.as_ref().is_none_or(|previous| slot(&previous.slot)))
    .then_some(words)
}

/// Writes the copy: beside, then renamed, then the directory flushed.
pub fn write_copy(path: &Path, words: &Words) -> io::Result<()> {
    let dir = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    fs::create_dir_all(dir)?;
    let mut text = serde_json::to_vec(words).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    text.push(b'\n');
    let beside = path.with_extension("new");
    let mut file = File::create(&beside)?;
    file.write_all(&text)?;
    file.sync_all()?;
    fs::rename(&beside, path)?;
    File::open(dir)?.sync_all()
}

/// How many tried versions are remembered.
const REMEMBERED: usize = 20;

/// Where the record of tried versions is kept on the data volume.
pub fn tried_path(data_volume: &Path) -> PathBuf {
    data_volume.join("system/tried")
}

/// What became of each version that was tried, oldest first. A record that
/// cannot be read is an empty one.
pub fn read_tried(path: &Path) -> Vec<door::Tried> {
    fs::read(path)
        .ok()
        .and_then(|text| serde_json::from_slice(&text).ok())
        .unwrap_or_default()
}

/// Adds one version to the record, written beside and renamed. If the last
/// entry already says this version was not kept, it stands: the version
/// that failed its own health check said why, and that is the better
/// reason.
pub fn remember(path: &Path, tried: door::Tried) -> io::Result<()> {
    let mut all = read_tried(path);
    if !tried.kept
        && all
            .last()
            .is_some_and(|last| !last.kept && last.version == tried.version)
    {
        return Ok(());
    }
    all.push(tried);
    let from = all.len().saturating_sub(REMEMBERED);
    let dir = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    fs::create_dir_all(dir)?;
    let mut text = serde_json::to_vec(&all[from..]).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    text.push(b'\n');
    let beside = path.with_extension("new");
    let mut file = File::create(&beside)?;
    file.write_all(&text)?;
    file.sync_all()?;
    fs::rename(&beside, path)?;
    File::open(dir)?.sync_all()
}

/// What a start calls for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Start {
    /// The box is on its good slot and nothing is being tried.
    Ordinary,
    /// There was no copy to go by: one is written, from GRUB's file if that
    /// can be read and otherwise from the running slot.
    NoCopy,
    /// The box is on the slot it was told to try: the health verdict
    /// decides whether it stays.
    Trial(Trying),
    /// The slot that was to be tried was started and did not last.
    DidNotLast(Trying),
    /// The power went between the copy's write and GRUB's: nothing was
    /// tried.
    Interrupted(Trying),
    /// GRUB started a slot that is neither good nor being tried. GRUB's
    /// file is put right and the box restarts into the good one.
    WrongSlot,
    /// The same, after a repair that did not help. The box stays where it
    /// is, and is not healthy.
    WrongSlotAgain,
}

/// What this start calls for, and the copy and GRUB's two words as they
/// should stand after it. `grub` is GRUB's file, if it could be read.
///
/// For [`Start::Trial`] the copy returned is unchanged: the verdict has not
/// been given yet.
pub fn at_start(running: Slot, copy: Option<Words>, grub: Option<&Settings>) -> (Start, Words) {
    let Some(mut words) = copy else {
        let good = grub.and_then(|grub| grub.slot("good")).unwrap_or(running);
        return (Start::NoCopy, Words::settled(good));
    };
    let on = running.letter();
    match words.trying.clone() {
        Some(trying) if trying.slot == on => (Start::Trial(trying), words),
        _ if words.good != on => {
            // GRUB sent the box somewhere the copy does not know
            words.repairs += 1;
            let start = if words.repairs > 1 {
                Start::WrongSlotAgain
            } else {
                Start::WrongSlot
            };
            (start, words)
        }
        Some(trying) => {
            words.trying = None;
            words.repairs = 0;
            let start = if trying.handed_over {
                Start::DidNotLast(trying)
            } else {
                Start::Interrupted(trying)
            };
            (start, words)
        }
        None => {
            words.repairs = 0;
            (Start::Ordinary, words)
        }
    }
}

/// GRUB's two words as the copy has them. Used to rewrite GRUB's file when
/// it is damaged or says something else.
///
/// GRUB clears its own `try` before it starts the slot, so during a trial
/// its file already holds no `try`; and a `try` that was never handed over
/// is not GRUB's to know.
pub fn for_grub(words: &Words, during_trial: bool) -> (Option<Slot>, Option<Slot>) {
    let slot = |text: &str| match text {
        "a" => Some(Slot::A),
        "b" => Some(Slot::B),
        _ => None,
    };
    let trying = match &words.trying {
        Some(trying) if trying.handed_over && !during_trial => slot(&trying.slot),
        _ => None,
    };
    (slot(&words.good), trying)
}

/// Whether GRUB's file says what the copy says.
pub fn grub_agrees(words: &Words, during_trial: bool, grub: Option<&Settings>) -> bool {
    grub.is_some_and(|grub| (grub.slot("good"), grub.slot("try")) == for_grub(words, during_trial))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trying(slot: &str, handed_over: bool) -> Trying {
        Trying {
            slot: slot.into(),
            version: "2027.04".into(),
            purpose: Purpose::Update,
            handed_over,
        }
    }

    fn copy(good: Slot, trying: Option<Trying>) -> Words {
        Words {
            trying,
            ..Words::settled(good)
        }
    }

    fn grub(good: Option<Slot>, trying: Option<Slot>) -> Settings {
        let mut settings = Settings::default();
        settings.set_slot("good", good).unwrap();
        settings.set_slot("try", trying).unwrap();
        settings
    }

    #[test]
    fn an_ordinary_start_changes_nothing() {
        let before = copy(Slot::A, None);
        assert_eq!(
            at_start(Slot::A, Some(before.clone()), Some(&grub(Some(Slot::A), None))),
            (Start::Ordinary, before.clone())
        );
        // a damaged file does not change what kind of start it is
        assert_eq!(at_start(Slot::A, Some(before.clone()), None), (Start::Ordinary, before));
    }

    #[test]
    fn on_the_slot_being_tried_the_verdict_decides_and_the_copy_waits() {
        let before = copy(Slot::A, Some(trying("b", true)));
        let (start, after) = at_start(Slot::B, Some(before.clone()), Some(&grub(Some(Slot::A), None)));
        assert_eq!(start, Start::Trial(trying("b", true)));
        assert_eq!(after, before);
        // the power went after GRUB's file was written and before the copy
        // was marked: GRUB started the slot all the same, and it is a trial
        let unmarked = copy(Slot::A, Some(trying("b", false)));
        assert!(matches!(at_start(Slot::B, Some(unmarked), None).0, Start::Trial(_)));
    }

    #[test]
    fn back_on_the_good_slot_after_a_try_it_did_not_last() {
        let before = copy(Slot::A, Some(trying("b", true)));
        let (start, after) = at_start(Slot::A, Some(before), Some(&grub(Some(Slot::A), None)));
        assert_eq!(start, Start::DidNotLast(trying("b", true)));
        assert_eq!(after, copy(Slot::A, None));
    }

    #[test]
    fn a_try_that_grub_was_never_told_of_was_interrupted_not_tried() {
        let before = copy(Slot::A, Some(trying("b", false)));
        let (start, after) = at_start(Slot::A, Some(before), Some(&grub(Some(Slot::A), None)));
        assert_eq!(start, Start::Interrupted(trying("b", false)));
        assert_eq!(after, copy(Slot::A, None));
    }

    #[test]
    fn a_try_that_did_not_last_leaves_the_version_to_go_back_to() {
        // going back was tried and the older version did not stay up
        let previous = Some(Previous {
            slot: "a".into(),
            version: "2027.03".into(),
        });
        let mut before = copy(Slot::B, Some(trying("a", true)));
        before.previous = previous.clone();
        let (start, after) = at_start(Slot::B, Some(before), None);
        assert!(matches!(start, Start::DidNotLast(_)));
        assert_eq!((after.trying, after.previous), (None, previous));
    }

    #[test]
    fn on_a_slot_the_copy_does_not_know_it_repairs_once_and_then_stays() {
        // slot b is good, GRUB's file was damaged, and GRUB started slot a
        let before = copy(Slot::B, None);
        let (start, after) = at_start(Slot::A, Some(before), None);
        assert_eq!(start, Start::WrongSlot);
        assert_eq!(after.repairs, 1);
        assert_eq!(for_grub(&after, false), (Some(Slot::B), None));
        // the repair did not take: the box comes up on slot a again
        let (again, after) = at_start(Slot::A, Some(after), None);
        assert_eq!(again, Start::WrongSlotAgain);
        // and when it does take, the count starts over
        let (start, after) = at_start(Slot::B, Some(after), Some(&grub(Some(Slot::B), None)));
        assert_eq!((start, after.repairs), (Start::Ordinary, 0));
    }

    #[test]
    fn the_pass_was_written_to_the_copy_and_not_to_grub() {
        // the copy says b is good; GRUB still says a and starts a
        let before = copy(Slot::B, None);
        let (start, after) = at_start(Slot::A, Some(before), Some(&grub(Some(Slot::A), None)));
        assert_eq!(start, Start::WrongSlot);
        assert!(!grub_agrees(&after, false, Some(&grub(Some(Slot::A), None))));
        assert!(grub_agrees(&after, false, Some(&grub(Some(Slot::B), None))));
    }

    #[test]
    fn with_no_copy_one_is_made_from_grub_or_from_the_running_slot() {
        assert_eq!(
            at_start(Slot::A, None, Some(&grub(Some(Slot::B), None))),
            (Start::NoCopy, copy(Slot::B, None))
        );
        assert_eq!(at_start(Slot::B, None, None), (Start::NoCopy, copy(Slot::B, None)));
        assert_eq!(
            at_start(Slot::B, None, Some(&Settings::default())),
            (Start::NoCopy, copy(Slot::B, None))
        );
    }

    #[test]
    fn grub_is_told_of_a_try_only_once_it_is_handed_over_and_not_during_it() {
        let handed = copy(Slot::A, Some(trying("b", true)));
        assert_eq!(for_grub(&handed, false), (Some(Slot::A), Some(Slot::B)));
        assert_eq!(for_grub(&handed, true), (Some(Slot::A), None));
        let not_yet = copy(Slot::A, Some(trying("b", false)));
        assert_eq!(for_grub(&not_yet, false), (Some(Slot::A), None));
    }

    #[test]
    fn a_version_that_said_why_it_failed_keeps_its_reason() {
        let dir = std::env::temp_dir().join(format!("tried-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = tried_path(&dir);
        assert!(read_tried(&path).is_empty());
        let failed = |reason: &str| door::Tried {
            version: "2027.04".into(),
            kept: false,
            reason: Some(reason.into()),
        };
        remember(&path, failed("the clock is wrong")).unwrap();
        remember(&path, failed("it did not stay up")).unwrap();
        assert_eq!(read_tried(&path), [failed("the clock is wrong")]);
        for _ in 0..REMEMBERED + 5 {
            let kept = door::Tried {
                version: "2027.05".into(),
                kept: true,
                reason: None,
            };
            remember(&path, kept).unwrap();
        }
        assert_eq!(read_tried(&path).len(), REMEMBERED);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_copy_is_written_whole_and_noise_is_no_copy() {
        let dir = std::env::temp_dir().join(format!("boot-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = copy_path(&dir);
        assert_eq!(read_copy(&path), None);
        let words = copy(Slot::A, Some(trying("b", true)));
        write_copy(&path, &words).unwrap();
        assert_eq!(read_copy(&path), Some(words));
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "{\"format\":1,\"good\":\"a\",\"trying\":{\"slot\":\"b\",\"version\":\"2027.04\",\"purpose\":\"update\",\"handed-over\":true},\"repairs\":0}\n"
        );
        // the version to go back to is written only when there is one
        let mut kept = copy(Slot::B, None);
        kept.previous = Some(Previous {
            slot: "a".into(),
            version: "2027.03".into(),
        });
        write_copy(&path, &kept).unwrap();
        assert_eq!(read_copy(&path), Some(kept));
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "{\"format\":1,\"good\":\"b\",\"trying\":null,\"repairs\":0,\"previous\":{\"slot\":\"a\",\"version\":\"2027.03\"}}\n"
        );
        for noise in [
            "",
            "{",
            "{\"format\":2,\"good\":\"a\",\"trying\":null,\"repairs\":0}",
            "{\"format\":1,\"good\":\"c\",\"trying\":null,\"repairs\":0}",
            "{\"format\":1,\"good\":\"a\",\"trying\":null,\"repairs\":0,\"previous\":{\"slot\":\"c\",\"version\":\"2027.03\"}}",
        ] {
            fs::write(&path, noise).unwrap();
            assert_eq!(read_copy(&path), None, "{noise}");
        }
        fs::remove_dir_all(dir).unwrap();
    }
}
