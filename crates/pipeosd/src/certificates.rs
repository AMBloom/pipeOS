//! What the dashboard proves to a browser that it is this box with
//! (`docs/cluster.md` section 8).
//!
//! Each name has an authority of its own, made once and kept, and a
//! certificate, made again every year. The authorities' keys stay here: the
//! dashboard is given the certificates and their keys, and no more.

use std::collections::BTreeMap;
use std::sync::{Mutex, PoisonError};

use crypto::certificate::{self, Made};
use door::{Certificate, Secret, SharedAuthority};
use serde::{Deserialize, Serialize};

use crate::clock::{self, Seconds};
use crate::state::{CERTIFICATES, NAME, State};

/// The address people remember, which every box starts with.
pub const SHARED: &str = "pipeos.local";

/// How old a certificate may be before another is made. It lasts over twice
/// as long.
const MAKE_AGAIN: Seconds = 365 * 24 * 60 * 60;

/// How old an authority may be: it lasts ten years, and the certificates it
/// signs over two.
const AUTHORITY_AGAIN: Seconds = 7 * 365 * 24 * 60 * 60;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Kept {
    authority: String,
    authority_key: String,
    certificate: String,
    key: String,
    /// When the certificate was made.
    made: Seconds,
    /// When the authority was made, or came here from another box: how old
    /// it is, is judged by this box's clock alone.
    authority_made: Seconds,
    /// How many authorities for this name came before.
    #[serde(default)]
    number: u64,
}

/// One at a time, so that two askers never make two authorities.
static MAKING: Mutex<()> = Mutex::new(());

/// The certificates for the names this box has, made now if they are not
/// there or too old.
pub fn all(state: &State) -> Result<Vec<Certificate>, String> {
    let _one = MAKING.lock().unwrap_or_else(PoisonError::into_inner);
    // a clock that is far behind would make one that has run out already
    let now = clock::now().max(clock::built());
    let mut kept = read(state)?;
    let own = state.read(&NAME).map_err(|e| e.to_string())?;
    let own = own
        .as_ref()
        .and_then(serde_json::Value::as_str)
        .map(|name| format!("{name}.local"));
    let mut names = vec![SHARED.to_string()];
    names.extend(own.filter(|name| name != SHARED));

    let mut changed = false;
    for name in &names {
        // one from the future was made while the clock was wrong
        let since = |made: Seconds| now.checked_sub(made);
        let good = |kept: &&Kept| since(kept.authority_made).is_some_and(|age| age < AUTHORITY_AGAIN);
        let before = kept.get(name).filter(good);
        if !before.is_some_and(|kept| since(kept.made).is_some_and(|age| age < MAKE_AGAIN)) {
            let mut new = make(name, before, now).map_err(|e| e.to_string())?;
            if let (None, Some(old)) = (before, kept.get(name)) {
                // the other boxes take this one, since it is later
                new.number = old.number.saturating_add(1);
            }
            kept.insert(name.clone(), new);
            changed = true;
        }
    }
    // an authority for a name the box no longer has signs nothing again
    let before = kept.len();
    kept.retain(|name, _| names.contains(name));
    if changed || kept.len() != before {
        write(state, &kept)?;
    }
    let shown = names.into_iter().filter_map(|name| {
        let kept = kept.get(&name)?;
        Some(Certificate {
            certificate: format!("{}{}", kept.certificate, kept.authority),
            key: Secret::new(kept.key.clone()),
            name,
        })
    });
    Ok(shown.collect())
}

fn read(state: &State) -> Result<BTreeMap<String, Kept>, String> {
    match state.read(&CERTIFICATES).map_err(|e| e.to_string())? {
        None => Ok(BTreeMap::new()),
        Some(content) => serde_json::from_value(content).map_err(|_| "the saved certificates are damaged".into()),
    }
}

fn write(state: &State, kept: &BTreeMap<String, Kept>) -> Result<(), String> {
    let content = serde_json::to_value(kept).map_err(|e| e.to_string())?;
    state.write(&CERTIFICATES, content).map_err(|e| e.to_string())
}

