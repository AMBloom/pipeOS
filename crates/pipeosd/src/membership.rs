//! This box's identity and its copy of the member list (`docs/cluster.md`
//! sections 3 and 4; the rules are in the `cluster` crate).
//!
//! Every record is checked before it is kept: a box's id is worked out from
//! its two keys, so a record that names somebody else's keys is not one.

use std::sync::{Mutex, MutexGuard, PoisonError};

use cluster::{Authority, HIGHEST, Members};
use crypto::password::{hex, unhex};
use crypto::tls::{Identity, KnownBy};
use crypto::{SEED_LEN, SigningKey};
use door::{Request, Response, Secret, SharedAuthority};
use serde::{Deserialize, Serialize};

use crate::certificates;
use crate::state::{self, CLUSTER, NAME, State};

/// The most records a list may have: many times the boxes promised, with
/// those that were removed.
const MOST: usize = 64;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    /// A seed for each key, as hexadecimal text.
    ed25519: String,
    ml_dsa_87: String,
    members: Members,
}

/// This box's part in its cluster.
pub struct Cluster(State);

/// One change at a time: each reads all of it and writes all of it.
static CHANGING: Mutex<()> = Mutex::new(());

/// Said about a box that may have been one a moment ago.
const NOT_ANY_MORE: &str = "that box is not in the cluster";

/// Held over everything that is about who is in the cluster and who may have
/// the authority, from the question to the last thing written: so a box gets
/// no authority while it is being removed, and is not claimed while it joins.
pub fn one_at_a_time() -> MutexGuard<'static, ()> {
    static ONE: Mutex<()> = Mutex::new(());
    ONE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Carries out a request that is about the cluster.
pub fn answer(request: &Request, state: State) -> Result<Response, String> {
    let _one = one_at_a_time();
    let cluster = Cluster(state);
    match request {
        Request::Identity {} => {
            let saved = cluster.change(|_, _| Ok(()))?;
            return Ok(Response::Identity {
                ed25519: Secret::new(saved.ed25519),
                ml_dsa_87: Secret::new(saved.ml_dsa_87),
            });
        }
        Request::SharedAuthority { to } => {
            if cluster.change(|_, _| Ok(()))?.members.get(to).is_none() {
                return Err(NOT_ANY_MORE.into());
            }
            let authority = certificates::shared(&cluster.0)?;
            return Ok(Response::SharedAuthority { authority });
        }
        Request::AddMember { name, keys } => {
            let id = id_of(keys).ok_or("those are not a box's keys")?;
            state::check_name(name)?;
            cluster.change(|_, members| {
                if members.all().count() >= MOST && !members.was_removed(&id) {
                    return Err("the list of boxes is full".into());
                }
                members.add(&id, name, keys.clone()).map_err(|e| e.to_string())
            })?;
        }
        Request::RenameMember { id, name } => {
            state::check_name(name)?;
            cluster.change(|_, members| members.rename(id, name).map_err(|e| e.to_string()))?;
        }
        Request::RemoveMember { id } => {
            cluster.change(|me, members| {
                if me == id {
                    return Err("remove this box from the page of another one".into());
                }
                members.remove(id).map_err(|e| e.to_string())?;
                crate::accounts::Accounts::of(cluster.0.again()).forget_from(std::slice::from_ref(id))?;
                // the box that is gone still has the old one's key. First the
                // new one: if it fails, the box is still there to be removed
                certificates::renew(&cluster.0)
            })?;
        }
        Request::MergeMembers { from, members } => merge(&cluster, from, members)?,
        Request::TakeAuthority { from, authority } => {
            if cluster.change(|_, _| Ok(()))?.members.get(from).is_none() {
                return Err(NOT_ANY_MORE.into());
            }
            certificates::take(&cluster.0, authority.clone(), false)?;
        }
        Request::Join { members, authority } => cluster.join(members, authority)?,
        _ => {}
    }
    cluster.now()
}

