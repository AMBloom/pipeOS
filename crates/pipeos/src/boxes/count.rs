//! The measurement of a cluster (#549): the record gaps between the primes
//! below a limit, found first by this box alone and then by every box that
//! is up. Who is asked for which piece, and what becomes of it, is here; the
//! sieving itself is in `sieve`.
//!
//! The box it was started on gives the pieces out, one at a time to each
//! box, over a link to each. A box that sieves says every second that it
//! still does. One that is quiet for longer is lost, and its piece goes to
//! another. If the box that gives the pieces out stops, the run is over.
//!
//! What is measured is how well the boxes share out plain computing, and
//! nothing about their network or their storage. It is the same work each
//! time, so that two clusters can be compared: [`VERSION`] changes when the
//! work does.

use std::collections::{BTreeMap, BTreeSet};
use std::net::Ipv4Addr;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use cluster::QUIET;

use super::sieve::{self, Found, Gap, Piece, Run};
use super::talk::{Ask, Talk, Told};
use super::{Boxes, TO_ANSWER, held};

/// Which work this is. 0: the limit is not settled, and is settled on the
/// boxes it is for; no two results of version 0 are to be compared.
pub const VERSION: u32 = 0;

/// The limit that is measured, and a smaller one to try it out with.
pub const STANDARD: u64 = 100_000_000_000;
pub const SHORT: u64 = 10_000_000_000;

/// How long a box that failed at a piece is not given another, and after
/// how many times it gets none for the rest of the run: a box that cannot
/// do it (another version, say) would else be asked without end, and could
/// keep taking the last piece from those that can.
const REST: Duration = Duration::from_secs(10);
const FAILS: u32 = 3;

/// The largest number, and the largest piece, a box sieves for another.
const LARGEST: u64 = 1_000_000_000_000;
const LARGEST_PIECE: u64 = 1 << 33;

/// How many pieces a count is cut into, enough that no box waits long for the
/// last one; and the smallest, so that a box counts for longer than it takes
/// to ask it.
const PIECES: u64 = 250;
const SMALLEST_PIECE: u64 = 100_000_000;

/// How often a box says that it still counts, and how long it may say nothing.
const STILL: Duration = Duration::from_secs(1);
const LOST: Duration = Duration::from_secs(5);

/// The longest a box may take over one piece, whatever it says meanwhile: far
/// more than the slowest box needs for the largest.
const ONE_PIECE: Duration = Duration::from_secs(120);

/// How long to leave a box that counts something else, before it is asked
/// again; and how long a link is kept with nothing to ask.
const BUSY: Duration = Duration::from_millis(500);
const IDLE: Duration = Duration::from_secs(2);

/// What came of asking for a piece.
enum Came {
    Found(Found),
    /// The box counts for somebody else: the piece goes to another.
    Busy,
}

/// The results that are remembered.
const REMEMBERED: usize = 5;

/// A run: this box alone, or every box.
#[derive(Debug)]
pub struct Counting {
    /// So that what comes for an earlier run is not taken for this one.
    number: u64,
    /// The number the measurement began with: it has two runs.
    first: u64,
    limit: u64,
    run: Run,
    /// The boxes that take part, by id, with their names.
    boxes: BTreeMap<String, String>,
    /// How long this box took alone, once that is known: every box is at it
    /// then. Before, this box is, alone.
    alone: Option<Duration>,
    /// The boxes that have a piece now.
    at_work: BTreeSet<String>,
    lost: BTreeSet<String>,
    /// When a box last failed at a piece, and how often in this run: it is
    /// left alone for a while after each, and for good after [`FAILS`].
    failed: BTreeMap<String, (Instant, u32)>,
    /// From the first piece given out.
    began: Option<Instant>,
    /// Whether this box had other work when it began.
    busy: bool,
}

/// What a page says about a run.
#[derive(Debug, Clone)]
pub struct CountShown {
    pub limit: u64,
    /// Whether every box is at it; before that, this box alone.
    pub together: bool,
    /// From 0 to 1.
    pub progress: f64,
    pub shares: Vec<Share>,
    /// The pieces in order, each with the place of its box in `shares`.
    pub pieces: Vec<Option<usize>>,
    pub took: Duration,
}

