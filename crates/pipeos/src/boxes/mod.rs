//! This box's part in its cluster (`docs/cluster.md`): finding other boxes,
//! accepting new ones, keeping the member list the same on all of them, and
//! deciding which of them answers for `pipeos.local`.
//!
//! It runs inside the dashboard, without privilege. The list and the keys
//! are kept by `pipeosd`, which checks every change.

mod around;
mod count;
mod limit;
mod sieve;
mod talk;

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use cluster::{Authority, EVERY, Member, Members, Name, QUIET};
use crypto::password;
use crypto::tls::{Identity, KnownBy, Link, Timed};
use door::{Request, Response, Verdict};

use crate::announce;
use crate::asks::{Asks, NOT_AN_ANSWER};
use around::{Around, Word};
pub use count::{Measured, SHORT, STANDARD, Share};
pub use limit::Limit;
use talk::{Ask, Here, Talk, Told};

/// Where boxes speak to each other, TCP and UDP.
const PORT: u16 = 7473;

/// How long opening a link may take, and one answer over it.
const TO_CONNECT: Duration = Duration::from_secs(2);
const TO_ANSWER: Duration = Duration::from_secs(8);

/// How long six digits are good for, on both boxes.
const DIGITS_LAST: Duration = Duration::from_secs(10 * 60);

/// The most boxes listed as waiting, and the most that may have worked out
/// digits with a box that waits.
const MOST_WAITING: usize = 16;

/// Links from one address in a minute when it is not a member's; all that are
/// served at once; those of them that are kept for members; and one
/// address's.
const STRANGER_LINKS: u32 = 30;
const LINKS: usize = 32;
const FOR_MEMBERS: usize = 12;
const LINKS_EACH: usize = 6;

/// How often a box begins to work out digits while they last, and how often
/// with one address. Either end can know the digits before the other, and
/// could begin again until they are the ones it wants (`docs/cluster.md`
/// section 5 has the odds).
const COMPARES: usize = 32;
const COMPARES_EACH: usize = 4;

/// The most boxes that may have worked out digits with one that waits: two
/// clusters of four.
const MOST_ASKERS: usize = 8;

/// How long a box that waits listens before it answers for `pipeos.local`.
const LISTEN_FIRST: Duration = Duration::from_secs(5);

/// How often the box looks at its own health for the others to see.
const HEALTH_EVERY: Duration = Duration::from_secs(60);

pub fn held<T>(lock: &Mutex<T>) -> MutexGuard<'_, T> {
    lock.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A new box that an Owner may accept.
#[derive(Debug, Clone)]
pub struct Waiting {
    pub id: String,
    pub model: String,
    pub digits: u32,
    at: Ipv4Addr,
    known_by: KnownBy,
    began: Instant,
    seen: Instant,
}

/// What a page says about a box in the cluster.
#[derive(Debug, Clone)]
pub struct Shown {
    pub id: String,
    pub name: String,
    pub is_this: bool,
    pub up: bool,
    /// How long ago it was last heard, if it ever was.
    pub heard: Option<Duration>,
    pub has_name: bool,
    pub version: String,
    pub well: Option<bool>,
}

#[derive(Debug)]
struct Peer {
    at: Ipv4Addr,
    heard: Instant,
    has_name: bool,
    version: String,
    well: Option<bool>,
}

#[derive(Debug)]
struct State {
    /// Nothing is said or answered before `pipeosd` was asked once.
    known: bool,
    claimed: bool,
    box_name: Option<String>,
    members: Members,
    authority: String,
    name: Name,
    has_name: bool,
    /// What this box last said about the name.
    said: cluster::Said,
    peers: BTreeMap<String, Peer>,
    waiting: BTreeMap<String, Waiting>,
    /// The boxes that worked out digits with this one while it waits.
    askers: Vec<Asker>,
    /// Each time digits were begun, and for which address.
    compares: Vec<(Ipv4Addr, Instant)>,
    well: Option<bool>,
}