/// Takes in the list that the box `from` sent.
fn merge(cluster: &Cluster, from: &str, theirs: &Members) -> Result<(), String> {
    check(theirs)?;
    cluster.change(|me, mine| {
        let joined = |members: &Members, id: &str| members.all().find(|(one, _)| *one == id).map(|(_, m)| m.joining);
        // what it sent may have been on its way while it was removed
        if mine.get(from).is_none() {
            return Err(NOT_ANY_MORE.into());
        }
        // a box that was removed could say that it joined again since. That
        // is for the box to tell that let it in again
        if from != me && joined(theirs, from) > joined(mine, from) {
            return Err("a box cannot say of itself that it joined again".into());
        }
        let before = mine.clone();
        mine.merge(theirs.clone(), MOST);
        let gone: Vec<String> = mine.all().map(|(id, _)| id.to_string()).collect();
        let gone: Vec<String> = gone
            .into_iter()
            .filter(|id| mine.was_removed(id) && before.get(id).is_some())
            .collect();
        // first what can fail and be done again, then the new authority
        let accounts = crate::accounts::Accounts::of(cluster.0.again());
        if mine.was_removed(me) {
            // whoever was copied here was let in by that cluster
            accounts.forget_copied()?;
        } else if !gone.is_empty() {
            accounts.forget_from(&gone)?;
        }
        if !gone.is_empty() {
            // every box counts on from its own, so that none is left with one
            // the removed box knows; then they settle on one of the new
            certificates::renew(&cluster.0)?;
        }
        if mine.was_removed(me) {
            *mine = Members::default();
            eprintln!("pipeosd: this box was removed from its cluster, and is by itself again");
        }
        Ok(())
    })?;
    Ok(())
}

impl Cluster {
    /// Whether a box is another member at this moment. Whoever asks holds
    /// [`one_at_a_time`] for as long as the answer has to stay true.
    pub fn has_other(&self, id: &str) -> Result<bool, String> {
        let saved = self.change(|_, _| Ok(()))?;
        // not this box itself: a copy is for another, and comes from another
        Ok(saved.members.get(id).is_some() && identity(&saved)?.known_by().id() != id)
    }

    /// The cluster of the box whose saved state this is.
    pub fn of(state: State) -> Self {
        Cluster(state)
    }

    /// Whether there are other boxes in it.
    pub fn has_others(&self) -> Result<bool, String> {
        Ok(self.change(|_, _| Ok(()))?.members.now().len() > 1)
    }

    /// Gives this box a name: in the list too, where no other may have it.
    pub fn name_this_box(&self, name: &str) -> Result<(), String> {
        state::check_name(name)?;
        self.change(|me, members| match members.rename(me, name) {
            Ok(()) => Ok(()),
            Err(e) => Err(e.to_string()),
        })?;
        Ok(())
    }

    fn now(&self) -> Result<Response, String> {
        let saved = self.change(|_, _| Ok(()))?;
        Ok(Response::Cluster {
            id: identity(&saved)?.known_by().id(),
            authority: which(&certificates::shared(&self.0)?),
            members: saved.members,
        })
    }