/// One box's part in a run.
#[derive(Debug, Clone)]
pub struct Share {
    pub name: String,
    pub pieces: usize,
    pub lost: bool,
}

/// A measurement that came to its end.
#[derive(Debug, Clone)]
pub struct Measured {
    /// Which run it was, as [`Boxes::begin_count`] said.
    pub number: u64,
    pub limit: u64,
    pub boxes: usize,
    pub alone: Duration,
    pub together: Duration,
    /// How long the pieces took to join: the part that one box does alone
    /// however many there are. It is part of `together`.
    pub joining: Duration,
    pub primes: u64,
    pub records: Vec<Gap>,
    /// Whether the count and every record gap are the published ones.
    pub right: bool,
    pub busy: bool,
    /// As at the end of the run with every box.
    pub shares: Vec<Share>,
    pub pieces: Vec<Option<usize>>,
}

impl Measured {
    /// How many times faster every box was than one.
    pub fn faster(&self) -> f64 {
        self.alone.as_secs_f64() / self.together.as_secs_f64().max(0.001)
    }

    /// The result in one line, to hold beside another cluster's.
    pub fn line(&self) -> String {
        let power = self.limit.checked_ilog10().unwrap_or(0);
        format!(
            "pipeOS record gaps, version {VERSION}: below 10^{power}, {} {}, alone {:.1} s, together {:.1} s, {:.2} times faster, joining {:.1} ms, {}{}",
            self.boxes,
            if self.boxes == 1 { "box" } else { "boxes" },
            self.alone.as_secs_f64(),
            self.together.as_secs_f64(),
            self.faster(),
            self.joining.as_secs_f64() * 1000.0,
            if self.right { "right" } else { "WRONG" },
            if self.busy { ", the box had other work" } else { "" },
        )
    }
}

impl Counting {
    fn new(number: u64, first: u64, limit: u64, alone: Option<Duration>) -> Self {
        Counting {
            number,
            first,
            limit,
            run: Run::new(limit, (limit / PIECES).max(SMALLEST_PIECE)),
            boxes: BTreeMap::new(),
            alone,
            at_work: BTreeSet::new(),
            lost: BTreeSet::new(),
            failed: BTreeMap::new(),
            began: None,
            busy: has_other_work(),
        }
    }

    fn shares(&self) -> (Vec<Share>, Vec<Option<usize>>) {
        let shares = self.run.shares();
        let share = |(id, name): (&String, &String)| {
            let pieces = shares.get(id.as_str()).copied().unwrap_or(0);
            Share {
                name: name.clone(),
                pieces,
                lost: self.lost.contains(id),
            }
        };
        let place = |who: Option<&str>| who.and_then(|who| self.boxes.keys().position(|id| id == who));
        (
            self.boxes.iter().map(share).collect(),
            self.run.who().map(|(_, who)| place(who)).collect(),
        )
    }

    fn shown(&self) -> CountShown {
        let (shares, pieces) = self.shares();
        CountShown {
            limit: self.limit,
            together: self.alone.is_some(),
            progress: self.run.progress(),
            shares,
            pieces,
            took: self.began.map_or(Duration::ZERO, |began| began.elapsed()),
        }
    }
}

/// Whether the box has more to do than this: the run goes after everything
/// else, so its time says little then.
fn has_other_work() -> bool {
    let load = std::fs::read_to_string("/proc/loadavg").unwrap_or_default();
    let load: f64 = load.split(' ').next().and_then(|one| one.parse().ok()).unwrap_or(0.0);
    load > thread::available_parallelism().map_or(1.0, |cores| cores.get() as f64) / 2.0
}

impl Boxes {
    /// Begins a measurement below `limit`: this box alone, and then every
    /// box that is up.
    pub fn begin_count(self: &Arc<Self>, limit: u64) -> Result<u64, String> {
        if ![STANDARD, SHORT].contains(&limit) {
            return Err("that is not one of the limits".into());
        }
        let number = {
            let mut counts = held(&self.counts);
            if counts.now.is_some() {
                return Err("it is running already".into());
            }
            counts.number += 1;
            counts.now = Some(Counting::new(counts.number, counts.number, limit, None));
            counts.number
        };
        self.call_to_count();
        Ok(number)
    }

    /// Stops what is running. What other boxes are sieving they finish,
    /// which is a piece each.
    pub fn stop_count(&self) {
        held(&self.counts).now = None;
    }