#[derive(Debug)]
struct Asker {
    at: Ipv4Addr,
    known_by: KnownBy,
    digits: u32,
    when: Instant,
}

/// This box among the others.
#[derive(Debug)]
pub struct Boxes {
    door: Asks,
    me: Identity,
    id: String,
    began: Instant,
    around: Around,
    state: Mutex<State>,
    links: Mutex<(Limit, BTreeMap<Ipv4Addr, usize>)>,
    /// Held while the list is asked for or changed, until the answer is taken
    /// in, so that an older answer never replaces a newer one.
    asking: Mutex<()>,
    model: OnceLock<String>,
    counts: Mutex<Counts>,
    /// Whether this box counts a piece now.
    is_counting: Arc<AtomicBool>,
    /// Whether a piece of its own waits for that.
    own_waits: AtomicBool,
    /// The small primes, worked out once for every piece.
    small: Arc<Mutex<sieve::Small>>,
}

/// The counts of primes this box gave out (#549).
#[derive(Debug, Default)]
struct Counts {
    number: u64,
    now: Option<count::Counting>,
    before: Vec<count::Measured>,
}

impl Boxes {
    /// Starts finding and answering other boxes, on threads of its own.
    pub fn start(door: Asks) -> io::Result<Arc<Self>> {
        let (listener, around) = (TcpListener::bind((Ipv4Addr::UNSPECIFIED, PORT))?, Around::new()?);
        let me = loop {
            match identity(&door) {
                Ok(me) => break me,
                Err(why) => {
                    eprintln!("pipeos: waiting for this box's keys: {why}");
                    thread::sleep(Duration::from_secs(3));
                }
            }
        };
        let id = me.known_by().id();
        let boxes = Arc::new(Boxes {
            door,
            id: id.clone(),
            me,
            began: Instant::now(),
            around,
            state: Mutex::new(State {
                known: false,
                claimed: false,
                box_name: None,
                members: Members::default(),
                authority: String::new(),
                name: Name::new(&id, Duration::ZERO),
                has_name: false,
                said: None,
                peers: BTreeMap::new(),
                waiting: BTreeMap::new(),
                askers: Vec::new(),
                compares: Vec::new(),
                well: None,
            }),
            links: Mutex::new((Limit::new(STRANGER_LINKS), BTreeMap::new())),
            asking: Mutex::default(),
            model: OnceLock::new(),
            counts: Mutex::default(),
            is_counting: Arc::default(),
            own_waits: AtomicBool::default(),
            small: Arc::default(),
        });
        let run = |work: fn(&Arc<Boxes>)| {
            let boxes = boxes.clone();
            thread::spawn(move || work(&boxes));
        };
        run(|boxes| boxes.around.listen(|| boxes.word()));
        run(|boxes| {
            loop {
                boxes.tick();
                thread::sleep(EVERY);
            }
        });
        run(|boxes| {
            loop {
                let limit = door::HEALTH_LIMIT + door::TIMEOUT;
                let verdict = boxes.door.ask_within(&Request::Health {}, limit);
                held(&boxes.state).well = match verdict {
                    Ok(Response::Health { verdict }) => Some(verdict == Verdict::Pass {}),
                    _ => None,
                };
                thread::sleep(HEALTH_EVERY);
            }
        });
        run(|boxes| {
            while let Err(e) = announce::serve(|| boxes.names()) {
                eprintln!("pipeos: the name cannot be answered for: {e}");
                thread::sleep(Duration::from_secs(5));
            }
        });
        let answers = boxes.clone();
        thread::spawn(move || answers.listen(&listener));
        Ok(boxes)
    }

    // ---- what the pages ask

    /// Whether there are others in this box's cluster.
    pub fn in_a_cluster(&self) -> bool {
        held(&self.state).members.now().len() > 1
    }

