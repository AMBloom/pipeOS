//! The box's accounts, and the recovery code (#391).
//!
//! They are kept here, with root, and not by the dashboard: the program that
//! strangers reach asks whether a password is right and is told yes or no.
//! It holds what could be guessed at only for the moment in which an Owner
//! copies an account to another box of the cluster, and has to ask for it by
//! name each time.
//!
//! An unclaimed box has no account. The first one made is its Owner, and with
//! it comes the recovery code, which is shown that once.

use std::collections::{BTreeMap, BTreeSet};
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use crypto::password;
use door::{Account, AccountCopy, Role, Secret};
use serde::{Deserialize, Serialize};

use crate::clock;
use crate::state::{ACCOUNTS, State};

/// The shortest password, in characters.
const SHORTEST: usize = 12;

/// The longest password and the longest name, in bytes.
const LONGEST: usize = 256;

/// A first Owner and one other, so that the box does not depend on one person.
const OWNERS: usize = 2;

/// More than an office needs on one box, and few enough to read at each ask.
const MOST: usize = 100;

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    accounts: Vec<Kept>,
    /// The recovery code, kept as a password is.
    recovery: String,
    /// Each time the code was used, in seconds since 1970.
    recovered: Vec<u64>,
    /// Whether an Owner said that they have the code on paper.
    code_kept: bool,
    /// How many changes there have been to any account.
    changes: u64,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Kept {
    name: String,
    role: Role,
    password: String,
    /// The number of the last change to this account.
    change: u64,
    /// The id of the box it was copied from, if it was not made here.
    #[serde(default)]
    from: Option<String>,
    /// The ids of the boxes it was copied to from here.
    #[serde(default)]
    copied_to: Vec<String>,
}

impl Kept {
    fn shown(&self) -> Account {
        Account {
            name: self.name.clone(),
            role: self.role,
            change: self.change,
            from: self.from.clone(),
            copied_to: self.copied_to.clone(),
        }
    }
}

impl Saved {
    /// One name is one person, however it is typed.
    fn find(&mut self, name: &str) -> Result<&mut Kept, String> {
        let name = name.trim().to_lowercase();
        self.accounts
            .iter_mut()
            .find(|kept| kept.name.to_lowercase() == name)
            .ok_or_else(|| "there is no account with that name".into())
    }

    /// Writes down that an account changed: whoever is signed in to it is
    /// not any more.
    fn changed(&mut self, name: &str) -> Result<(), String> {
        self.changes += 1;
        let number = self.changes;
        self.find(name)?.change = number;
        Ok(())
    }

    fn owners(&self) -> usize {
        self.accounts.iter().filter(|kept| kept.role == Role::Owner).count()
    }

    fn room_for(&self, role: Role) -> Result<(), String> {
        if role == Role::Owner && self.owners() >= OWNERS {
            return Err("a box has two Owners at most: the first, and one other".into());
        }
        Ok(())
    }
}

/// The accounts of the box whose saved state this is.
#[derive(Debug)]
pub struct Accounts(State);

/// One change at a time: each reads all of it and writes all of it.
static CHANGING: Mutex<()> = Mutex::new(());

/// One password at a time, so that guesses from many places take up one
/// processor and no more.
static CHECKING: Mutex<()> = Mutex::new(());

fn is(kept: &str, given: &str) -> bool {
    let _one = CHECKING.lock().unwrap_or_else(PoisonError::into_inner);
    password::matches(kept, given)
}

/// How many wrong passwords in a row one address may give for a name
/// before its next try has to wait.
const FREE: u32 = 5;

/// The longest wait for one address at one name.
const LONGEST_WAIT: Duration = Duration::from_secs(60);

/// How many wrong passwords in a row a name may have from everywhere before
/// every try at it waits, and for how long: a short time and never more.
/// With a long wait here, whoever goes on guessing at a name would keep its
/// person out.
const FREE_FOR_A_NAME: u32 = 100;
const WAIT_FOR_A_NAME: Duration = Duration::from_secs(2);

/// How many counts are remembered. When there are more, the one whose wait
/// ended longest ago is forgotten.
const MOST_GUESSED: usize = 1024;

