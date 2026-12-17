//! One count of primes over every box in the cluster (#549): who is asked for
//! which piece, and what becomes of it. The counting itself is in `sieve`.
//!
//! The box whose Owner pressed the button gives the pieces out, one at a time
//! to each box, over a link to each. A box that counts says every second that
//! it still does. One that is quiet for longer is lost, and its piece goes to
//! another. If the box that gives the pieces out stops, the count is over.

use std::collections::{BTreeMap, BTreeSet};
use std::net::Ipv4Addr;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use cluster::QUIET;

use super::sieve::{self, Piece, Run};
use super::talk::{Ask, Talk, Told};
use super::{Boxes, TO_ANSWER, held};

/// The counts an Owner may choose, and the largest a box does for another.
pub const LIMITS: [u64; 3] = [10_000_000_000, 100_000_000_000, 1_000_000_000_000];
const LARGEST_PIECE: u64 = 1 << 33;

/// How many pieces a count is cut into, enough that no box waits long for the
/// last one; and the smallest, so that a box counts for longer than it takes
/// to ask it.
const PIECES: u64 = 250;
const SMALLEST_PIECE: u64 = 100_000_000;

/// How often a box says that it still counts, and how long it may say nothing.
const STILL: Duration = Duration::from_secs(1);
const LOST: Duration = Duration::from_secs(5);

/// The counts that are remembered, to show one box's time beside four.
const REMEMBERED: usize = 5;

/// A count that is running, or the last one.
#[derive(Debug)]
pub struct Counting {
    /// So that what comes for an earlier count is not taken for this one.
    number: u64,
    limit: u64,
    run: Run,
    /// The boxes that take part, by id, with their names.
    boxes: BTreeMap<String, String>,
    only_this: bool,
    /// The boxes that have a piece now.
    at_work: BTreeSet<String>,
    lost: BTreeSet<String>,
    began: Instant,
    took: Option<Duration>,
}

/// What a page says about a count.
#[derive(Debug, Clone)]
pub struct CountShown {
    pub limit: u64,
    /// From 0 to 1.
    pub progress: f64,
    pub shares: Vec<Share>,
    pub total: Option<u64>,
    pub took: Duration,
    pub running: bool,
}

/// One box's part in a count.
#[derive(Debug, Clone)]
pub struct Share {
    pub name: String,
    pub pieces: usize,
    /// Of the whole count, from 0 to 1.
    pub part: f64,
    pub lost: bool,
}

/// A count that came to its end.
#[derive(Debug, Clone)]
pub struct Finished {
    pub limit: u64,
    pub boxes: usize,
    pub took: Duration,
    pub right: bool,
}

impl Counting {
    fn shown(&self) -> CountShown {
        let shares = self.run.shares();
        let share = |(id, name): (&String, &String)| {
            let pieces = shares.get(id.as_str()).copied().unwrap_or(0);
            Share {
                name: name.clone(),
                pieces,
                part: pieces as f64 / self.run.pieces().max(1) as f64,
                lost: self.lost.contains(id),
            }
        };
        CountShown {
            limit: self.limit,
            progress: self.run.progress(),
            shares: self.boxes.iter().map(share).collect(),
            total: self.run.total(),
            took: self.took.unwrap_or_else(|| self.began.elapsed()),
            running: self.took.is_none(),
        }
    }
}

impl Boxes {
    /// Begins a count below `limit`, on this box or on every box that is up.
    pub fn begin_count(self: &Arc<Self>, limit: u64, only_this: bool) -> Result<(), String> {
        if !LIMITS.contains(&limit) {
            return Err("that is not one of the counts".into());
        }
        {
            let mut counts = held(&self.counts);
            if counts.now.as_ref().is_some_and(|now| now.took.is_none()) {
                return Err("a count is running already".into());
            }
            counts.number += 1;
            counts.now = Some(Counting {
                number: counts.number,
                limit,
                run: Run::new(limit, (limit / PIECES).max(SMALLEST_PIECE)),
                boxes: BTreeMap::new(),
                only_this,
                at_work: BTreeSet::new(),
                lost: BTreeSet::new(),
                began: Instant::now(),
                took: None,
            });
        }
        self.call_to_count();
        Ok(())
    }

    /// Stops the count that is running. What other boxes are counting they
    /// finish, which is a piece each.
    pub fn stop_count(&self) {
        held(&self.counts).now = None;
    }

    /// The count that runs or ran last, and those before it.
    pub fn count_now(&self) -> (Option<CountShown>, Vec<Finished>) {
        let counts = held(&self.counts);
        (counts.now.as_ref().map(Counting::shown), counts.before.clone())
    }