    /// Changes when the certificates have to be read again.
    pub fn names_and_authority(&self) -> (Option<String>, String) {
        let state = held(&self.state);
        (state.box_name.clone(), state.authority.clone())
    }

    /// The boxes in the cluster, in their order.
    pub fn members(&self) -> Vec<Shown> {
        let state = held(&self.state);
        let show = |(id, member): (&str, &Member)| {
            let is_this = id == self.id;
            let peer = state.peers.get(id);
            let up = is_this || peer.is_some_and(|peer| peer.heard.elapsed() < QUIET);
            Shown {
                id: id.into(),
                name: member.name.clone(),
                is_this,
                up,
                heard: peer.map(|peer| peer.heard.elapsed()),
                has_name: if is_this {
                    state.has_name
                } else {
                    up && peer.is_some_and(|peer| peer.has_name)
                },
                version: if is_this {
                    release::Version::built_as_text()
                } else {
                    peer.map(|peer| peer.version.clone()).unwrap_or_default()
                },
                well: if is_this {
                    state.well
                } else {
                    peer.and_then(|peer| peer.well)
                },
            }
        };
        state.members.now().into_iter().map(show).collect()
    }

    /// Whether this box has listened long enough to say who is not there.
    pub fn has_listened(&self) -> bool {
        self.began.elapsed() > QUIET + EVERY
    }

    /// The new boxes an Owner may accept.
    pub fn waiting(&self) -> Vec<Waiting> {
        held(&self.state).waiting.values().cloned().collect()
    }

    /// While this box waits: the digits other boxes' pages show for it.
    pub fn digits_here(&self) -> Vec<u32> {
        let state = held(&self.state);
        state
            .askers
            .iter()
            .filter(|asker| asker.when.elapsed() < DIGITS_LAST)
            .map(|asker| asker.digits)
            .collect()
    }

    /// Accepts the boxes with these ids, which an Owner saw and chose. What
    /// went wrong is said for each.
    pub fn accept(&self, ids: &[&str]) -> Vec<String> {
        let chosen: Vec<Waiting> = {
            let state = held(&self.state);
            ids.iter().filter_map(|id| state.waiting.get(*id).cloned()).collect()
        };
        let mut problems = Vec::new();
        if chosen.len() < ids.len() {
            problems.push("a box that was listed is not waiting any more".into());
        }
        for one in chosen {
            if let Err(why) = self.accept_one(&one) {
                problems.push(format!("the box {} did not join: {why}", &one.id[..4]));
            }
        }
        problems
    }

    fn accept_one(&self, new: &Waiting) -> Result<(), String> {
        // the very box whose digits were shown, and no other at its address
        let mut talk = self.open(new.at, |who| *who == new.known_by)?;
        let (ed25519, ml_dsa_87) = new.known_by.as_text();
        let name = {
            let state = held(&self.state);
            let taken: BTreeSet<&str> = state
                .members
                .now()
                .into_iter()
                .map(|(_, member)| member.name.as_str())
                .collect();
            let free = (2_u32..).map(|number| format!("box-{number}"));
            free.into_iter()
                .find(|name| !taken.contains(name.as_str()))
                .unwrap_or_default()
        };
        let keys = Authority { ed25519, ml_dsa_87 };
        self.change(&Request::AddMember { name, keys })?;
        let told = self.authority_for(&new.id).and_then(|authority| {
            let members = held(&self.state).members.clone();
            talk.ask(&Ask::Join { members, authority })
        });
        if let Err(why) = told {
            // it may have the authority's key by now, so it is removed as any
            // other box is
            self.change(&Request::RemoveMember { id: new.id.clone() })?;
            return Err(why);
        }
        let mut state = held(&self.state);
        state.waiting.remove(&new.id);
        state.peers.insert(
            new.id.clone(),
            Peer {
                at: new.at,
                heard: Instant::now(),
                has_name: false,
                version: String::new(),
                well: None,
            },
        );
        Ok(())
    }