/// Whose wrong passwords are counted: the state they are for, the name as
/// it is looked up, and the address they came from, or nothing for the name
/// whatever the address.
type Guessed = (PathBuf, String, Option<String>);

/// The wrong passwords in a row, and until when the next try waits.
///
/// They are counted for an address at a name: 2 seconds after the sixth,
/// twice that after each more, up to [`LONGEST_WAIT`]. Somebody guessing at
/// a name does not slow its person down, who is at another address. For the
/// name alone there is a short wait after many more, for guesses that come
/// from many addresses. A name nobody has counts like any other, so that a
/// wait does not say which names there are. All of it is in memory: a
/// restart of this program, which needs root, forgets it.
#[derive(Debug, Default)]
struct Guesses {
    wrong: BTreeMap<Guessed, (u32, Instant)>,
    /// The addresses whose password for a name is being looked at now: a
    /// second one at the same time is not, or several would pass before the
    /// first is counted.
    looking: BTreeSet<Guessed>,
}

static GUESSES: Mutex<Guesses> = Mutex::new(Guesses {
    wrong: BTreeMap::new(),
    looking: BTreeSet::new(),
});

impl Guesses {
    fn wait(&self, whose: &Guessed, now: Instant) -> Option<Duration> {
        let (_, until) = self.wrong.get(whose)?;
        Some(until.saturating_duration_since(now)).filter(|left| !left.is_zero())
    }

    /// Whether a password from this address for this name is looked at now,
    /// or how long it still has to wait: no time, when it is only that
    /// another from there is being looked at.
    fn begin(&mut self, from: &Guessed, name: &Guessed, now: Instant) -> Result<(), Duration> {
        if self.looking.contains(from) {
            return Err(Duration::ZERO);
        }
        match self.wait(from, now).or_else(|| self.wait(name, now)) {
            Some(left) => Err(left),
            None => {
                self.looking.insert(from.clone());
                Ok(())
            }
        }
    }

    /// It was looked at. `right` is nothing when that could not be said.
    fn end(&mut self, from: Guessed, name: Guessed, right: Option<bool>, now: Instant) {
        self.looking.remove(&from);
        match right {
            Some(true) => {
                self.wrong.remove(&from);
                self.wrong.remove(&name);
            }
            Some(false) => {
                self.count(from, FREE, LONGEST_WAIT, now);
                self.count(name, FREE_FOR_A_NAME, WAIT_FOR_A_NAME, now);
            }
            None => {}
        }
    }

    fn count(&mut self, whose: Guessed, free: u32, longest: Duration, now: Instant) {
        // When one is forgotten to make room, the new one begins with its
        // free tries used up: or filling the room with made-up names would
        // give every name its free tries back.
        let mut begins = 0;
        if self.wrong.len() >= MOST_GUESSED
            && !self.wrong.contains_key(&whose)
            && let Some(oldest) = self
                .wrong
                .iter()
                .min_by_key(|(_, (_, until))| *until)
                .map(|(whose, _)| whose.clone())
        {
            self.wrong.remove(&oldest);
            begins = free;
        }
        let (wrong, until) = self.wrong.entry(whose).or_insert((begins, now));
        *wrong += 1;
        let wait = match wrong.saturating_sub(free) {
            0 => Duration::ZERO,
            more => Duration::from_secs(1 << more.min(6)).min(longest),
        };
        *until = now + wait;
    }

    /// The name has a new password: whoever was made to wait at it is not.
    fn forget(&mut self, place: &Path, name: &str) {
        self.wrong.retain(|(at, whose, _), _| at != place || whose != name);
    }
}

fn guesses() -> std::sync::MutexGuard<'static, Guesses> {
    GUESSES.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A name as [`Saved::find`] looks it up, and no longer than a name can be.
fn as_looked_up(name: &str) -> String {
    name.trim().to_lowercase().chars().take(LONGEST).collect()
}

/// Everything that is said about accounts: who has one, each time the
/// recovery code was used, and whether somebody has the code on paper.
pub type Listed = (Vec<Account>, Vec<u64>, bool);