    /// Reads what is saved, making it the first time; lets `change` change
    /// the list; and saves what is different. This box is always in its own
    /// list, and its saved name is always the one the list has.
    fn change(&self, change: impl FnOnce(&str, &mut Members) -> Result<(), String>) -> Result<Saved, String> {
        let _one = CHANGING.lock().unwrap_or_else(PoisonError::into_inner);
        let (mut saved, before) = match self.0.read(&CLUSTER).map_err(|e| e.to_string())? {
            Some(content) => {
                let saved: Saved =
                    serde_json::from_value(content).map_err(|_| "the saved cluster is damaged".to_string())?;
                let before = saved.members.clone();
                (saved, Some(before))
            }
            None => {
                let seed = || SigningKey::new_seed().map(|seed| hex(&seed)).map_err(|e| e.to_string());
                let new = Saved {
                    ed25519: seed()?,
                    ml_dsa_87: seed()?,
                    members: Members::default(),
                };
                (new, None)
            }
        };
        let known_by = identity(&saved)?.known_by();
        let me = known_by.id();
        let given = self.0.read(&NAME).map_err(|e| e.to_string())?;
        let given = given.as_ref().and_then(serde_json::Value::as_str).map(str::to_string);
        ensure_here(&mut saved.members, &me, &known_by, given.as_deref())?;
        change(&me, &mut saved.members)?;
        ensure_here(&mut saved.members, &me, &known_by, given.as_deref())?;
        if before.as_ref() != Some(&saved.members) {
            let content = serde_json::to_value(&saved).map_err(|e| e.to_string())?;
            self.0.write(&CLUSTER, content).map_err(|e| e.to_string())?;
        }
        let listed = saved.members.get(&me).map(|member| member.name.clone());
        if listed != given
            && let Some(listed) = listed.filter(|name| *name != unnamed(&me))
        {
            self.0.write(&NAME, listed.into()).map_err(|e| e.to_string())?;
        }
        Ok(saved)
    }

    fn join(&self, theirs: &Members, authority: &SharedAuthority) -> Result<(), String> {
        check(theirs)?;
        if !crate::accounts::Accounts::of(self.0.clone()).list()?.0.is_empty() {
            return Err("this box has an Owner already".into());
        }
        self.change(|me, mine| {
            if mine.now().len() > 1 {
                return Err("this box is in a cluster already".into());
            }
            if theirs.get(me).is_none() || theirs.now().len() < 2 {
                return Err("that list is not of a cluster with this box in it".into());
            }
            *mine = theirs.clone();
            // before the list is saved: a box that has the list and an
            // authority of its own could pass that on to all the others
            certificates::take(&self.0, authority.clone(), true)
        })?;
        Ok(())
    }
}

fn which(authority: &SharedAuthority) -> String {
    let digest = hex(&crypto::sha256(authority.certificate.as_bytes())[..16]);
    format!("{}-{digest}", authority.number)
}

/// What the list calls this box while nobody has given it a name.
fn unnamed(me: &str) -> String {
    format!("box-{}", &me[..4])
}