    /// Takes a box out of the cluster, and tells it if it is there.
    pub fn remove(&self, id: &str) -> Result<(), String> {
        let at = held(&self.state).peers.get(id).map(|peer| peer.at);
        self.change(&Request::RemoveMember { id: id.into() })?;
        // the others first, so that there is nobody left who would listen to it
        let others: Vec<Ipv4Addr> = {
            let state = held(&self.state);
            let up = state.peers.iter().filter(|(_, peer)| peer.heard.elapsed() < QUIET);
            up.filter(|(other, _)| *other != id).map(|(_, peer)| peer.at).collect()
        };
        for other in others {
            // one that cannot be reached hears it when it is back
            let _ = self.greet(other);
        }
        if let Some(at) = at {
            let only = |who: &KnownBy| who.id() == id;
            if let Ok(mut talk) = self.open(at, only) {
                let mut here = self.here();
                here.members = here.members.only(id);
                let _ = talk.ask(&Ask::Here(here));
            }
        }
        Ok(())
    }

    /// Copies an account to every other box that answers, or takes the
    /// copies away. It says which boxes have it afterwards, by id, and what
    /// went wrong with the others, by name.
    pub fn copy_account(&self, name: &str, had: &[String], take_away: bool) -> (Vec<String>, Vec<String>) {
        let others: Vec<(String, String, Option<Ipv4Addr>)> = {
            let state = held(&self.state);
            let others = state.members.now().into_iter().filter(|(id, _)| *id != self.id);
            let at = |id: &str| {
                let peer = state.peers.get(id).filter(|peer| peer.heard.elapsed() < QUIET);
                peer.map(|peer| peer.at)
            };
            others
                .map(|(id, member)| (id.to_string(), member.name.clone(), at(id)))
                .collect()
        };
        let (mut have, mut failed) = (Vec::new(), Vec::new());
        for (id, box_name, at) in others {
            let has = had.contains(&id);
            if take_away && !has {
                continue;
            }
            let done = at.ok_or_else(|| "it does not answer".to_string()).and_then(|at| {
                let ask = if take_away {
                    Ask::DropAccount { name: name.into() }
                } else {
                    let copy = Request::CopyOfAccount {
                        name: name.into(),
                        to: id.clone(),
                    };
                    match self.door.ask(&copy)? {
                        Response::AccountCopy { account } => Ask::TakeAccount(account),
                        _ => return Err(crate::asks::NOT_AN_ANSWER.into()),
                    }
                };
                let known = |who: &KnownBy| who.id() == id;
                self.open(at, known)?.ask(&ask).map(drop)
            });
            match done {
                Ok(()) if take_away => {}
                Ok(()) => have.push(id),
                Err(why) => {
                    // what was there before is there still
                    if has {
                        have.push(id);
                    }
                    failed.push(format!("{box_name}: {why}"));
                }
            }
        }
        (have, failed)
    }

    pub fn rename(&self, id: &str, name: &str) -> Result<(), String> {
        self.change(&Request::RenameMember {
            id: id.into(),
            name: name.into(),
        })
    }

    // ---- every few seconds