    /// Gives work to every box that is up and has none: at the start, and
    /// every few seconds for boxes that came since.
    pub(super) fn call_to_count(self: &Arc<Self>) {
        let up: Vec<(String, String, Option<Ipv4Addr>)> = {
            let state = held(&self.state);
            let members = state.members.now().into_iter();
            let up = members.filter_map(|(id, member)| {
                let peer = state.peers.get(id).filter(|peer| peer.heard.elapsed() < QUIET);
                (id == self.id || peer.is_some())
                    .then(|| (id.to_string(), member.name.clone(), peer.map(|peer| peer.at)))
            });
            up.collect()
        };
        for (id, name, at) in up {
            let number = {
                let mut counts = held(&self.counts);
                let Some(now) = counts.now.as_mut().filter(|now| now.took.is_none()) else {
                    return;
                };
                if now.only_this && id != self.id || !now.at_work.insert(id.clone()) {
                    continue;
                }
                now.boxes.insert(id.clone(), name);
                now.number
            };
            self.on_a_thread(move |boxes| {
                let done = boxes.give_out(number, &id, at);
                let mut counts = held(&boxes.counts);
                if let Some(now) = counts.now.as_mut().filter(|now| now.number == number) {
                    now.at_work.remove(&id);
                    if done.is_err() {
                        now.run.lost(&id);
                        now.lost.insert(id);
                    }
                }
                done
            });
        }
    }

    /// Gives one box a piece after another until there are none.
    fn give_out(&self, number: u64, id: &str, at: Option<Ipv4Addr>) -> Result<(), String> {
        let mut talk = match at {
            Some(at) if id != self.id => Some(self.open(at, |who| who.id() == id)?),
            _ => None,
        };
        loop {
            let piece = {
                let mut counts = held(&self.counts);
                let Some(now) = counts.now.as_mut().filter(|now| now.number == number) else {
                    return Ok(());
                };
                if now.run.total().is_some() {
                    return Ok(());
                }
                now.run.take(id)
            };
            let Some(piece) = piece else {
                // the last pieces are out, and one may come back
                thread::sleep(Duration::from_millis(100));
                continue;
            };
            let primes = match &mut talk {
                Some(talk) => ask_for(talk, piece)?,
                None => self.count_here(piece, || Ok(()))?,
            };
            self.counted(number, id, piece, primes);
        }
    }

    fn counted(&self, number: u64, id: &str, piece: Piece, primes: u64) {
        let mut counts = held(&self.counts);
        let Some(now) = counts.now.as_mut().filter(|now| now.number == number) else {
            return;
        };
        now.run.counted(id, piece, primes);
        now.lost.remove(id);
        let Some(total) = now.run.total().filter(|_| now.took.is_none()) else {
            return;
        };
        let took = now.began.elapsed();
        now.took = Some(took);
        let finished = Finished {
            limit: now.limit,
            boxes: now.run.shares().len(),
            took,
            right: sieve::published(now.limit) == Some(total),
        };
        counts.before.insert(0, finished);
        counts.before.truncate(REMEMBERED);
    }

    /// Counts a piece on this box, after everything else the box has to do.
    /// `still` is called every second while it lasts.
    fn count_here(&self, piece: Piece, mut still: impl FnMut() -> Result<(), String>) -> Result<u64, String> {
        // one at a time, whoever asks
        if self.is_counting.swap(true, Ordering::SeqCst) {
            return Err("this box is counting already".into());
        }
        let (says, hears) = mpsc::channel();
        let small = self.small.clone();
        let busy = self.is_counting.clone();
        let began = thread::Builder::new().spawn(move || {
            go_last();
            let mut small = small.lock().unwrap_or_else(PoisonError::into_inner);
            let primes = sieve::count(&mut small, piece);
            busy.store(false, Ordering::SeqCst);
            let _ = says.send(primes);
        });
        if let Err(e) = began {
            self.is_counting.store(false, Ordering::SeqCst);
            return Err(e.to_string());
        }
        loop {
            match hears.recv_timeout(STILL) {
                Ok(primes) => return Ok(primes),
                Err(RecvTimeoutError::Timeout) => still()?,
                Err(RecvTimeoutError::Disconnected) => return Err("the count stopped".into()),
            }
        }
    }

    /// Counts a piece another member asked for, and tells it.
    pub(super) fn count_for(&self, talk: &mut Talk, piece: Piece) -> Result<Told, String> {
        if piece.from >= piece.to || piece.to > LIMITS[2] || piece.to - piece.from > LARGEST_PIECE {
            return Err("that is not a piece of a count".into());
        }
        let primes = self.count_here(piece, || {
            talk.link.set_until(Instant::now() + TO_ANSWER);
            talk.say(&Told::StillCounting {}).map_err(|e| e.to_string())
        })?;
        Ok(Told::Counted { primes })
    }
}

/// Has another box count a piece, for as long as it says that it does.
fn ask_for(talk: &mut Talk, piece: Piece) -> Result<u64, String> {
    let mut told = talk.ask(&Ask::Count(piece))?;
    loop {
        match told {
            Told::Counted { primes } => return Ok(primes),
            Told::StillCounting {} => {}
            Told::No { why } => return Err(why),
            _ => return Err("the box answered something else".into()),
        }
        talk.link.set_until(Instant::now() + LOST);
        told = talk.hear().map_err(|e| e.to_string())?;
    }
}

/// Puts this thread, and those it starts, behind everything else on the box.
#[allow(unsafe_code)]
fn go_last() {
    // SAFETY: it takes three numbers and touches no memory. On Linux, 0 is
    // the calling thread alone.
    unsafe {
        libc::setpriority(libc::PRIO_PROCESS, 0, 19);
    }
}
