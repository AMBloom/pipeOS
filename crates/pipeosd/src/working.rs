//! The working set: files that change all the time, kept in memory and
//! written to the stick once an hour, so that the stick lasts (#520).
//!
//! What is in it may lose up to an hour in a power cut: logs, usage figures
//! and the history of jobs, and nothing else (`docs/core.md` section 8).
//! Each kind is one directory of plain files, in memory and on the stick.
//!
//! The rule that matters most: **a file on the stick is removed only if
//! this start read it, or wrote it, and it has been removed since.** A start
//! that could not read everything must never be taken for someone having
//! deleted the rest (the frozen version's defect #413).

use std::collections::BTreeSet;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

/// The kinds of file in it.
const KINDS: &[&str] = &["history", "logs", "usage"];

/// Is in the memory for as long as it is the memory this start filled.
const FILLED: &str = ".filled";

/// A history longer than this loses its older half.
const LONGEST: u64 = 256 * 1024;

/// The working set of one box.
#[derive(Debug)]
pub struct Working {
    memory: PathBuf,
    stick: PathBuf,
    /// Beside the memory and not in it, so that it can be written when the
    /// memory is full: the names in `known`, for a `pipeosd` that starts
    /// again while the box runs.
    list: PathBuf,
    /// The files whose copy on the stick is an older state of the one in
    /// memory. `None` until the memory has been filled.
    known: Mutex<Option<BTreeSet<String>>>,
}

impl Working {
    /// The working set kept in `memory` and written to `stick`.
    pub fn new(memory: &Path, stick: &Path) -> Self {
        Working {
            memory: memory.into(),
            stick: stick.into(),
            list: memory.with_extension("known"),
            known: Mutex::new(None),
        }
    }

    /// Fills the memory from the stick. The error names every file that
    /// could not be read; each is left on the stick as it is.
    pub fn fill(&self) -> Result<(), String> {
        let mut known = self.known.lock().unwrap_or_else(PoisonError::into_inner);
        self.fill_once(&mut known)
    }

    fn fill_once(&self, known: &mut Option<BTreeSet<String>>) -> Result<(), String> {
        if known.is_some() {
            return Ok(());
        }
        for kind in KINDS {
            for side in [&self.memory, &self.stick] {
                let dir = side.join(kind);
                let mut make = DirBuilder::new();
                make.recursive(true).mode(0o700);
                make.create(&dir)
                    .map_err(|e| format!("{} cannot be made: {e}", dir.display()))?;
            }
        }
        // filled before, by a pipeosd that has ended: the memory is newer
        if self.memory.join(FILLED).exists()
            && let Ok(list) = fs::read_to_string(&self.list)
        {
            *known = Some(list.lines().map(Into::into).collect());
            return Ok(());
        }
        let mut read = BTreeSet::new();
        let mut failed = Vec::new();
        for name in files(&self.stick)? {
            let here = self.memory.join(&name);
            if here.exists() {
                continue;
            }
            match copy(&self.stick.join(&name), &here) {
                Ok(()) => {
                    read.insert(name);
                }
                Err(e) => {
                    let _ = fs::remove_file(&here);
                    failed.push(format!("{name}: {e}"));
                }
            }
        }
        File::create(self.memory.join(FILLED)).map_err(|e| format!("the memory cannot be used: {e}"))?;
        self.remember(&read);
        *known = Some(read);
        report("not read from the stick, and left there as they are", failed)
    }

    /// Writes what has changed to the stick. One file that cannot be
    /// written does not stop the others.
    pub fn write_out(&self) -> Result<(), String> {
        let mut guard = self.known.lock().unwrap_or_else(PoisonError::into_inner);
        let mut failed = Vec::new();
        if let Err(why) = self.fill_once(&mut guard) {
            failed.push(why);
        }
        let Some(known) = guard.as_mut() else {
            return report("the working set was not written to the stick", failed);
        };
        if !self.memory.join(FILLED).exists() {
            return Err("the working set's memory was emptied: nothing on the stick was changed".into());
        }
        let here = files(&self.memory)?;
        for name in &here {
            match self.write_one(name, known.contains(name)) {
                Ok(()) => {
                    known.insert(name.clone());
                }
                Err(e) => failed.push(format!("{name}: {e}")),
            }
        }
        let removed: Vec<String> = known.difference(&here).cloned().collect();
        for name in removed {
            match fs::remove_file(self.stick.join(&name)) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => failed.push(format!("{name}: {e}")),
                _ => {
                    known.remove(&name);
                }
            }
        }
        for kind in KINDS {
            if let Err(e) = File::open(self.stick.join(kind)).and_then(|dir| dir.sync_all()) {
                failed.push(format!("{kind}: {e}"));
            }
        }
        self.remember(known);
        report("not written to the stick", failed)
    }

    fn write_one(&self, name: &str, known: bool) -> io::Result<()> {
        let (from, to) = (self.memory.join(name), self.stick.join(name));
        if let Ok(there) = fs::metadata(&to) {
            let here = fs::metadata(&from)?;
            if known && there.len() == here.len() && there.modified()? == here.modified()? {
                return Ok(());
            }
            if !known {
                // it was never read: kept beside the new one
                let aside = (1..)
                    .map(|n| self.stick.join(format!("{name}.unread-{n}")))
                    .find(|path| !path.exists());
                fs::rename(&to, aside.unwrap_or_default())?;
            }
        }
        // a name beginning with a dot is not one of the files
        let beside = to.with_file_name(".writing");
        copy(&from, &beside)?;
        fs::rename(&beside, &to)
    }

    fn remember(&self, known: &BTreeSet<String>) {
        let text: String = known.iter().flat_map(|name| [name, "\n"]).collect();
        if let Err(e) = fs::write(&self.list, text) {
            eprintln!("pipeosd: working set: {} cannot be written: {e}", self.list.display());
        }
    }

    /// The last lines of a job's history, the latest first.
    pub fn last_of_history(&self, job: &str, most: usize) -> Vec<String> {
        let mut known = self.known.lock().unwrap_or_else(PoisonError::into_inner);
        let _ = self.fill_once(&mut known);
        let text = fs::read_to_string(self.memory.join("history").join(job)).unwrap_or_default();
        text.lines().rev().take(most).map(Into::into).collect()
    }

    /// Forgets a job's history: from the stick too, when it is next written.
    pub fn forget_history(&self, job: &str) {
        let mut known = self.known.lock().unwrap_or_else(PoisonError::into_inner);
        let _ = self.fill_once(&mut known);
        let _ = fs::remove_file(self.memory.join("history").join(job));
    }

    /// Adds a line to a job's history, in memory.
    pub fn add_to_history(&self, job: &str, line: &str) -> Result<(), String> {
        let mut known = self.known.lock().unwrap_or_else(PoisonError::into_inner);
        if let Err(why) = self.fill_once(&mut known) {
            eprintln!("pipeosd: working set: {why}");
        }
        let path = self.memory.join("history").join(job);
        let add = || {
            if fs::metadata(&path).is_ok_and(|found| found.len() > LONGEST) {
                let text = fs::read_to_string(&path)?;
                let newer = text.lines().skip(text.lines().count() / 2);
                fs::write(&path, newer.flat_map(|line| [line, "\n"]).collect::<String>())?;
            }
            let mut file = OpenOptions::new().append(true).create(true).mode(0o600).open(&path)?;
            writeln!(file, "{line}")
        };
        add().map_err(|e| format!("the history of {job} was not kept: {e}"))
    }
}