    fn tick(self: &Arc<Self>) {
        self.around.who();
        if let Err(why) = self.refresh() {
            eprintln!("pipeos: how the cluster is, is not known: {why}");
            return;
        }
        self.decide();
        self.call_to_count();
        let around = self.around.now();
        let (claimed, others, strangers) = {
            let state = held(&self.state);
            let others: Vec<(String, Option<Ipv4Addr>)> = state
                .members
                .now()
                .into_iter()
                .filter(|(id, _)| *id != self.id)
                .map(|(id, _)| (id.to_string(), state.peers.get(id).map(|peer| peer.at)))
                .collect();
            let known: BTreeSet<Ipv4Addr> = others.iter().filter_map(|(_, at)| *at).collect();
            let strangers: Vec<_> = around.into_iter().filter(|(ip, _)| !known.contains(ip)).collect();
            (state.claimed, others, strangers)
        };
        for at in others.iter().filter_map(|(_, at)| *at) {
            let _ = self.on_a_thread(move |boxes| boxes.greet(at));
        }
        // a member whose address is not known, or is not its own any more
        let missing = {
            let state = held(&self.state);
            others
                .iter()
                .any(|(id, _)| state.peers.get(id).is_none_or(|peer| peer.heard.elapsed() > 2 * EVERY))
        };
        for (at, word) in strangers {
            match word {
                Word::Here if missing => self.on_a_thread(move |boxes| boxes.greet(at)),
                Word::Waits { .. } if claimed => self.on_a_thread(move |boxes| boxes.meet(at)),
                _ => false,
            };
        }
        let mut state = held(&self.state);
        state
            .waiting
            .retain(|_, one| one.seen.elapsed() < 4 * EVERY && one.began.elapsed() < DIGITS_LAST);
        state.askers.retain(|asker| asker.when.elapsed() < DIGITS_LAST);
        state.compares.retain(|(_, when)| when.elapsed() < DIGITS_LAST);
    }

    fn on_a_thread(self: &Arc<Self>, work: impl FnOnce(&Arc<Boxes>) -> Result<(), String> + Send + 'static) -> bool {
        let boxes = self.clone();
        // a box that does not answer is no news: it is shown as such
        thread::Builder::new().spawn(move || work(&boxes)).is_ok()
    }

    /// Reads what `pipeosd` has.
    fn refresh(&self) -> Result<(), String> {
        let Response::Accounts { accounts, .. } = self.door.ask(&Request::Accounts {})? else {
            return Err(NOT_AN_ANSWER.into());
        };
        let Response::Name { name } = self.door.ask(&Request::Name {})? else {
            return Err(NOT_AN_ANSWER.into());
        };
        self.change(&Request::Cluster {})?;
        let mut state = held(&self.state);
        state.claimed = !accounts.is_empty();
        state.box_name = name;
        state.known = true;
        Ok(())
    }

    /// Has the list or the authority changed, and knows how they are then.
    fn change(&self, request: &Request) -> Result<(), String> {
        let _one = held(&self.asking);
        self.take_in(&self.door.ask(request)?)
    }

    fn take_in(&self, answer: &Response) -> Result<(), String> {
        let Response::Cluster { members, authority, .. } = answer else {
            return Err(NOT_AN_ANSWER.into());
        };
        let mut state = held(&self.state);
        state.members.clone_from(members);
        state.authority.clone_from(authority);
        state.peers.retain(|id, _| members.get(id).is_some());
        Ok(())
    }

    /// Whether this box has the name `pipeos.local`, as things are now.
    fn decide(&self) {
        let now = self.began.elapsed();
        let free = now >= LISTEN_FIRST && self.around.name_is_free();
        let mut state = held(&self.state);
        let state = &mut *state;
        let order: Vec<&str> = state.members.now().into_iter().map(|(id, _)| id).collect();
        if state.claimed || order.len() > 1 {
            state.said = state.name.decide(&order, now);
            state.has_name = state.said.is_some();
        } else {
            state.said = None;
            state.has_name = free;
        }
    }

    fn names(&self) -> BTreeSet<String> {
        let state = held(&self.state);
        let shared = state.has_name.then(|| "pipeos".to_string());
        state.box_name.iter().cloned().chain(shared).collect()
    }

    fn word(&self) -> Option<Word> {
        let state = held(&self.state);
        state.known.then(|| {
            if state.claimed || state.members.now().len() > 1 {
                Word::Here
            } else {
                Word::Waits {
                    has_name: state.has_name,
                }
            }
        })
    }

