//! Which versions this box may be offered: the newest signed version list it
//! has accepted, and never an older one (#456).
//!
//! A bad release is withdrawn by taking it off the list. An older list still
//! names it and is still well signed, so the box remembers the highest
//! number it has accepted and refuses a lower one for good. That number is
//! kept beside the saved state and is not a part of it: going back to an
//! earlier version must not take it back too.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use release::Version;
use release::list::{Day, VersionList};
use release::signature::{Keys, Purpose, SignatureFile, measure};
use serde::{Deserialize, Serialize};

use crate::clock;

/// In the state directory.
const KEPT: &str = "version-list";

/// The list this box has accepted. The number and the day are beside the
/// list and not only in it, so that a version that cannot read a later
/// list's format still knows them.
#[derive(Serialize, Deserialize)]
struct Kept {
    number: u64,
    signed: String,
    list: String,
}

/// What the box knows about versions newer than its own.
#[derive(Debug, PartialEq, Eq)]
pub struct Offer {
    /// The newest version it may be offered, if there is one newer than
    /// the one that runs.
    pub newer: Option<Version>,
    /// The day the list was signed, if there is a list.
    pub signed: Option<Day>,
    /// Why nothing can be said: there is no list, or it is out of date.
    pub problem: Option<String>,
}

/// Takes a list, if both release keys signed it and it is not older than
/// the one this box has.
pub fn accept(state_dir: &Path, keys: &Keys, list: &str, signature: &str) -> Result<(), String> {
    // who signed it comes first: nothing in it is read before
    let not_signed = |why: &dyn std::fmt::Display| format!("the version list is not a signed one: {why}");
    let (size, sha512) = measure(list.as_bytes()).map_err(|e| not_signed(&e))?;
    SignatureFile::parse(signature.as_bytes(), Purpose::VersionList)
        .and_then(|signature| signature.check(keys, size, &sha512))
        .map_err(|e| not_signed(&e))?;
    let kept = kept(state_dir);
    let read = VersionList::parse(list.as_bytes()).map_err(|e| e.to_string())?;
    let accepted = kept.as_ref().map_or(0, |kept| kept.number);
    read.usable(accepted, today(kept.as_ref())).map_err(|e| e.to_string())?;
    if kept.is_some_and(|kept| kept.number == read.number) {
        return Ok(());
    }
    let kept = Kept {
        number: read.number,
        signed: read.signed.to_string(),
        list: list.into(),
    };
    save(state_dir, &kept).map_err(|e| format!("the version list could not be kept: {e}"))
}

/// What `running` may be offered, by the list this box has.
pub fn look(state_dir: &Path, running: Option<Version>) -> Offer {
    let Some(kept) = kept(state_dir) else {
        return Offer {
            newer: None,
            signed: None,
            problem: Some("this box has no version list yet".into()),
        };
    };
    let list = VersionList::parse(kept.list.as_bytes()).and_then(|list| {
        list.usable(kept.number, today(Some(&kept)))?;
        Ok(list)
    });
    let signed = Day::parse(&kept.signed);
    match list {
        Ok(list) => Offer {
            newer: running.and_then(|running| list.newer_than(running).last().map(|entry| entry.version)),
            signed,
            problem: None,
        },
        Err(why) => Offer {
            newer: None,
            signed,
            problem: Some(why.to_string()),
        },
    }
}

/// The day the newest list this box has accepted was signed: the clock
/// cannot be right if it says an earlier one.
pub fn signed(state_dir: &Path) -> Option<Day> {
    Day::parse(&kept(state_dir)?.signed)
}

/// The day a list is judged by. A clock can be behind, and then it is the
/// latest day that is known to have been (Sam, 2026-12-12): the day this
/// version was made, or the day the list it has was signed.
fn today(kept: Option<&Kept>) -> Day {
    let known = kept.and_then(|kept| Day::parse(&kept.signed));
    let clock = Day::from_clock(clock::now().max(clock::built()));
    known.map_or(clock, |known| known.max(clock))
}

fn file(state_dir: &Path) -> PathBuf {
    state_dir.join(KEPT)
}

fn kept(state_dir: &Path) -> Option<Kept> {
    let bytes = match fs::read(file(state_dir)) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return None,
        Err(e) => {
            eprintln!("pipeosd: the version list cannot be read: {e}");
            return None;
        }
    };
    serde_json::from_slice(&bytes)
        .inspect_err(|e| eprintln!("pipeosd: the version list that was kept is damaged: {e}"))
        .ok()
}

/// Whole or not at all, whenever the power goes.
fn save(state_dir: &Path, kept: &Kept) -> io::Result<()> {
    fs::create_dir_all(state_dir)?;
    let beside = file(state_dir).with_extension("new");
    let mut new = File::create(&beside)?;
    new.write_all(&serde_json::to_vec(kept)?)?;
    new.sync_all()?;
    fs::rename(&beside, file(state_dir))?;
    File::open(state_dir)?.sync_all()
}
