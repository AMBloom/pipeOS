//! The saved state: what differs from box to box and must outlive a restart.
//!
//! It is a fixed list of named parts, each one file in the state
//! directory on the data volume, and each carrying a format number
//! (`docs/boot-and-update.md` sections 6 and 7). This version knows, for
//! each part, the number it writes and the numbers it can read. A part with
//! a number it cannot read is left exactly as it is: it is never guessed at
//! and never written over.
//!
//! A part is written beside itself and renamed into place, so a power cut
//! leaves the old part or the new one, whole.

use std::fmt;
use std::fs::{self, File};
use std::io::{self, Write};
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use release::Version;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// One named part of the saved state.
#[derive(Debug)]
pub struct Part {
    /// The part's name, which is also its file's name.
    pub name: &'static str,
    /// The format number this version writes.
    pub writes: u32,
    /// The format numbers this version can read.
    pub reads: RangeInclusive<u32>,
    /// Turns content in an older format this version can read into the
    /// format it writes.
    pub upgrade: fn(format: u32, content: Value) -> Value,
}

/// The box's name.
pub const NAME: Part = Part {
    name: "name",
    writes: 1,
    reads: 1..=1,
    upgrade: |_, content| content,
};

/// Who may sign in, and the recovery code (`accounts.rs`).
pub const ACCOUNTS: Part = Part {
    name: "accounts",
    // 2: an account says where it was copied from, and where to
    writes: 2,
    reads: 1..=2,
    upgrade: |_, content| content,
};

/// The certificates browsers are shown, and their authorities
/// (`certificates.rs`).
pub const CERTIFICATES: Part = Part {
    name: "certificates",
    writes: 1,
    reads: 1..=1,
    upgrade: |_, content| content,
};

/// This box's two keys, and the member list (`membership.rs`).
pub const CLUSTER: Part = Part {
    name: "cluster",
    writes: 1,
    reads: 1..=1,
    upgrade: |_, content| content,
};

/// Every part there is. Anything else in the state directory is not saved
/// state.
pub const PARTS: &[&Part] = &[&NAME, &ACCOUNTS, &CERTIFICATES, &CLUSTER];

/// A part as it lies in its file.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored {
    format: u32,
    content: Value,
}

/// Why a part could not be read or written.
#[derive(Debug)]
pub enum StateError {
    /// The state directory or the part's file could not be used.
    Io(io::Error),
    /// The part's file is not a part.
    Damaged(&'static str),
    /// The part was written in a format this version cannot read.
    OtherFormat {
        /// The part's name.
        part: &'static str,
        /// The format number in the file.
        format: u32,
    },
}

impl fmt::Display for StateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StateError::Io(e) => write!(f, "the saved state cannot be used: {e}"),
            StateError::Damaged(part) => write!(f, "the saved {part} is damaged"),
            StateError::OtherFormat { part, format } => {
                write!(
                    f,
                    "the saved {part} is in format {format}, which this version cannot read"
                )
            }
        }
    }
}

impl From<io::Error> for StateError {
    fn from(e: io::Error) -> Self {
        StateError::Io(e)
    }
}

/// The saved state in one directory.
#[derive(Debug, Clone)]
pub struct State {
    dir: PathBuf,
}

impl State {
    /// The saved state kept in `dir`. Nothing is read or made yet.
    /// The same state, for another part of it.
    pub fn again(&self) -> Self {
        State { dir: self.dir.clone() }
    }

    pub fn at(dir: &Path) -> Self {
        State { dir: dir.into() }
    }

    /// Where it is kept: what tells one box's state from another's.
    pub fn place(&self) -> &Path {
        &self.dir
    }