    fn here(&self) -> Here {
        let state = held(&self.state);
        Here {
            said: state.said,
            members: state.members.clone(),
            authority: state.authority.clone(),
            version: release::Version::built_as_text(),
            well: state.well,
        }
    }

    /// The authority, for another member.
    fn authority_for(&self, id: &str) -> Result<door::SharedAuthority, String> {
        match self.door.ask(&Request::SharedAuthority { to: id.into() })? {
            Response::SharedAuthority { authority } => Ok(authority),
            _ => Err(NOT_AN_ANSWER.into()),
        }
    }

    // ---- opening a link

    fn open(&self, at: Ipv4Addr, known: impl Fn(&KnownBy) -> bool) -> Result<Talk, String> {
        let stream =
            TcpStream::connect_timeout(&SocketAddr::from((at, PORT)), TO_CONNECT).map_err(|e| e.to_string())?;
        // what is asked is one line, sent at once
        stream.set_nodelay(true).map_err(|e| e.to_string())?;
        let stream = Timed::new(stream, Instant::now() + TO_ANSWER);
        Ok(Talk::over(
            Link::open(&self.me, stream, known).map_err(|e| e.to_string())?,
        ))
    }

    /// Says to a member that this box is here, and hears how it is.
    fn greet(&self, at: Ipv4Addr) -> Result<(), String> {
        let members = held(&self.state).members.clone();
        let mut talk = self.open(at, |who| members.get(&who.id()).is_some())?;
        let Told::Here(here) = talk.ask(&Ask::Here(self.here()))? else {
            return Err(NOT_AN_ANSWER.into());
        };
        let other_authority = here.authority != held(&self.state).authority;
        let from = talk.link.peer().id();
        self.heard(&from, at, here)?;
        if other_authority
            && held(&self.state).members.get(&from).is_some()
            && let Told::Authority(authority) = talk.ask(&Ask::Authority {})?
        {
            self.change(&Request::TakeAuthority { from, authority })?;
        }
        Ok(())
    }

    /// Takes in what a member said about itself.
    fn heard(&self, from: &str, at: Ipv4Addr, here: Here) -> Result<(), String> {
        if here.members != held(&self.state).members {
            self.change(&Request::MergeMembers {
                from: from.into(),
                members: here.members,
            })?;
        }
        let now = self.began.elapsed();
        let mut state = held(&self.state);
        if state.members.get(from).is_some() {
            state.name.heard(from, here.said, now);
            state.peers.insert(
                from.into(),
                Peer {
                    at,
                    heard: Instant::now(),
                    has_name: here.said.is_some(),
                    version: here.version.chars().take(40).collect(),
                    well: here.well,
                },
            );
        }
        Ok(())
    }

    /// Works out six digits with a box that waits, once, and lists it.
    fn meet(&self, at: Ipv4Addr) -> Result<(), String> {
        {
            let mut state = held(&self.state);
            if let Some(one) = state.waiting.values_mut().find(|one| one.at == at) {
                one.seen = Instant::now();
                return Ok(());
            }
            if state.waiting.len() >= MOST_WAITING {
                return Ok(());
            }
        }
        self.may_compare(at)?;
        let mut talk = self.open(at, |_| true)?;
        let mine = password::token().map_err(|e| e.to_string())?;
        let compare = Ask::Compare {
            commitment: talk::commitment(&mine),
        };
        let Told::Number { number, model } = talk.ask(&compare)? else {
            return Err(NOT_AN_ANSWER.into());
        };
        let Told::Compared {} = talk.ask(&Ask::Reveal { number: mine.clone() })? else {
            return Err(NOT_AN_ANSWER.into());
        };
        let known_by = talk.link.peer();
        let digits = talk::digits(&talk.link.tied(), &self.me.known_by(), &known_by, (&mine, &number));
        let one = Waiting {
            id: known_by.id(),
            model: model.chars().filter(|c| !c.is_control()).take(60).collect(),
            digits,
            at,
            known_by,
            began: Instant::now(),
            seen: Instant::now(),
        };
        held(&self.state).waiting.insert(one.id.clone(), one);
        Ok(())
    }