impl Accounts {
    /// The caller has made sure that the saved state is there to be read: a
    /// box that lost sight of its accounts must not look like an unclaimed one.
    pub fn of(state: State) -> Self {
        Accounts(state)
    }

    fn read(&self) -> Result<Saved, String> {
        match self.0.read(&ACCOUNTS).map_err(|e| e.to_string())? {
            None => Ok(Saved::default()),
            Some(content) => serde_json::from_value(content).map_err(|_| "the saved accounts are damaged".into()),
        }
    }

    fn change<T>(&self, change: impl FnOnce(&mut Saved) -> Result<T, String>) -> Result<T, String> {
        let _one = CHANGING.lock().unwrap_or_else(PoisonError::into_inner);
        let mut saved = self.read()?;
        let done = change(&mut saved)?;
        let content = serde_json::to_value(&saved).map_err(|e| e.to_string())?;
        self.0.write(&ACCOUNTS, content).map_err(|e| e.to_string())?;
        Ok(done)
    }

    pub fn list(&self) -> Result<Listed, String> {
        let saved = self.read()?;
        let accounts = saved.accounts.iter().map(Kept::shown).collect();
        Ok((accounts, saved.recovered, saved.code_kept))
    }

    /// Makes the first account on an unclaimed box, its Owner's. Returns the
    /// recovery code.
    pub fn first_owner(&self, name: &str, password: &Secret) -> Result<Secret, String> {
        let account = new_account(name, Role::Owner, password)?;
        self.change(|saved| {
            if !saved.accounts.is_empty() {
                return Err("this box has an Owner already".into());
            }
            let name = account.name.clone();
            saved.accounts.push(account);
            saved.changed(&name)?;
            new_code(saved)
        })
    }

    /// The account a name and a password belong to. A wrong name and a wrong
    /// password get the same answer, and it takes as long.
    ///
    /// An address that has given many wrong passwords for a name waits
    /// before its next is looked at ([`Guesses`]); a try in that time is
    /// not looked at at all. `from` is the address of whoever typed it.
    pub fn sign_in(&self, name: &str, password: &Secret, from: Option<IpAddr>) -> Result<Account, String> {
        let whose = |from| (self.0.place().to_path_buf(), as_looked_up(name), from);
        // without an address, all who have none count as one
        let (from, name_alone) = (
            whose(Some(from.map_or_else(String::new, |from| from.to_string()))),
            whose(None),
        );
        if let Err(left) = guesses().begin(&from, &name_alone, Instant::now()) {
            if left.is_zero() {
                return Err("a password from here is being looked at: try again in a moment".into());
            }
            return Err(format!(
                "that name has had many wrong passwords: try again in {} seconds",
                left.as_secs() + 1
            ));
        }
        let found = self.name_and_password(name, password);
        let right = found.as_ref().ok().map(Option::is_some);
        guesses().end(from, name_alone, right, Instant::now());
        found?.ok_or_else(|| "that name and password do not belong together".into())
    }

    fn name_and_password(&self, name: &str, password: &Secret) -> Result<Option<Account>, String> {
        let mut saved = self.read()?;
        let nobody = saved.recovery.clone();
        let (kept, account) = match saved.find(name) {
            Ok(kept) => (kept.password.clone(), Some(kept.shown())),
            Err(_) => (nobody, None),
        };
        let right = is(&kept, password.text());
        // checking takes a while: if the account was changed meanwhile, it is
        // the new password that counts
        let account = match self.read()?.find(name) {
            Ok(now) if now.password == kept => account,
            _ => None,
        };
        Ok(account.filter(|_| right))
    }

    /// Gives an Owner a new password, for the recovery code. It is written
    /// down that it was used.
    pub fn recover(&self, code: &Secret, name: &str, password: &Secret) -> Result<(), String> {
        if !is(&self.read()?.recovery, &as_made(code.text())) {
            return Err("that is not this box's recovery code".into());
        }
        let kept = kept_password(password)?;
        self.change(|saved| {
            let account = saved.find(name)?;
            if account.role != Role::Owner {
                return Err("the recovery code is for an Owner's account".into());
            }
            account.password = kept;
            saved.recovered.push(clock::now());
            saved.changed(name)
        })?;
        guesses().forget(self.0.place(), &as_looked_up(name));
        Ok(())
    }

