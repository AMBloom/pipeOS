//! The member list (`docs/cluster.md` section 4).
//!
//! Every box has its own copy and no copy is the master. Two copies are
//! merged record by record, and merging gives the same list whichever way
//! round and however often it is done. That is what lets boxes pass the list
//! on without anyone being in charge.

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::fmt;

use serde::{Deserialize, Serialize};

/// The fingerprints of a box's two public keys, as hexadecimal text.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Authority {
    /// Of its Ed25519 key.
    pub ed25519: String,
    /// Of its ML-DSA-87 key.
    pub ml_dsa_87: String,
}

/// One box, as the list has it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Member {
    /// The name its Owner gave it.
    pub name: String,
    /// How many times it has been renamed: of two names, the one given last.
    pub renamed: u32,
    /// What it proves who it is with.
    pub authority: Authority,
    /// Its place in the join order, from 1.
    pub place: u32,
    /// How many times it has joined. A removal wins over everything but a
    /// later joining, which is how a box removed by mistake comes back.
    pub joining: u32,
    /// An Owner removed it. The record stays, so that an old copy of the
    /// list cannot bring the box back.
    pub removed: bool,
}

impl Member {
    /// What two copies of one box's record come to.
    fn merge(self, other: Self) -> Self {
        match self.joining.cmp(&other.joining) {
            Ordering::Greater => return self,
            Ordering::Less => return other,
            Ordering::Equal => {}
        }
        let (renamed, name) = (self.renamed, self.name).max((other.renamed, other.name));
        Member {
            name,
            renamed,
            // the same in both, unless somebody has been at one of them; then
            // at least every box comes to the same answer
            authority: self.authority.min(other.authority),
            place: self.place.min(other.place),
            joining: self.joining,
            removed: self.removed || other.removed,
        }
    }
}

/// The highest place and count that a record may have. No real cluster comes
/// near it; a list with more was made to do harm, and is refused.
pub const HIGHEST: u32 = 1 << 20;

/// Why the list was not changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotDone {
    /// The box is in the cluster already.
    Already,
    /// No such box is in the cluster.
    NotAMember,
    /// Another box in the cluster has that name.
    NameTaken,
    /// The record has been changed as often as a record may be.
    TooOften,
}

impl fmt::Display for NotDone {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Already => "that box is in the cluster already",
            Self::NotAMember => "that box is not in the cluster",
            Self::NameTaken => "another box in the cluster has that name",
            Self::TooOften => "that box has been changed too often",
        })
    }
}

/// The list: a record for every box that is, or was, in the cluster, by the
/// box's permanent id.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Members(BTreeMap<String, Member>);

impl Members {
    /// The boxes in the cluster now, in the order they joined. Two that were
    /// given the same place, on two halves of a split network, go by id.
    pub fn now(&self) -> Vec<(&str, &Member)> {
        let mut now: Vec<_> = self
            .0
            .iter()
            .filter(|(_, member)| !member.removed)
            .map(|(id, member)| (id.as_str(), member))
            .collect();
        now.sort_by_key(|(id, member)| (member.place, *id));
        now
    }

    /// Every record, with those of boxes that were removed.
    pub fn all(&self) -> impl Iterator<Item = (&str, &Member)> {
        self.0.iter().map(|(id, member)| (id.as_str(), member))
    }

    /// The list with one record only: all that a box which was removed is
    /// still told.
    pub fn only(&self, id: &str) -> Self {
        Members(
            self.0
                .get_key_value(id)
                .map(|(id, member)| (id.clone(), member.clone()))
                .into_iter()
                .collect(),
        )
    }

    /// A box in the cluster now.
    pub fn get(&self, id: &str) -> Option<&Member> {
        self.0.get(id).filter(|member| !member.removed)
    }

    /// Whether the box was in this cluster and an Owner removed it.
    pub fn was_removed(&self, id: &str) -> bool {
        self.0.get(id).is_some_and(|member| member.removed)
    }

    /// Adds a box, at the end of the join order.
    pub fn add(&mut self, id: &str, name: &str, authority: Authority) -> Result<(), NotDone> {
        if self
            .now()
            .iter()
            .any(|(other, member)| *other != id && member.name == name)
        {
            return Err(NotDone::NameTaken);
        }
        // at the highest place there may be several, and then they go by id
        let last = self.0.values().map(|member| member.place).max().unwrap_or(0);
        let place = last.saturating_add(1).min(HIGHEST);
        let mut member = Member {
            name: name.into(),
            renamed: 0,
            authority,
            place,
            joining: 1,
            removed: false,
        };
        match self.0.entry(id.into()) {
            Entry::Occupied(there) if !there.get().removed => return Err(NotDone::Already),
            Entry::Occupied(there) if there.get().joining >= HIGHEST => return Err(NotDone::TooOften),
            Entry::Occupied(mut there) => {
                member.joining = there.get().joining + 1;
                there.insert(member);
            }
            Entry::Vacant(free) => {
                free.insert(member);
            }
        }
        Ok(())
    }

    /// Gives a box another name.
    pub fn rename(&mut self, id: &str, name: &str) -> Result<(), NotDone> {
        if self
            .now()
            .iter()
            .any(|(other, member)| *other != id && member.name == name)
        {
            return Err(NotDone::NameTaken);
        }
        let member = self
            .0
            .get_mut(id)
            .filter(|member| !member.removed)
            .ok_or(NotDone::NotAMember)?;
        if member.renamed >= HIGHEST {
            return Err(NotDone::TooOften);
        }
        member.name = name.into();
        member.renamed += 1;
        Ok(())
    }