fn ensure_here(members: &mut Members, me: &str, known_by: &KnownBy, given: Option<&str>) -> Result<(), String> {
    if members.get(me).is_none() {
        let (ed25519, ml_dsa_87) = known_by.as_text();
        let name = given.map_or_else(|| unnamed(me), str::to_string);
        members
            .add(me, &name, Authority { ed25519, ml_dsa_87 })
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn identity(saved: &Saved) -> Result<Identity, String> {
    let seed = |text: &str| -> Option<[u8; SEED_LEN]> { unhex(text)?.try_into().ok() };
    let (Some(ed25519), Some(ml_dsa_87)) = (seed(&saved.ed25519), seed(&saved.ml_dsa_87)) else {
        return Err("the saved cluster is damaged".into());
    };
    Identity::from_seeds(&ed25519, &ml_dsa_87).map_err(|e| e.to_string())
}

/// The id that two keys' fingerprints stand for.
fn id_of(keys: &Authority) -> Option<String> {
    Some(KnownBy::from_text(&keys.ed25519, &keys.ml_dsa_87)?.id())
}

/// Whether a list from another box can be taken in at all.
fn check(members: &Members) -> Result<(), String> {
    if members.all().count() > MOST {
        return Err("that list of boxes is too long".into());
    }
    for (id, member) in members.all() {
        state::check_name(&member.name)?;
        let sane = member.place.max(member.joining).max(member.renamed) <= HIGHEST;
        if !sane || id_of(&member.authority).as_deref() != Some(id) {
            return Err("that list of boxes has a record that cannot be right".into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a_box(name: &str) -> State {
        let dir = std::env::temp_dir().join(format!("cluster-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        State::at(&dir)
    }

    fn ask(state: &State, request: &Request) -> Result<(String, Members, String), String> {
        match answer(request, state.clone())? {
            Response::Cluster { id, members, authority } => Ok((id, members, authority)),
            other => panic!("{other:?}"),
        }
    }

    fn authority(state: &State) -> SharedAuthority {
        certificates::shared(state).unwrap()
    }

    /// Box one accepts box two.
    fn joined(name: &str) -> (State, State, String) {
        let (one, two) = (a_box(&format!("{name}-1")), a_box(&format!("{name}-2")));
        Cluster::of(one.clone()).name_this_box("desk").unwrap();
        let (id, members, _) = ask(&two, &Request::Cluster {}).unwrap();
        let keys = members.get(&id).unwrap().authority.clone();
        let add = Request::AddMember {
            name: "box-2".into(),
            keys,
        };
        let (_, members, _) = ask(&one, &add).unwrap();
        let join = Request::Join {
            members,
            authority: authority(&one),
        };
        ask(&two, &join).unwrap();
        assert!(ask(&two, &join).is_err(), "once");
        (one, two, id)
    }

    #[test]
    fn a_box_that_joins_has_the_list_the_name_and_the_authority() {
        let (one, two, id) = joined("joins");
        assert_eq!(
            ask(&one, &Request::Cluster {}).unwrap().1,
            ask(&two, &Request::Cluster {}).unwrap().1
        );
        assert_eq!(two.read(&NAME).unwrap().unwrap(), "box-2");
        assert_eq!(authority(&one), authority(&two));
        let rename = Request::RenameMember {
            id,
            name: "kitchen".into(),
        };
        let (_, members, _) = ask(&one, &rename).unwrap();
        ask(
            &two,
            &Request::MergeMembers {
                from: ask(&one, &Request::Cluster {}).unwrap().0,
                members,
            },
        )
        .unwrap();
        assert_eq!(two.read(&NAME).unwrap().unwrap(), "kitchen", "renamed from another box");
        assert!(Cluster::of(two).name_this_box("desk").is_err(), "taken");
    }

    #[test]
    fn a_removed_box_is_by_itself_and_its_authority_is_worth_nothing_more() {
        let (one, two, id) = joined("removed");
        let before = authority(&one);
        let (_, members, number) = ask(&one, &Request::RemoveMember { id: id.clone() }).unwrap();
        assert!(number.starts_with("1-"));
        assert_ne!(authority(&one).certificate, before.certificate);
        assert!(answer(&Request::SharedAuthority { to: id.clone() }, one.clone()).is_err());
        // it says that it joined again, to a box that has not heard yet
        let (_, mut again, _) = ask(&two, &Request::Cluster {}).unwrap();
        let keys = again.get(&id).unwrap().authority.clone();
        again.remove(&id).unwrap();
        again.add(&id, "box-2", keys).unwrap();
        let claim = Request::MergeMembers {
            from: id.clone(),
            members: again,
        };
        assert!(ask(&one, &claim).is_err());
        let from = ask(&one, &Request::Cluster {}).unwrap().0;
        let (me, left, _) = ask(&two, &Request::MergeMembers { from, members }).unwrap();
        assert_eq!((me, left.now().len()), (id, 1));
        assert_ne!(authority(&two).certificate, authority(&one).certificate);
    }

    #[test]
    fn a_record_with_somebody_elses_keys_is_not_taken_in() {
        let (one, two, id) = joined("forged");
        let (me, members, _) = ask(&one, &Request::Cluster {}).unwrap();
        let mut forged = serde_json::to_value(&members).unwrap();
        forged[&id]["authority"] = forged[&me]["authority"].clone();
        let members = serde_json::from_value(forged).unwrap();
        assert!(ask(&two, &Request::MergeMembers { from: me, members }).is_err());
    }
}