    /// Makes a new recovery code. The old one is worth nothing from then on.
    pub fn new_recovery_code(&self) -> Result<Secret, String> {
        self.change(|saved| {
            if saved.accounts.is_empty() {
                return Err("this box has no Owner yet".into());
            }
            new_code(saved)
        })
    }

    /// An Owner has the code on paper.
    pub fn code_is_kept(&self) -> Result<(), String> {
        self.change(|saved| {
            saved.code_kept = true;
            Ok(())
        })
    }

    pub fn add(&self, name: &str, role: Role, password: &Secret) -> Result<(), String> {
        let account = new_account(name, role, password)?;
        self.change(|saved| {
            if saved.accounts.is_empty() {
                return Err("this box has no Owner yet".into());
            }
            if saved.find(&account.name).is_ok() {
                return Err("there is an account with that name already".into());
            }
            if saved.accounts.len() >= MOST {
                return Err(format!("a box has {MOST} accounts at most"));
            }
            saved.room_for(role)?;
            let name = account.name.clone();
            saved.accounts.push(account);
            saved.changed(&name)
        })
    }

    pub fn set_role(&self, name: &str, role: Role) -> Result<(), String> {
        self.change(|saved| {
            let was = saved.find(name)?.role;
            if was != role {
                saved.room_for(role)?;
            }
            saved.find(name)?.role = role;
            saved.changed(name)?;
            an_owner_is_left(saved)
        })
    }

    pub fn set_password(&self, name: &str, password: &Secret) -> Result<(), String> {
        let kept = kept_password(password)?;
        self.change(|saved| {
            saved.find(name)?.password = kept;
            saved.changed(name)
        })?;
        guesses().forget(self.0.place(), &as_looked_up(name));
        Ok(())
    }

    /// An account as another box is to have it.
    pub fn copy_of(&self, name: &str) -> Result<AccountCopy, String> {
        let mut saved = self.read()?;
        let kept = saved.find(name)?;
        Ok(AccountCopy {
            name: kept.name.clone(),
            role: kept.role,
            password: Secret::new(kept.password.clone()),
        })
    }

    /// Writes down which boxes an account was copied to.
    pub fn set_copies(&self, name: &str, to: &[String]) -> Result<(), String> {
        self.change(|saved| {
            saved.find(name)?.copied_to = to.to_vec();
            Ok(())
        })
    }

    /// Takes an account that an Owner copied from the member `from`. One
    /// that was made here keeps its password and its role: another box does
    /// not change what this box's own Owner set up.
    pub fn take(&self, from: &str, copy: &AccountCopy) -> Result<(), String> {
        let name = copy.name.trim();
        if name.is_empty() || name.len() > LONGEST || name.chars().any(char::is_control) {
            return Err("an account needs a name".into());
        }
        if !password::is_kept(copy.password.text()) {
            return Err("that is not a password as a box keeps it".into());
        }
        self.change(|saved| {
            match saved.find(name) {
                Ok(here) if here.from.is_none() => {
                    return Err("there is an account with that name on this box already, made here".into());
                }
                Ok(here) if here.from.as_deref() != Some(from) => {
                    // or a box that somebody got hold of could make itself
                    // the Owner that stays when it is removed
                    return Err("that account was copied here from another box, and is changed from there".into());
                }
                Ok(here) => {
                    let was = here.role;
                    if was != copy.role {
                        saved.room_for(copy.role)?;
                    }
                    let here = saved.find(name)?;
                    (here.role, here.password, here.from) = (copy.role, copy.password.text().into(), Some(from.into()));
                }
                Err(_) => {
                    if saved.accounts.len() >= MOST {
                        return Err(format!("a box has {MOST} accounts at most"));
                    }
                    saved.room_for(copy.role)?;
                    saved.accounts.push(Kept {
                        name: name.into(),
                        role: copy.role,
                        password: copy.password.text().into(),
                        change: 0,
                        from: Some(from.into()),
                        copied_to: Vec::new(),
                    });
                }
            }
            saved.changed(name)?;
            // also on a box that had nobody: people who can sign in, and no
            // Owner among them, is a box that nobody can look after
            if saved.owners() == 0 {
                return Err("this box would have no Owner: copy an Owner to it first".into());
            }
            Ok(())
        })
    }