/// The authority for the shared address, as it is handed to another box.
pub fn shared(state: &State) -> Result<SharedAuthority, String> {
    all(state)?;
    let kept = read(state)?;
    let kept = kept.get(SHARED).ok_or("there is no authority for pipeos.local")?;
    Ok(SharedAuthority {
        number: kept.number,
        certificate: kept.authority.clone(),
        key: Secret::new(kept.authority_key.clone()),
    })
}

/// How far the number of an authority may be ahead of this box's: it goes up
/// by one with each removal. One far ahead was made so that nothing later
/// could replace it.
const AHEAD: u64 = 1000;

/// Takes the authority another member has. Two members may each have made
/// one at the same moment: then both keep the one whose certificate is first
/// as text, so that all come to the same. `whatever` takes it regardless, for
/// a box that joins.
pub fn take(state: &State, theirs: SharedAuthority, whatever: bool) -> Result<(), String> {
    let made = Made {
        certificate: theirs.certificate.clone(),
        key: theirs.key.text().into(),
    };
    // every browser is sent it, and people are asked to trust it
    if !certificate::is_authority(&made, SHARED) {
        return Err("that is not an authority for pipeos.local".into());
    }
    let _one = MAKING.lock().unwrap_or_else(PoisonError::into_inner);
    let mut kept = read(state)?;
    let later = kept.get(SHARED).is_none_or(|mine| {
        theirs.number > mine.number || theirs.number == mine.number && theirs.certificate < mine.authority
    });
    if !whatever
        && kept
            .get(SHARED)
            .is_some_and(|mine| theirs.number > mine.number.saturating_add(AHEAD))
    {
        return Err("that authority cannot be right".into());
    }
    if later || whatever {
        replace(&mut kept, theirs)?;
        write(state, &kept)?;
    }
    Ok(())
}

/// Makes a new authority for the shared address, after the one there was.
pub fn renew(state: &State) -> Result<(), String> {
    let _one = MAKING.lock().unwrap_or_else(PoisonError::into_inner);
    let mut kept = read(state)?;
    let now = clock::now().max(clock::built());
    let made = certificate::authority(SHARED, now).map_err(|e| e.to_string())?;
    let new = SharedAuthority {
        number: kept.get(SHARED).map_or(0, |kept| kept.number.saturating_add(1)),
        certificate: made.certificate,
        key: Secret::new(made.key),
    };
    replace(&mut kept, new)?;
    write(state, &kept)
}

fn replace(kept: &mut BTreeMap<String, Kept>, new: SharedAuthority) -> Result<(), String> {
    let now = clock::now().max(clock::built());
    let before = Kept {
        authority: new.certificate,
        authority_key: new.key.text().into(),
        certificate: String::new(),
        key: String::new(),
        made: 0,
        authority_made: now,
        number: new.number,
    };
    kept.insert(
        SHARED.into(),
        make(SHARED, Some(&before), now).map_err(|e| e.to_string())?,
    );
    Ok(())
}

fn make(name: &str, before: Option<&Kept>, now: Seconds) -> Result<Kept, crypto::Failed> {
    let authority = match before {
        Some(kept) => Made {
            certificate: kept.authority.clone(),
            key: kept.authority_key.clone(),
        },
        None => certificate::authority(name, now)?,
    };
    let made = certificate::signed_by(&authority, name, now)?;
    Ok(Kept {
        authority: authority.certificate,
        authority_key: authority.key,
        certificate: made.certificate,
        key: made.key,
        made: now,
        authority_made: before.map_or(now, |kept| kept.authority_made),
        number: before.map_or(0, |kept| kept.number),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_keeps_its_certificate_and_a_new_name_gets_its_own() {
        let dir = std::env::temp_dir().join(format!("certificates-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let state = State::at(&dir);
        let unnamed = all(&state).unwrap();
        assert_eq!(unnamed.len(), 1);
        state.write(&NAME, "desk".into()).unwrap();
        let named = all(&state).unwrap();
        assert_eq!(named[0], unnamed[0], "a browser that accepted it sees the same one");
        assert_eq!(named[1].name, "desk.local");
        assert_eq!(all(&state).unwrap(), named);
    }
}