    /// Reads a part: `None` if it has never been saved.
    pub fn read(&self, part: &Part) -> Result<Option<Value>, StateError> {
        let text = match fs::read(self.dir.join(part.name)) {
            Ok(text) => text,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let stored: Stored = serde_json::from_slice(&text).map_err(|_| StateError::Damaged(part.name))?;
        if !part.reads.contains(&stored.format) {
            return Err(StateError::OtherFormat {
                part: part.name,
                format: stored.format,
            });
        }
        Ok(Some(stored.content))
    }

    /// Saves a part, in the format this version writes. It returns when the
    /// part is on the disk. A part that is there in a format this version
    /// cannot read is not written over.
    pub fn write(&self, part: &Part, content: Value) -> Result<(), StateError> {
        match self.read(part) {
            Ok(_) | Err(StateError::Damaged(_)) => {}
            Err(other) => return Err(other),
        }
        fs::create_dir_all(&self.dir)?;
        let stored = Stored {
            format: part.writes,
            content,
        };
        let mut text = serde_json::to_vec(&stored).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        text.push(b'\n');
        let beside = self.dir.join(format!("{}.new", part.name));
        let mut file = File::create(&beside)?;
        file.write_all(&text)?;
        file.sync_all()?;
        fs::rename(&beside, self.dir.join(part.name))?;
        // the rename itself is on the disk only when the directory is
        File::open(&self.dir)?.sync_all()?;
        Ok(())
    }
}

impl State {
    /// Shows that every part can be read and that the directory can be
    /// written, by writing a small file there and taking it away again.
    pub fn usable(&self) -> Result<(), StateError> {
        for part in PARTS {
            self.read(part)?;
        }
        fs::create_dir_all(&self.dir)?;
        // one at a time: two at once would take away each other's file
        static PROBING: Mutex<()> = Mutex::new(());
        let _one = PROBING.lock().unwrap_or_else(PoisonError::into_inner);
        let probe = self.dir.join(".written");
        File::create(&probe)?.sync_all()?;
        fs::remove_file(&probe)?;
        Ok(())
    }
}

/// What was done to the saved state when a version first met it.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Arrival {
    /// The copy made before a newer version changed anything.
    pub copied_to: Option<PathBuf>,
    /// Parts rewritten in this version's format.
    pub upgraded: Vec<&'static str>,
    /// Going back: parts this version could not read, taken from the copy
    /// made before the upgrade. Changes made to them since are lost.
    pub taken_from_copy: Vec<&'static str>,
    /// Parts this version cannot read and has no copy of. They are left as
    /// they are.
    pub unreadable: Vec<&'static str>,
    /// After a rejected update: parts that were changed while the newer
    /// version was tried, now as they were before it. Those changes are
    /// lost.
    pub put_back: Vec<&'static str>,
}

/// The file that says which version last used the saved state. It is not
/// a part.
const LAST_VERSION: &str = "version";

impl State {
    fn copy_dir(&self, version: Version) -> PathBuf {
        self.dir.join(format!("before-{version}"))
    }

    /// Writes `text` to `name` in the state directory: beside, then renamed.
    fn put(&self, name: &str, text: &[u8]) -> io::Result<()> {
        let beside = self.dir.join(format!("{name}.new"));
        let mut file = File::create(&beside)?;
        file.write_all(text)?;
        file.sync_all()?;
        fs::rename(&beside, self.dir.join(name))?;
        File::open(&self.dir)?.sync_all()
    }