    /// Takes away an account that the box `from` copied here, but not the
    /// last Owner.
    pub fn drop_copied(&self, from: &str, name: &str) -> Result<(), String> {
        self.change(|saved| {
            let Ok(here) = saved.find(name) else {
                return Ok(());
            };
            if here.from.is_none() {
                return Err("that account was made on this box, and is removed there".into());
            }
            if here.from.as_deref() != Some(from) {
                return Err("that account was copied here from another box, and is taken away from there".into());
            }
            let name = here.name.clone();
            saved.accounts.retain(|kept| kept.name != name);
            // the last Owner stays: the box has jobs and files by now
            an_owner_is_left(saved)
        })
    }

    /// For a box that was taken out of its cluster: the accounts that were
    /// copied to it go, but not its Owners if it has no other. Whoever stays
    /// is the box's own from then on: it is not open to the first to come.
    pub fn forget_copied(&self) -> Result<(), String> {
        self.change(|saved| {
            forget(saved, |_| true);
            for kept in &mut saved.accounts {
                (kept.from, kept.copied_to) = (None, Vec::new());
            }
            Ok(())
        })
    }

    /// For a box that hears that others were taken out: the accounts copied
    /// from those go. Taking a box out is what is done about one that
    /// somebody else has got hold of.
    pub fn forget_from(&self, gone: &[String]) -> Result<(), String> {
        self.change(|saved| {
            forget(saved, |from| gone.iter().any(|id| id == from));
            for kept in &mut saved.accounts {
                kept.copied_to.retain(|to| !gone.contains(to));
            }
            Ok(())
        })
    }

    pub fn remove(&self, name: &str) -> Result<(), String> {
        self.change(|saved| {
            let name = saved.find(name)?.name.clone();
            saved.accounts.retain(|kept| kept.name != name);
            an_owner_is_left(saved)
        })
    }
}

/// Takes away the accounts that were copied from the boxes `gone` says. If
/// that would leave nobody as Owner, the Owners among them stay.
fn forget(saved: &mut Saved, gone: impl Fn(&str) -> bool) {
    let goes = |kept: &Kept| kept.from.as_deref().is_some_and(&gone);
    let an_owner_stays = saved
        .accounts
        .iter()
        .any(|kept| kept.role == Role::Owner && !goes(kept));
    saved
        .accounts
        .retain(|kept| !goes(kept) || (kept.role == Role::Owner && !an_owner_stays));
}

fn an_owner_is_left(saved: &mut Saved) -> Result<(), String> {
    if saved.owners() == 0 {
        return Err("a box needs an Owner, and this is the last one".into());
    }
    Ok(())
}

/// What long passwords that are easy to guess are made of.
const OFTEN_TRIED: &[&str] = &[
    "password", "passw0rd", "123456", "654321", "qwerty", "asdfgh", "abcdef", "letmein", "iloveyou", "pipeos",
];

fn kept_password(password: &Secret) -> Result<String, String> {
    let text = password.text();
    if text.chars().count() < SHORTEST {
        return Err(format!("a password has {SHORTEST} characters or more"));
    }
    if text.len() > LONGEST {
        return Err(format!("a password has {LONGEST} characters at most"));
    }
    let mut different: Vec<char> = text.to_lowercase().chars().collect();
    different.sort_unstable();
    different.dedup();
    if different.len() < 5 || OFTEN_TRIED.iter().any(|often| text.to_lowercase().contains(often)) {
        return Err("that password is one of the first that somebody would try".into());
    }
    password::keep(text).map_err(|e| e.to_string())
}

fn new_account(name: &str, role: Role, password: &Secret) -> Result<Kept, String> {
    let name = name.trim();
    if name.is_empty() || name.len() > LONGEST || name.chars().any(char::is_control) {
        return Err("an account needs a name".into());
    }
    Ok(Kept {
        name: name.into(),
        role,
        password: kept_password(password)?,
        change: 0,
        from: None,
        copied_to: Vec::new(),
    })
}