    /// What runs now, and the results so far, the last one first.
    pub fn count_now(&self) -> (Option<CountShown>, Vec<Measured>) {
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
                let Some(now) = counts.now.as_mut() else {
                    return;
                };
                let rests = |&(at, times): &(Instant, u32)| times >= FAILS || at.elapsed() < REST;
                if now.alone.is_none() && id != self.id
                    || now.failed.get(&id).is_some_and(rests)
                    || !now.at_work.insert(id.clone())
                {
                    continue;
                }
                now.boxes.insert(id.clone(), name);
                now.number
            };
            let member = id.clone();
            let begun = self.on_a_thread(move |boxes| {
                let done = boxes.give_out(number, &id, at);
                {
                    let mut counts = held(&boxes.counts);
                    if let Some(now) = counts.now.as_mut().filter(|now| now.number == number) {
                        now.at_work.remove(&id);
                        if done.is_err() {
                            now.run.lost(&id);
                            let failed = now.failed.entry(id.clone()).or_insert((Instant::now(), 0));
                            *failed = (Instant::now(), failed.1 + 1);
                            now.lost.insert(id);
                        }
                    }
                }
                // this box alone is done, and now every box: at once
                boxes.call_to_count();
                done
            });
            if !begun && let Some(now) = held(&self.counts).now.as_mut() {
                now.at_work.remove(&member);
            }
        }
    }

    /// Gives one box a piece after another until there are none.
    fn give_out(&self, number: u64, id: &str, at: Option<Ipv4Addr>) -> Result<(), String> {
        let at = at.filter(|_| id != self.id);
        let mut talk = None;
        let mut last = Instant::now();
        loop {
            let piece = {
                let mut counts = held(&self.counts);
                let Some(now) = counts.now.as_mut().filter(|now| now.number == number) else {
                    return Ok(());
                };
                if now.run.is_done() {
                    return Ok(());
                }
                let piece = now.run.take(id);
                if piece.is_some() {
                    now.began.get_or_insert_with(Instant::now);
                }
                piece
            };
            let Some(piece) = piece else {
                // the last pieces are out, and one may come back
                thread::sleep(Duration::from_millis(100));
                if last.elapsed() > IDLE {
                    // the other end would close it soon
                    talk = None;
                }
                continue;
            };
            let came = match at {
                None => self.count_own(number, piece)?,
                Some(at) => {
                    let mut open = match talk.take() {
                        Some(open) => open,
                        None => self.open(at, |who| who.id() == id)?,
                    };
                    let came = self.ask_for(&mut open, number, piece)?;
                    talk = Some(open);
                    came
                }
            };
            last = Instant::now();
            match came {
                Came::Found(found) => self.sieved(number, id, piece, found),
                Came::Busy => {
                    if let Some(now) = held(&self.counts).now.as_mut().filter(|now| now.number == number) {
                        now.run.lost(id);
                    }
                    thread::sleep(BUSY);
                }
            }
        }
    }

    fn sieved(&self, number: u64, id: &str, piece: Piece, found: Found) {
        let others = held(&self.state).members.now().len() > 1;
        let mut counts = held(&self.counts);
        let Some(now) = counts.now.as_mut().filter(|now| now.number == number) else {
            return;
        };
        now.run.sieved(id, piece, found);
        now.lost.remove(id);
        let (Some(began), true) = (now.began, now.run.is_done()) else {
            return;
        };
        let joining = Instant::now();
        let Some(found) = now.run.joined() else {
            return;
        };
        let (joining, took) = (joining.elapsed(), began.elapsed());
        if now.alone.is_none() && others {
            // and now with every box
            let (limit, first, number) = (now.limit, now.first, number + 1);
            counts.number = number;
            counts.now = Some(Counting::new(number, first, limit, Some(took)));
            return;
        }
        let (shares, pieces) = now.shares();
        let measured = Measured {
            number: now.first,
            limit: now.limit,
            boxes: now.run.shares().len(),
            alone: now.alone.unwrap_or(took),
            together: took,
            joining,
            primes: found.primes,
            right: sieve::published(now.limit) == Some(found.primes)
                && found.records == sieve::published_gaps(now.limit),
            records: found.records,
            busy: now.busy,
            shares,
            pieces,
        };
        counts.now = None;
        counts.before.insert(0, measured);
        counts.before.truncate(REMEMBERED);
    }

    /// Counts a piece of this box's own count. It waits for one that another
    /// box asked for, and that box gets no other before this one's turn.
    fn count_own(&self, number: u64, piece: Piece) -> Result<Came, String> {
        self.own_waits.store(true, Ordering::SeqCst);
        while self.is_counting.swap(true, Ordering::SeqCst) {
            if !self.is_current(number) {
                self.own_waits.store(false, Ordering::SeqCst);
                return Err("the count was stopped".into());
            }
            thread::sleep(Duration::from_millis(20));
        }
        self.own_waits.store(false, Ordering::SeqCst);
        self.count_here(piece, || Ok(())).map(Came::Found)
    }

    fn is_current(&self, number: u64) -> bool {
        held(&self.counts).now.as_ref().is_some_and(|now| now.number == number)
    }

    /// Has another box count a piece, for as long as it says that it does.
    fn ask_for(&self, talk: &mut Talk, number: u64, piece: Piece) -> Result<Came, String> {
        let until = Instant::now() + ONE_PIECE;
        let mut told = talk.ask(&Ask::Count(piece))?;
        loop {
            match told {
                // what cannot be is no answer
                Told::Counted(found) if found.fits(piece) => return Ok(Came::Found(found)),
                Told::Busy {} => return Ok(Came::Busy),
                Told::StillCounting {} if Instant::now() < until && self.is_current(number) => {}
                Told::No { why } => return Err(why),
                _ => return Err("the box did not count its piece".into()),
            }
            talk.link.set_until(Instant::now() + LOST);
            told = talk.hear().map_err(|e| e.to_string())?;
        }
    }

    /// Counts a piece on this box, after everything else the box has to do:
    /// whoever calls it has set `is_counting`, so that there is one at a
    /// time. `still` is called every second while it lasts.
    fn count_here(&self, piece: Piece, mut still: impl FnMut() -> Result<(), String>) -> Result<Found, String> {
        let (says, hears) = mpsc::channel();
        let small = self.small.clone();
        let busy = self.is_counting.clone();
        let began = thread::Builder::new().spawn(move || {
            go_last();
            let mut small = small.lock().unwrap_or_else(PoisonError::into_inner);
            let found = sieve::sieve(&mut small, piece);
            busy.store(false, Ordering::SeqCst);
            let _ = says.send(found);
        });
        if let Err(e) = began {
            self.is_counting.store(false, Ordering::SeqCst);
            return Err(e.to_string());
        }
        loop {
            match hears.recv_timeout(STILL) {
                Ok(found) => return Ok(found),
                Err(RecvTimeoutError::Timeout) => still()?,
                Err(RecvTimeoutError::Disconnected) => return Err("the count stopped".into()),
            }
        }
    }

    /// Counts a piece another member asked for, and tells it.
    pub(super) fn count_for(&self, talk: &mut Talk, piece: Piece) -> Result<Told, String> {
        if piece.from >= piece.to || piece.to > LARGEST || piece.to - piece.from > LARGEST_PIECE {
            return Err("that is not a piece of a count".into());
        }
        if self.own_waits.load(Ordering::SeqCst) || self.is_counting.swap(true, Ordering::SeqCst) {
            return Ok(Told::Busy {});
        }
        let found = self.count_here(piece, || {
            talk.link.set_until(Instant::now() + TO_ANSWER);
            talk.say(&Told::StillCounting {}).map_err(|e| e.to_string())
        })?;
        Ok(Told::Counted(found))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_result_is_one_line_that_says_which_work_it_was() {
        let measured = Measured {
            number: 1,
            limit: STANDARD,
            boxes: 4,
            alone: Duration::from_millis(41_230),
            together: Duration::from_millis(10_900),
            joining: Duration::from_micros(310),
            primes: 4_118_054_813,
            records: Vec::new(),
            right: true,
            busy: false,
            shares: Vec::new(),
            pieces: Vec::new(),
        };
        assert_eq!(
            measured.line(),
            format!(
                "pipeOS record gaps, version {VERSION}: below 10^11, 4 boxes, alone 41.2 s, together 10.9 s, \
                 3.78 times faster, joining 0.3 ms, right"
            )
        );
    }
}