    /// Takes a box out of the cluster.
    pub fn remove(&mut self, id: &str) -> Result<(), NotDone> {
        let member = self
            .0
            .get_mut(id)
            .filter(|member| !member.removed)
            .ok_or(NotDone::NotAMember)?;
        member.removed = true;
        Ok(())
    }

    /// Takes in another box's copy. It says whether this one changed, which
    /// is when it is worth saving. Past `most` records, boxes this copy does
    /// not know are left out; what it knows is merged always, so a removal
    /// reaches a full list too.
    pub fn merge(&mut self, other: Self, most: usize) -> bool {
        let mut changed = false;
        for (id, theirs) in other.0 {
            if self.0.len() >= most && !self.0.contains_key(&id) {
                continue;
            }
            match self.0.entry(id) {
                Entry::Vacant(free) => {
                    free.insert(theirs);
                    changed = true;
                }
                Entry::Occupied(mut there) => {
                    let merged = there.get().clone().merge(theirs);
                    changed |= merged != *there.get();
                    there.insert(merged);
                }
            }
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn authority(of: &str) -> Authority {
        Authority {
            ed25519: format!("{of}-ed"),
            ml_dsa_87: format!("{of}-ml"),
        }
    }

    fn cluster(ids: &[&str]) -> Members {
        let mut members = Members::default();
        for id in ids {
            members.add(id, &format!("box-{id}"), authority(id)).unwrap();
        }
        members
    }

    fn ids(members: &Members) -> Vec<&str> {
        members.now().into_iter().map(|(id, _)| id).collect()
    }

    /// Both ways round, twice over, and by way of a third: always one list.
    fn merged(a: &Members, b: &Members) -> Members {
        let (mut one, mut two) = (a.clone(), b.clone());
        one.merge(b.clone(), 64);
        two.merge(a.clone(), 64);
        assert_eq!(one, two, "the order of merging made a difference");
        assert!(
            !one.merge(b.clone(), 64) && !one.merge(a.clone(), 64),
            "merging again changed it"
        );
        one
    }

    #[test]
    fn boxes_added_on_two_halves_of_a_split_network_are_both_in_it() {
        let start = cluster(&["a"]);
        let (mut left, mut right) = (start.clone(), start);
        left.add("z", "left", authority("z")).unwrap();
        right.add("c", "right", authority("c")).unwrap();
        assert_eq!(
            ids(&merged(&left, &right)),
            ["a", "c", "z"],
            "the same place: the lower id goes first"
        );
    }

    #[test]
    fn a_removal_wins_over_an_old_copy_and_a_later_joining_over_the_removal() {
        let old = cluster(&["a", "b", "c"]);
        let mut new = old.clone();
        new.remove("b").unwrap();
        let after = merged(&old, &new);
        assert_eq!(ids(&after), ["a", "c"]);
        assert!(after.was_removed("b"));

        let mut again = after.clone();
        again.add("b", "box-b", authority("b")).unwrap();
        assert_eq!(
            ids(&merged(&again, &old)),
            ["a", "c", "b"],
            "back, at the end of the order"
        );
        assert_eq!(ids(&merged(&again, &after)), ["a", "c", "b"]);
    }

    #[test]
    fn the_name_given_last_is_kept_and_a_name_is_given_once() {
        let old = cluster(&["a", "b"]);
        let mut new = old.clone();
        new.rename("b", "front-desk").unwrap();
        assert_eq!(merged(&old, &new).get("b").unwrap().name, "front-desk");
        assert_eq!(new.rename("a", "front-desk"), Err(NotDone::NameTaken));
        assert_eq!(new.add("c", "front-desk", authority("c")), Err(NotDone::NameTaken));
        assert_eq!(new.add("a", "other", authority("a")), Err(NotDone::Already));
        assert_eq!(new.remove("x"), Err(NotDone::NotAMember));
    }

    #[test]
    fn three_copies_changed_apart_come_to_one_list_in_any_order() {
        let start = cluster(&["a", "b", "c"]);
        let mut copies = [start.clone(), start.clone(), start];
        copies[0].rename("c", "kitchen").unwrap();
        copies[0].add("d", "box-d", authority("d")).unwrap();
        copies[1].remove("c").unwrap();
        copies[1].add("c", "cellar", authority("c")).unwrap();
        copies[2].remove("a").unwrap();
        let in_order = |order: [usize; 3]| {
            let mut list = Members::default();
            for copy in order {
                list.merge(copies[copy].clone(), 64);
            }
            list
        };
        let first = in_order([0, 1, 2]);
        for order in [[0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]] {
            assert_eq!(in_order(order), first);
        }
        assert_eq!(ids(&first), ["b", "c", "d"]);
        assert_eq!(first.get("c").unwrap().name, "cellar");
    }

    #[test]
    fn it_is_the_same_list_after_being_written_and_read() {
        let mut list = cluster(&["a", "b"]);
        list.remove("a").unwrap();
        let text = serde_json::to_string(&list).unwrap();
        assert_eq!(serde_json::from_str::<Members>(&text).unwrap(), list);
    }
}