    /// Removes every copy but the one made for `keep`.
    fn drop_copies_except(&self, keep: Option<Version>) -> io::Result<()> {
        let keep = keep.map(|version| self.copy_dir(version));
        for entry in fs::read_dir(&self.dir)? {
            let path = entry?.path();
            let is_copy = path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("before-"));
            if is_copy && Some(&path) != keep.as_ref() {
                fs::remove_dir_all(&path)?;
            }
        }
        Ok(())
    }

    /// Called once when `running` starts, before anything else uses the
    /// saved state (`docs/boot-and-update.md` section 7).
    ///
    /// - The same version as last time: nothing, but a copy left over from
    ///   another version is removed.
    /// - A newer version: the whole saved state is first copied to
    ///   `before-<running>/`, then each part in an older format is rewritten
    ///   in this version's.
    /// - An older version, which the Owner went back to: a part it can read
    ///   is kept as it is, with every change since. One it cannot read is
    ///   taken from the copy the newer version made, and named.
    ///
    /// It can be stopped at any point and called again.
    pub fn arrive(&self, running: Version, parts: &[&Part]) -> Result<Arrival, StateError> {
        self.meet(running, parts, false)
    }

    /// The same, when the newer version that last used the saved state was
    /// tried and rejected: the whole saved state is put back from the copy
    /// made before that version changed anything, so the box is as it was
    /// before the update. A part that was not there then is taken away.
    /// With no copy to put back, the rule for going back applies.
    pub fn arrive_after_rejected(&self, running: Version, parts: &[&Part]) -> Result<Arrival, StateError> {
        self.meet(running, parts, true)
    }

    fn meet(&self, running: Version, parts: &[&Part], rejected: bool) -> Result<Arrival, StateError> {
        fs::create_dir_all(&self.dir)?;
        let mut arrival = Arrival::default();
        let last = match fs::read_to_string(self.dir.join(LAST_VERSION)) {
            Ok(text) => Some(
                text.trim()
                    .parse::<Version>()
                    .map_err(|_| StateError::Damaged("version"))?,
            ),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        };
        match last {
            Some(last) if last == running => {}
            // a new stick: there is nothing to copy or to upgrade from
            None => {}
            Some(last) if last < running => {
                let copy = self.copy_dir(running);
                // a copy that is already there was made by this same step,
                // stopped later on: it is the state before, and what is in
                // the directory now may be half upgraded
                if !copy.exists() {
                    self.drop_copies_except(None)?;
                    let making = self.dir.join("before.new");
                    let _ = fs::remove_dir_all(&making);
                    fs::create_dir(&making)?;
                    for part in parts {
                        match fs::copy(self.dir.join(part.name), making.join(part.name)) {
                            Ok(_) => File::open(making.join(part.name))?.sync_all()?,
                            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                            Err(e) => return Err(e.into()),
                        }
                    }
                    File::open(&making)?.sync_all()?;
                    fs::rename(&making, &copy)?;
                    File::open(&self.dir)?.sync_all()?;
                }
                arrival.copied_to = Some(copy);
                for part in parts {
                    let Some(stored) = self.stored(part)? else { continue };
                    if stored.format == part.writes {
                        continue;
                    }
                    if !part.reads.contains(&stored.format) {
                        arrival.unreadable.push(part.name);
                        continue;
                    }
                    self.write(part, (part.upgrade)(stored.format, stored.content))?;
                    arrival.upgraded.push(part.name);
                }
            }
            Some(last) => {
                let copy = self.copy_dir(last);
                let whole = rejected && copy.is_dir();
                for part in parts {
                    if whole {
                        if self.put_back(part.name, &copy)? {
                            arrival.put_back.push(part.name);
                        }
                        continue;
                    }
                    match self.read(part) {
                        Ok(_) => {}
                        Err(StateError::OtherFormat { .. }) => match fs::read(copy.join(part.name)) {
                            Ok(before) => {
                                self.put(part.name, &before)?;
                                arrival.taken_from_copy.push(part.name);
                            }
                            Err(e) if e.kind() == io::ErrorKind::NotFound => arrival.unreadable.push(part.name),
                            Err(e) => return Err(e.into()),
                        },
                        Err(other) => return Err(other),
                    }
                }
            }
        }
        if last != Some(running) {
            self.put(LAST_VERSION, format!("{running}\n").as_bytes())?;
        }
        // after an upgrade the copy stays, for going back; any other copy
        // belongs to a version this box is no longer on
        let keep = arrival.copied_to.is_some().then_some(running);
        let keep = keep.or((last == Some(running)).then_some(running));
        self.drop_copies_except(keep)?;
        Ok(arrival)
    }

    /// Going back from `running`, before it is done: the parts whose changes
    /// since the update would be lost, because the older version will take
    /// them from the copy made before `running` first used the saved state.
    ///
    /// They are the parts whose format is no longer the one in the copy. By
    /// the rule for whoever changes a format (`docs/boot-and-update.md`
    /// section 7), a new number is one an older version cannot read. A part
    /// first saved since the update is not in the copy and is not named:
    /// if the older version cannot read it, it leaves it alone and says so
    /// in its health verdict.
    pub fn lost_by_going_back(&self, running: Version, parts: &[&Part]) -> Result<Vec<&'static str>, StateError> {
        let copy = State::at(&self.copy_dir(running));
        let mut lost = Vec::new();
        for part in parts {
            let (Some(before), Some(now)) = (copy.stored(part)?, self.stored(part)?) else {
                continue;
            };
            if before.format != now.format {
                lost.push(part.name);
            }
        }
        Ok(lost)
    }

    /// Makes the file `name` what it is in `copy`, or takes it away if it
    /// is not there. Says whether that changed anything.
    fn put_back(&self, name: &str, copy: &Path) -> io::Result<bool> {
        let read = |path: PathBuf| match fs::read(path) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        };
        let before = read(copy.join(name))?;
        if before == read(self.dir.join(name))? {
            return Ok(false);
        }
        match before {
            Some(before) => self.put(name, &before)?,
            None => {
                fs::remove_file(self.dir.join(name))?;
                File::open(&self.dir)?.sync_all()?;
            }
        }
        Ok(true)
    }

    /// A part as it lies in its file, whatever its format: `None` if it has
    /// never been saved.
    fn stored(&self, part: &Part) -> Result<Option<Stored>, StateError> {
        match fs::read(self.dir.join(part.name)) {
            Ok(text) => serde_json::from_slice(&text)
                .map(Some)
                .map_err(|_| StateError::Damaged(part.name)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }
}

/// Whether a name can be a box's, and why not if it cannot.
pub fn check_name(name: &str) -> Result<(), String> {
    if !is_a_box_name(name) {
        return Err("a name is 1 to 63 of a to z, 0 to 9 and -, and does not begin or end with -".into());
    }
    if name == "pipeos" {
        return Err("every box answers to pipeos.local already, so this one needs a name of its own".into());
    }
    Ok(())
}

/// Whether `name` can be a box's name: 1 to 63 of a to z, 0 to 9 and `-`,
/// not beginning or ending with `-`. That is what a name on a network
/// may be.
pub fn is_a_box_name(name: &str) -> bool {
    (1..=63).contains(&name.len())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        && !name.starts_with('-')
        && !name.ends_with('-')
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("state-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn a_part_never_saved_is_none_and_a_saved_one_comes_back() {
        let dir = scratch("round");
        let state = State::at(&dir);
        assert!(state.read(&NAME).unwrap().is_none());
        state.write(&NAME, json!("front-desk")).unwrap();
        assert_eq!(state.read(&NAME).unwrap(), Some(json!("front-desk")));
        assert_eq!(
            fs::read(dir.join("name")).unwrap(),
            b"{\"format\":1,\"content\":\"front-desk\"}\n"
        );
        assert!(!dir.join("name.new").exists());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_write_that_stopped_before_the_rename_changes_nothing() {
        let dir = scratch("cut");
        let state = State::at(&dir);
        state.write(&NAME, json!("old")).unwrap();
        fs::write(dir.join("name.new"), b"{\"format\":1,\"cont").unwrap();
        assert_eq!(state.read(&NAME).unwrap(), Some(json!("old")));
        state.write(&NAME, json!("new")).unwrap();
        assert_eq!(state.read(&NAME).unwrap(), Some(json!("new")));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_part_in_a_format_this_version_cannot_read_is_left_as_it_is() {
        let dir = scratch("newer");
        fs::create_dir_all(&dir).unwrap();
        let newer = b"{\"format\":2,\"content\":{\"name\":\"x\"}}\n";
        fs::write(dir.join("name"), newer).unwrap();
        let state = State::at(&dir);
        assert!(matches!(
            state.read(&NAME),
            Err(StateError::OtherFormat {
                part: "name",
                format: 2
            })
        ));
        assert!(matches!(
            state.write(&NAME, json!("mine")),
            Err(StateError::OtherFormat { .. })
        ));
        assert_eq!(fs::read(dir.join("name")).unwrap(), newer);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn usable_means_every_part_reads_and_the_directory_takes_a_file() {
        let dir = scratch("usable");
        let state = State::at(&dir);
        state.usable().unwrap();
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0, "the probe was left behind");
        fs::write(dir.join("name"), b"noise").unwrap();
        assert!(matches!(state.usable(), Err(StateError::Damaged("name"))));
        fs::remove_dir_all(&dir).unwrap();
        fs::write(&dir, b"a file where the directory should be").unwrap();
        assert!(matches!(state.usable(), Err(StateError::Io(_))));
        fs::remove_file(dir).unwrap();
    }

    #[test]
    fn a_damaged_part_is_said_to_be_damaged_and_can_be_saved_again() {
        let dir = scratch("damaged");
        fs::create_dir_all(&dir).unwrap();
        let state = State::at(&dir);
        for bad in [
            &b"not json"[..],
            b"",
            b"{\"format\":1}",
            b"{\"format\":1,\"content\":1,\"more\":2}",
        ] {
            fs::write(dir.join("name"), bad).unwrap();
            assert!(matches!(state.read(&NAME), Err(StateError::Damaged("name"))));
        }
        state.write(&NAME, json!("again")).unwrap();
        assert_eq!(state.read(&NAME).unwrap(), Some(json!("again")));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn every_part_reads_the_format_it_writes_and_has_its_own_name() {
        for (place, part) in PARTS.iter().enumerate() {
            assert!(part.reads.contains(&part.writes), "{}", part.name);
            assert!(PARTS[..place].iter().all(|other| other.name != part.name));
        }
    }

    fn v(text: &str) -> Version {
        text.parse().unwrap()
    }

    /// The name as two versions know it: the older writes format 1 (a
    /// string); the newer writes format 2 (an object) and still reads 1.
    const OLDER: Part = NAME;
    const NEWER: Part = Part {
        name: "name",
        writes: 2,
        reads: 1..=2,
        upgrade: |_, content| json!({ "name": content }),
    };

    #[test]
    fn a_newer_version_copies_the_whole_state_before_it_changes_a_part() {
        let dir = scratch("upgrade");
        let state = State::at(&dir);
        assert_eq!(state.arrive(v("2027.03"), &[&OLDER]).unwrap(), Arrival::default());
        state.write(&OLDER, json!("desk")).unwrap();
        let as_it_was = fs::read(dir.join("name")).unwrap();

        let arrival = state.arrive(v("2027.04"), &[&NEWER]).unwrap();
        assert_eq!(arrival.copied_to, Some(dir.join("before-2027.04")));
        assert_eq!(arrival.upgraded, ["name"]);
        assert_eq!(fs::read(dir.join("before-2027.04/name")).unwrap(), as_it_was);
        assert_eq!(state.read(&NEWER).unwrap(), Some(json!({ "name": "desk" })));
        assert_eq!(fs::read_to_string(dir.join("version")).unwrap(), "2027.04\n");

        // the same version again: nothing, and the copy stays for going back
        assert_eq!(state.arrive(v("2027.04"), &[&NEWER]).unwrap(), Arrival::default());
        assert!(dir.join("before-2027.04/name").exists());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn going_back_keeps_what_the_old_version_reads_and_takes_the_rest_from_the_copy() {
        let dir = scratch("back");
        let state = State::at(&dir);
        // a second part whose format the update does not change
        const NOTE: Part = Part {
            name: "note",
            writes: 1,
            reads: 1..=1,
            upgrade: |_, content| content,
        };
        state.arrive(v("2027.03"), &[&OLDER, &NOTE]).unwrap();
        state.write(&OLDER, json!("desk")).unwrap();
        state.write(&NOTE, json!("before")).unwrap();
        state.arrive(v("2027.04"), &[&NEWER, &NOTE]).unwrap();
        // changes made on the new version, to both parts
        state.write(&NEWER, json!({ "name": "renamed" })).unwrap();
        state.write(&NOTE, json!("changed since")).unwrap();

        // what the owner is told before going back is what then happens
        let named = state.lost_by_going_back(v("2027.04"), &[&NEWER, &NOTE]).unwrap();
        assert_eq!(named, ["name"]);

        let arrival = state.arrive(v("2027.03"), &[&OLDER, &NOTE]).unwrap();
        assert_eq!(arrival.taken_from_copy, named);
        assert!(arrival.unreadable.is_empty());
        assert_eq!(state.read(&OLDER).unwrap(), Some(json!("desk")), "the copy's");
        assert_eq!(
            state.read(&NOTE).unwrap(),
            Some(json!("changed since")),
            "kept, with its change"
        );
        assert_eq!(fs::read_to_string(dir.join("version")).unwrap(), "2027.03\n");
        assert!(
            !dir.join("before-2027.04").exists(),
            "the copy outlived the version it was for"
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn going_back_loses_nothing_when_no_format_changed_or_there_is_no_copy() {
        let dir = scratch("nothing-lost");
        let state = State::at(&dir);
        assert!(state.lost_by_going_back(v("2027.04"), &[&OLDER]).unwrap().is_empty());
        state.arrive(v("2027.03"), &[&OLDER]).unwrap();
        state.write(&OLDER, json!("desk")).unwrap();
        state.arrive(v("2027.04"), &[&OLDER]).unwrap();
        state.write(&OLDER, json!("renamed")).unwrap();
        assert!(state.lost_by_going_back(v("2027.04"), &[&OLDER]).unwrap().is_empty());
        let arrival = state.arrive(v("2027.03"), &[&OLDER]).unwrap();
        assert!(arrival.taken_from_copy.is_empty());
        assert_eq!(state.read(&OLDER).unwrap(), Some(json!("renamed")));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn after_a_rejected_update_every_part_is_as_it_was_before_it() {
        let dir = scratch("rejected");
        let state = State::at(&dir);
        const NOTE: Part = Part {
            name: "note",
            writes: 1,
            reads: 1..=1,
            upgrade: |_, content| content,
        };
        const ADDED: Part = Part {
            name: "added",
            writes: 1,
            reads: 1..=1,
            upgrade: |_, content| content,
        };
        let parts: [&Part; 3] = [&OLDER, &NOTE, &ADDED];
        state.arrive(v("2027.03"), &parts).unwrap();
        state.write(&OLDER, json!("desk")).unwrap();
        state.write(&NOTE, json!("before")).unwrap();
        state.arrive(v("2027.04"), &[&NEWER, &NOTE, &ADDED]).unwrap();
        // while the new version was tried: one part it upgraded, one the
        // old version could still read, and one that was not there before
        state.write(&NOTE, json!("changed since")).unwrap();
        state.write(&ADDED, json!("new")).unwrap();

        let arrival = state.arrive_after_rejected(v("2027.03"), &parts).unwrap();
        assert_eq!(arrival.put_back, ["name", "note", "added"]);
        assert!(arrival.taken_from_copy.is_empty());
        assert_eq!(state.read(&OLDER).unwrap(), Some(json!("desk")));
        assert_eq!(state.read(&NOTE).unwrap(), Some(json!("before")));
        assert_eq!(state.read(&ADDED).unwrap(), None);
        assert_eq!(fs::read_to_string(dir.join("version")).unwrap(), "2027.03\n");
        assert!(!dir.join("before-2027.04").exists());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn after_a_rejected_update_with_no_copy_the_rule_for_going_back_applies() {
        let dir = scratch("rejected-no-copy");
        let state = State::at(&dir);
        state.arrive(v("2027.04"), &[&OLDER]).unwrap();
        state.write(&OLDER, json!("desk")).unwrap();
        let arrival = state.arrive_after_rejected(v("2027.03"), &[&OLDER]).unwrap();
        assert_eq!(arrival, Arrival::default());
        assert_eq!(state.read(&OLDER).unwrap(), Some(json!("desk")));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_upgrade_stopped_half_way_keeps_the_first_copy() {
        let dir = scratch("stopped");
        let state = State::at(&dir);
        state.arrive(v("2027.03"), &[&OLDER]).unwrap();
        state.write(&OLDER, json!("desk")).unwrap();
        let as_it_was = fs::read(dir.join("name")).unwrap();
        state.arrive(v("2027.04"), &[&NEWER]).unwrap();
        // as if the power went before the version file was written
        fs::write(dir.join("version"), "2027.03\n").unwrap();
        let arrival = state.arrive(v("2027.04"), &[&NEWER]).unwrap();
        assert!(arrival.upgraded.is_empty());
        assert_eq!(fs::read(dir.join("before-2027.04/name")).unwrap(), as_it_was);
        assert_eq!(state.read(&NEWER).unwrap(), Some(json!({ "name": "desk" })));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn going_back_with_no_copy_leaves_the_part_and_names_it() {
        let dir = scratch("no-copy");
        let state = State::at(&dir);
        state.arrive(v("2027.04"), &[&NEWER]).unwrap();
        state.write(&NEWER, json!({ "name": "desk" })).unwrap();
        let newer = fs::read(dir.join("name")).unwrap();
        let arrival = state.arrive(v("2027.03"), &[&OLDER]).unwrap();
        assert_eq!(arrival.unreadable, ["name"]);
        assert_eq!(fs::read(dir.join("name")).unwrap(), newer);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_second_update_replaces_the_first_copy() {
        let dir = scratch("second");
        let state = State::at(&dir);
        state.arrive(v("2027.03"), &[&OLDER]).unwrap();
        state.write(&OLDER, json!("desk")).unwrap();
        state.arrive(v("2027.04"), &[&OLDER]).unwrap();
        state.write(&OLDER, json!("later")).unwrap();
        state.arrive(v("2027.05"), &[&OLDER]).unwrap();
        assert!(!dir.join("before-2027.04").exists());
        let copy = fs::read_to_string(dir.join("before-2027.05/name")).unwrap();
        assert!(copy.contains("later"), "{copy}");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_box_name_is_a_name_a_network_takes() {
        for good in ["a", "front-desk", "box2", &"a".repeat(63)] {
            assert!(is_a_box_name(good), "{good}");
        }
        for bad in ["", "-a", "a-", "Front", "a b", "a.b", "a_b", "é", &"a".repeat(64)] {
            assert!(!is_a_box_name(bad), "{bad}");
        }
    }
}