/// The plain files in every kind's directory, as `kind/name`.
fn files(side: &Path) -> Result<BTreeSet<String>, String> {
    let mut found = BTreeSet::new();
    for kind in KINDS {
        let dir = side.join(kind);
        let failed = |e: io::Error| format!("{} cannot be listed: {e}", dir.display());
        for entry in fs::read_dir(&dir).map_err(failed)? {
            let entry = entry.map_err(failed)?;
            let plain = entry.file_type().map_err(failed)?.is_file();
            if let Some(name) = entry.file_name().to_str()
                && plain
                && !name.starts_with('.')
                && !name.contains('\n')
            {
                found.insert(format!("{kind}/{name}"));
            }
        }
    }
    Ok(found)
}

/// Copies a file with the time it was changed, which is how a file that has
/// not changed since is known. It is whole on the disk when this returns.
fn copy(from: &Path, to: &Path) -> io::Result<()> {
    let mut source = File::open(from)?;
    // asked first: a line added while it is copied then counts as a change
    let changed = source.metadata()?.modified()?;
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(to)?;
    io::copy(&mut source, &mut file)?;
    file.set_modified(changed)?;
    file.sync_all()
}

fn report(what: &str, failed: Vec<String>) -> Result<(), String> {
    if failed.is_empty() {
        Ok(())
    } else {
        Err(format!("{what}: {}", failed.join("; ")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn place(name: &str) -> (PathBuf, Working) {
        let dir = std::env::temp_dir().join(format!("working-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("stick/history")).unwrap();
        fs::write(dir.join("stick/history/old"), "1\n").unwrap();
        let working = Working::new(&dir.join("memory"), &dir.join("stick"));
        (dir, working)
    }

    #[test]
    fn what_is_added_and_removed_in_memory_reaches_the_stick_when_written_out() {
        let (dir, working) = place("both");
        working.fill().unwrap();
        working.add_to_history("new", "2").unwrap();
        fs::remove_file(dir.join("memory/history/old")).unwrap();
        assert!(!dir.join("stick/history/new").exists());
        working.write_out().unwrap();
        assert_eq!(fs::read_to_string(dir.join("stick/history/new")).unwrap(), "2\n");
        assert!(!dir.join("stick/history/old").exists());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_memory_that_was_emptied_removes_nothing_from_the_stick() {
        let (dir, working) = place("emptied");
        working.fill().unwrap();
        fs::remove_dir_all(dir.join("memory")).unwrap();
        fs::create_dir_all(dir.join("memory/history")).unwrap();
        assert!(working.write_out().is_err());
        assert!(dir.join("stick/history/old").exists());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_pipeosd_that_starts_again_keeps_the_newer_lines_in_memory() {
        let (dir, working) = place("again");
        working.fill().unwrap();
        working.add_to_history("old", "2").unwrap();
        let again = Working::new(&dir.join("memory"), &dir.join("stick"));
        again.write_out().unwrap();
        assert_eq!(fs::read_to_string(dir.join("stick/history/old")).unwrap(), "1\n2\n");
        assert_eq!(files(&dir.join("stick")).unwrap().len(), 1);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_long_history_loses_its_older_half() {
        let (dir, working) = place("long");
        working.fill().unwrap();
        let path = dir.join("memory/history/old");
        fs::write(&path, "older\n".repeat(50_000) + &"newer\n".repeat(50_000)).unwrap();
        working.add_to_history("old", "last").unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("newer\n") && text.ends_with("newer\nlast\n"));
        fs::remove_dir_all(dir).unwrap();
    }
}