    // ---- answering a link

    fn listen(self: Arc<Self>, at: &TcpListener) {
        loop {
            let Ok((stream, SocketAddr::V4(from))) = at.accept() else {
                thread::sleep(Duration::from_millis(100));
                continue;
            };
            let from = *from.ip();
            let a_member = held(&self.state).peers.values().any(|peer| peer.at == from);
            {
                let mut links = held(&self.links);
                let all: usize = links.1.values().sum();
                let room = if a_member { LINKS } else { LINKS - FOR_MEMBERS };
                let its = links.1.get(&from).copied().unwrap_or(0);
                if all >= room || its >= LINKS_EACH || !a_member && !links.0.allows(IpAddr::V4(from)) {
                    continue;
                }
                links.1.insert(from, its + 1);
            }
            let boxes = self.clone();
            let served = thread::Builder::new().spawn(move || {
                let _ = boxes.converse(stream, from);
                boxes.link_ended(from);
            });
            if served.is_err() {
                self.link_ended(from);
            }
        }
    }

    fn link_ended(&self, from: Ipv4Addr) {
        let mut links = held(&self.links);
        let left = links.1.get(&from).map_or(0, |its| its.saturating_sub(1));
        if left == 0 {
            links.1.remove(&from);
        } else {
            links.1.insert(from, left);
        }
    }

    /// Whether digits may be begun once more, which counts as a time.
    fn may_compare(&self, from: Ipv4Addr) -> Result<(), String> {
        let mut state = held(&self.state);
        state.compares.retain(|(_, when)| when.elapsed() < DIGITS_LAST);
        let its = state.compares.iter().filter(|(at, _)| *at == from).count();
        if state.compares.len() >= COMPARES || its >= COMPARES_EACH {
            return Err("that was too often, try again in ten minutes".into());
        }
        state.compares.push((from, Instant::now()));
        Ok(())
    }

    /// Whether this box waits to be accepted.
    fn waits(&self) -> bool {
        let state = held(&self.state);
        state.known && !state.claimed && state.members.now().len() == 1
    }

    fn converse(&self, stream: TcpStream, from: Ipv4Addr) -> io::Result<()> {
        stream.set_nodelay(true)?;
        let stream = Timed::new(stream, Instant::now() + TO_ANSWER);
        let waits = self.waits();
        // a box that was removed is heard too: it is told that it was
        let listed = held(&self.state).members.clone();
        let is_listed = |who: &KnownBy| listed.all().any(|(id, _)| id == who.id());
        let mut talk = Talk::over(Link::accept(&self.me, stream, |who| waits || is_listed(who))?);
        let peer = talk.link.peer().id();
        // the digits being worked out on this link
        let mut comparing: Option<(String, String)> = None;
        loop {
            let ask: Ask = match talk.hear() {
                Ok(ask) => ask,
                Err(e) if e.kind() == io::ErrorKind::InvalidData => {
                    return talk.say(&Told::No {
                        why: "that is not something one box may ask another".into(),
                    });
                }
                Err(_) => return Ok(()),
            };
            let is_a_member = || held(&self.state).members.get(&peer).is_some();
            let told = match ask {
                Ask::Count(piece) if is_a_member() => self.count_for(&mut talk, piece),
                ask => self.told(ask, &talk.link, from, &mut comparing),
            };
            // anyone else has had all the time there is, and so has a member
            // that was removed meanwhile
            if is_a_member() {
                talk.link.set_until(Instant::now() + TO_ANSWER);
            }
            talk.say(&told.unwrap_or_else(|why| Told::No { why }))?;
        }
    }