/// The words a code is made of. Each is plain, and looks like no other.
const WORDS: &str = "\
    acorn amber anchor apple apron arrow aspen atlas autumn bacon badge bagel baker balcony \
    bamboo banjo barley barrel basil basket beacon beaver bench berry birch biscuit blanket \
    blossom bonfire border bottle boulder bramble branch bread breeze brick bridge brook broom \
    bucket buffalo butter button cabin cactus camel canal candle canoe canvas canyon carbon \
    cargo carpet carrot castle cedar cellar cello chalk cherry chestnut chimney cinnamon \
    circle citrus clover cobalt coconut coffee comet compass copper coral corner cotton cradle \
    cricket crystal cypress daisy dolphin donkey drawer eagle easel ember engine falcon \
    feather fennel ferry fiddle field finch flannel flint forest fossil fountain galaxy garden \
    garlic garnet gazelle geyser ginger glacier goblet granite grape gravel guitar hammer \
    harbor harvest hazel heron hickory honey horizon igloo indigo island ivory jacket jasmine \
    jigsaw jungle juniper kayak kettle kitchen kitten ladder lagoon lantern laurel lemon \
    lentil lettuce lilac linen lizard lobster locket lumber magnet mango maple marble meadow \
    melon meteor mirror mitten monsoon mosaic muffin mustard napkin nectar needle nickel \
    nutmeg oak oasis ocean olive onion opal orange orchard orchid otter oyster paddle panda \
    paper parrot pasture peach peanut pebble pelican pencil pepper piano pickle pigeon pillow \
    pine pirate planet plum pocket poplar poppy prairie puffin pumpkin puzzle quartz quilt \
    rabbit radish raven ribbon river robin rocket rooster saddle saffron sailor salmon sandal \
    sapphire satin scarf shovel silver sparrow spruce squirrel stable summit sunset swallow \
    tangerine teapot thimble thistle thunder timber tomato topaz trumpet tulip tunnel turnip \
    turtle umbrella valley vanilla velvet violet violin walnut walrus willow window winter \
    zebra zipper";

/// Four words, each with a number of two digits: one of about 4 hundred
/// thousand million million, and each guess takes as long as a password.
fn new_code(saved: &mut Saved) -> Result<Secret, String> {
    let words: Vec<&str> = WORDS.split_whitespace().collect();
    let mut code = Vec::new();
    for _ in 0..4 {
        let word = password::below(u32::try_from(words.len()).unwrap_or(0)).map_err(|e| e.to_string())?;
        let number = password::below(100).map_err(|e| e.to_string())?;
        code.push(format!(
            "{}-{number:02}",
            words.get(word as usize).copied().unwrap_or_default()
        ));
    }
    let code = code.join(" ");
    saved.code_kept = false;
    saved.recovery = password::keep(&code).map_err(|e| e.to_string())?;
    Ok(Secret::new(code))
}