    /// The answer to one question. Which questions a box may ask depends on
    /// what it is: this is the whole table.
    fn told(
        &self,
        ask: Ask,
        link: &Link,
        from: Ipv4Addr,
        comparing: &mut Option<(String, String)>,
    ) -> Result<Told, String> {
        let peer = link.peer();
        let id = peer.id();
        let (member, removed) = {
            let state = held(&self.state);
            (state.members.get(&id).is_some(), state.members.was_removed(&id))
        };
        match ask {
            Ask::Here(here) if member => {
                self.heard(&id, from, here)?;
                Ok(Told::Here(self.here()))
            }
            Ask::Here(_) if removed => Ok(Told::Here(Here {
                said: None,
                members: held(&self.state).members.only(&id),
                authority: String::new(),
                version: String::new(),
                well: None,
            })),
            Ask::Authority {} if member => Ok(Told::Authority(self.authority_for(&id)?)),
            // whether it is a member still, pipeosd looks at again
            Ask::TakeAccount(account) if member => {
                self.door.ask(&Request::TakeAccount { from: id, account })?;
                Ok(Told::Done {})
            }
            Ask::DropAccount { name } if member => {
                self.door.ask(&Request::DropAccount { from: id, name })?;
                Ok(Told::Done {})
            }
            Ask::Compare { commitment } if self.waits() => {
                self.may_compare(from)?;
                let number = password::token().map_err(|e| e.to_string())?;
                *comparing = Some((commitment, number.clone()));
                // read once: whoever asks is a stranger
                let model = self
                    .model
                    .get_or_init(|| match self.door.ask(&Request::HardwareFacts {}) {
                        Ok(Response::HardwareFacts { model: Some(model), .. }) => model,
                        _ => "A box".into(),
                    });
                let model = model.clone();
                Ok(Told::Number { number, model })
            }
            Ask::Reveal { number } if self.waits() => {
                let (commitment, mine) = comparing.take().ok_or("there is nothing to compare")?;
                if talk::commitment(&number) != commitment {
                    return Err("that is not the number that was promised".into());
                }
                let digits = talk::digits(&link.tied(), &peer, &self.me.known_by(), (&number, &mine));
                {
                    let mut state = held(&self.state);
                    // one for each address: keys cost nothing to make
                    state
                        .askers
                        .retain(|asker| asker.at != from && asker.when.elapsed() < DIGITS_LAST);
                    if state.askers.len() >= MOST_ASKERS {
                        return Err("too many boxes have asked this one".into());
                    }
                    state.askers.push(Asker {
                        at: from,
                        known_by: peer,
                        digits,
                        when: Instant::now(),
                    });
                }
                let _ = self.door.ask(&Request::ShowDigits { digits });
                Ok(Told::Compared {})
            }
            Ask::Join { members, authority } if self.waits() => {
                let met = held(&self.state)
                    .askers
                    .iter()
                    .any(|asker| asker.known_by == peer && asker.when.elapsed() < DIGITS_LAST);
                if !met || members.get(&id).is_none() {
                    return Err("this box has not worked out its digits with that one".into());
                }
                self.change(&Request::Join { members, authority })?;
                let mut state = held(&self.state);
                state.askers.clear();
                state.has_name = false;
                state.said = None;
                // it listens before it would take the name
                state.name = Name::new(&self.id, self.began.elapsed());
                Ok(Told::Joined {})
            }
            _ => Err("that is not something this box may ask".into()),
        }
    }
}

fn identity(door: &Asks) -> Result<Identity, String> {
    let Response::Identity { ed25519, ml_dsa_87 } = door.ask(&Request::Identity {})? else {
        return Err(NOT_AN_ANSWER.into());
    };
    let seed = |text: &str| {
        password::unhex(text)
            .and_then(|seed| seed.try_into().ok())
            .ok_or("the keys are damaged")
    };
    Identity::from_seeds(&seed(ed25519.text())?, &seed(ml_dsa_87.text())?).map_err(|e| e.to_string())
}