/// A code as it was made, from one typed off paper: capitals, and what is
/// between the words and the numbers, do not matter.
fn as_made(typed: &str) -> String {
    let lower = typed.to_lowercase();
    let parts: Vec<&str> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|part| !part.is_empty())
        .collect();
    parts.chunks(2).map(|pair| pair.join("-")).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    const GOOD: &str = "four ordinary words";

    fn secret(text: &str) -> Secret {
        Secret::new(text.into())
    }

    fn unclaimed(name: &str) -> Accounts {
        let dir = std::env::temp_dir().join(format!("accounts-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        Accounts::of(State::at(&dir))
    }

    #[test]
    fn a_box_is_claimed_once_and_its_owner_signs_in() {
        let accounts = unclaimed("claim");
        assert!(accounts.list().unwrap().0.is_empty());
        assert!(
            accounts.add("Ben", Role::Viewer, &secret(GOOD)).is_err(),
            "before there is an Owner"
        );
        accounts.first_owner("Sam", &secret(GOOD)).unwrap();
        assert!(accounts.first_owner("Eve", &secret(GOOD)).is_err());
        assert_eq!(
            accounts.sign_in(" sam ", &secret(GOOD), None).unwrap().role,
            Role::Owner
        );
        let wrong = accounts
            .sign_in("Sam", &secret("four ordinary word"), None)
            .unwrap_err();
        assert_eq!(accounts.sign_in("Eve", &secret(GOOD), None).unwrap_err(), wrong);
        assert!(accounts.add("Ben", Role::Viewer, &secret("Password1234")).is_err());
    }

    #[test]
    fn an_address_with_many_wrong_passwords_for_a_name_waits_and_the_name_does_not() {
        let (mut guesses, start) = (Guesses::default(), Instant::now());
        let whose = |from: Option<&str>| (PathBuf::from("/a-box"), "sam".to_string(), from.map(String::from));
        let (eve, sam, name) = (whose(Some("10.0.0.9")), whose(Some("10.0.0.2")), whose(None));
        let mut waits = Vec::new();
        for _ in 0..13 {
            guesses.end(eve.clone(), name.clone(), Some(false), start);
            waits.push(
                guesses
                    .begin(&eve, &name, start)
                    .map_or_else(|left| left.as_secs(), |()| 0),
            );
        }
        assert_eq!(waits, [0, 0, 0, 0, 0, 2, 4, 8, 16, 32, 60, 60, 60]);
        // Sam, elsewhere, does not wait; nor does Eve when hers is over
        guesses.begin(&sam, &name, start).unwrap();
        guesses.begin(&eve, &name, start + LONGEST_WAIT).unwrap();
        // one at a time from an address, and the right password ends the count
        assert!(guesses.begin(&sam, &name, start).is_err());
        guesses.end(eve.clone(), name.clone(), Some(true), start);
        guesses.end(eve.clone(), name.clone(), Some(false), start);
        guesses.begin(&eve, &name, start).unwrap();

        // from very many addresses, the name waits a little, and no longer
        let mut guesses = Guesses::default();
        for address in 0..=FREE_FOR_A_NAME {
            guesses.end(whose(Some(&address.to_string())), name.clone(), Some(false), start);
        }
        assert_eq!(guesses.begin(&sam, &name, start), Err(WAIT_FOR_A_NAME));

        // when there is no room, a new count begins with its free tries gone
        let mut guesses = Guesses::default();
        for made_up in 0..MOST_GUESSED {
            let whose = (PathBuf::from("/a-box"), made_up.to_string(), None);
            guesses.count(whose, FREE, LONGEST_WAIT, start);
        }
        guesses.end(eve.clone(), name.clone(), Some(false), start);
        assert_eq!(guesses.begin(&eve, &name, start), Err(Duration::from_secs(2)));

        // through the door: a right password is not looked at during the wait
        let accounts = unclaimed("waits");
        accounts.first_owner("Sam", &secret(GOOD)).unwrap();
        let eve = Some(IpAddr::from([10, 0, 0, 9]));
        for _ in 0..6 {
            accounts.sign_in("Sam", &secret("four ordinary word"), eve).unwrap_err();
        }
        assert!(
            accounts
                .sign_in("sam ", &secret(GOOD), eve)
                .unwrap_err()
                .contains("try again in 2 seconds")
        );
        accounts
            .sign_in("Sam", &secret(GOOD), Some(IpAddr::from([10, 0, 0, 2])))
            .unwrap();
    }

    #[test]
    fn the_code_gives_an_owner_a_new_password_and_a_new_code_ends_the_old() {
        let accounts = unclaimed("code");
        let code = accounts.first_owner("Sam", &secret(GOOD)).unwrap();
        accounts.add("Ben", Role::Viewer, &secret(GOOD)).unwrap();
        let typed = secret(&code.text().to_uppercase().replace(' ', "  \n").replace('-', " "));
        assert!(
            accounts.recover(&typed, "Ben", &secret("another good one")).is_err(),
            "not an Owner"
        );
        accounts.recover(&typed, "Sam", &secret("another good one")).unwrap();
        assert!(accounts.sign_in("Sam", &secret(GOOD), None).is_err());
        accounts.sign_in("Sam", &secret("another good one"), None).unwrap();
        assert_eq!(accounts.list().unwrap().1.len(), 1, "its use is written down");
        accounts.new_recovery_code().unwrap();
        assert!(accounts.recover(&code, "Sam", &secret(GOOD)).is_err());
    }

    #[test]
    fn there_is_always_an_owner_and_never_a_third() {
        let accounts = unclaimed("owners");
        accounts.first_owner("Sam", &secret(GOOD)).unwrap();
        assert!(accounts.remove("Sam").is_err());
        assert!(accounts.set_role("Sam", Role::Viewer).is_err());
        accounts.add("Ben", Role::Owner, &secret(GOOD)).unwrap();
        accounts.add("Ada", Role::Reviewer, &secret(GOOD)).unwrap();
        assert!(
            accounts
                .set_role("Ada", Role::Owner)
                .unwrap_err()
                .contains("two Owners")
        );
        assert!(accounts.add("Eve", Role::Owner, &secret(GOOD)).is_err());
        accounts.set_role("Ben", Role::Owner).unwrap();
        accounts.remove("Sam").unwrap();
        assert!(accounts.remove("Ben").is_err());
        assert!(
            accounts.add("ADA", Role::Viewer, &secret(GOOD)).is_err(),
            "one name, one person"
        );
    }

    #[test]
    fn what_is_saved_holds_no_password_and_no_code() {
        let accounts = unclaimed("saved");
        let code = accounts.first_owner("Sam", &secret(GOOD)).unwrap();
        let before = accounts.list().unwrap().0[0].change;
        accounts.set_password("Sam", &secret(GOOD)).unwrap();
        assert!(accounts.list().unwrap().0[0].change > before);
        let saved = serde_json::to_string(&accounts.read().unwrap()).unwrap();
        assert!(!saved.contains(GOOD) && !saved.contains(code.text()));
        assert!(accounts.set_password("Sam", &secret("too short")).is_err());
        assert_eq!(format!("{code:?}"), "Secret", "nor does a log");
    }

    #[test]
    fn the_words_are_256_and_all_different() {
        let mut words: Vec<_> = WORDS.split_whitespace().collect();
        words.sort_unstable();
        words.dedup();
        assert_eq!(words.len(), 256);
    }

    #[test]
    fn when_a_box_is_taken_out_the_accounts_copied_from_it_go_but_not_the_last_owner() {
        let kept = |name: &str, role, from: Option<&str>| Kept {
            name: name.into(),
            role,
            password: String::new(),
            change: 0,
            from: from.map(Into::into),
            copied_to: Vec::new(),
        };
        let names = |saved: &Saved| saved.accounts.iter().map(|kept| kept.name.clone()).collect::<Vec<_>>();
        let mut saved = Saved {
            accounts: vec![
                kept("own", Role::Owner, None),
                kept("theirs", Role::Owner, Some("gone")),
                kept("other", Role::Viewer, Some("here")),
            ],
            ..Saved::default()
        };
        forget(&mut saved, |from| from == "gone");
        assert_eq!(names(&saved), ["own", "other"]);
        saved.accounts = vec![
            kept("theirs", Role::Owner, Some("gone")),
            kept("viewer", Role::Viewer, Some("gone")),
        ];
        forget(&mut saved, |_| true);
        assert_eq!(names(&saved), ["theirs"], "nobody else could look after the box");
    }

    #[test]
    fn only_the_box_that_copied_an_account_here_changes_it_or_takes_it_away() {
        let accounts = unclaimed("copies");
        let copy = |password: &str| AccountCopy {
            name: "Sam".into(),
            role: Role::Owner,
            password: secret(&password::keep(password).unwrap()),
        };
        accounts.take("first", &copy(GOOD)).unwrap();
        // a box somebody got hold of would be the Owner that stays
        assert!(accounts.take("other", &copy("four words of theirs")).is_err());
        assert!(accounts.drop_copied("other", "Sam").is_err());
        assert!(accounts.sign_in("Sam", &secret(GOOD), None).is_ok());
        accounts.take("first", &copy("four newer words")).unwrap();
        assert!(accounts.sign_in("Sam", &secret("four newer words"), None).is_ok());
    }
}
