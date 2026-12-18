//! The hello world of a cluster, and how its boxes are measured together:
//! the record gaps between primes (#549).
//!
//! The numbers below a limit are cut into pieces. A box sieves a piece by
//! itself, so any box can take any piece, and what is found is the same
//! whoever took which. From a piece come how many primes it has, its first
//! and last, and the gaps in it that are larger than every gap before them
//! in that piece. Which of those are records of the whole is only known
//! with the pieces in order, and a gap may lie across two of them: that is
//! [`join`], the one part of the work that cannot be shared out. This file
//! is the sieving and the bookkeeping; it knows nothing of networks.
//!
//! To sieve a piece a box needs the primes up to the square root of the
//! piece's end. It works those out once and keeps them ([`Small`]) for every
//! piece it takes after. Only odd numbers are looked at, a part of a piece at
//! a time that fits in the processor's nearest memory.

use std::collections::{BTreeMap, VecDeque};
use std::num::NonZeroUsize;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;

use serde::{Deserialize, Serialize};

/// The numbers from `from` up to and not including `to`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Piece {
    pub from: u64,
    pub to: u64,
}

/// How many primes there are below ten to this power, as published (OEIS
/// A006880). It is what a total is held against.
pub fn published(limit: u64) -> Option<u64> {
    Some(match limit {
        1_000_000 => 78_498,
        10_000_000 => 664_579,
        100_000_000 => 5_761_455,
        1_000_000_000 => 50_847_534,
        10_000_000_000 => 455_052_511,
        100_000_000_000 => 4_118_054_813,
        1_000_000_000_000 => 37_607_912_018,
        _ => return None,
    })
}

/// A gap between two primes that follow each other: the first of the two,
/// and how far the next one is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Gap {
    pub after: u64,
    pub size: u64,
}

/// What a sieve of some numbers found.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Found {
    pub primes: u64,
    /// The first and the last prime among them, if there is one.
    pub first: Option<u64>,
    pub last: Option<u64>,
    /// The gaps that are larger than every gap before them here, in order.
    pub records: Vec<Gap>,
}

/// The most records a piece can have: each is larger than the one before,
/// and below a million million no gap is as large as a thousand.
pub const MOST_RECORDS: usize = 512;

impl Found {
    fn largest(&self) -> u64 {
        self.records.last().map_or(0, |gap| gap.size)
    }

    /// Whether this can be what a sieve of `piece` found. What another box
    /// says is held against it before it is used.
    pub fn fits(&self, piece: Piece) -> bool {
        let inside = |prime: u64| piece.from <= prime && prime < piece.to;
        let ends = match (self.first, self.last) {
            (None, None) => self.primes == 0 && self.records.is_empty(),
            (Some(first), Some(last)) => inside(first) && inside(last) && first <= last && self.primes >= 1,
            _ => false,
        };
        let mut before = (self.first.unwrap_or(0), 0);
        let in_order = self.records.iter().all(|gap| {
            let fits = gap.after >= before.0
                && gap.size > before.1
                && gap
                    .after
                    .checked_add(gap.size)
                    .is_some_and(|next| Some(next) <= self.last);
            before = (gap.after.saturating_add(gap.size), gap.size);
            fits
        });
        ends && in_order && self.primes <= piece.to - piece.from && self.records.len() <= MOST_RECORDS
    }
}

/// What was found in some numbers and in those that come straight after
/// them, as one. The gap from the last prime of the one to the first of the
/// other is looked at here, and nowhere else.
pub fn join(mut all: Found, next: Found) -> Found {
    all.primes += next.primes;
    let Some(first) = next.first else {
        return all;
    };
    let across = all.last.map(|last| Gap {
        after: last,
        size: first - last,
    });
    for gap in across.into_iter().chain(next.records) {
        if gap.size > all.largest() {
            all.records.push(gap);
        }
    }
    all.first = all.first.or(next.first);
    all.last = next.last;
    all
}

/// The record gaps below a limit, as published (OEIS A002386 and A005250):
/// the prime each follows, and its size. Both primes are below the limit.
pub fn published_gaps(limit: u64) -> Vec<Gap> {
    const ALL: [(u64, u64); 50] = [
        (2, 1),
        (3, 2),
        (7, 4),
        (23, 6),
        (89, 8),
        (113, 14),
        (523, 18),
        (887, 20),
        (1129, 22),
        (1327, 34),
        (9551, 36),
        (15_683, 44),
        (19_609, 52),
        (31_397, 72),
        (155_921, 86),
        (360_653, 96),
        (370_261, 112),
        (492_113, 114),
        (1_349_533, 118),
        (1_357_201, 132),
        (2_010_733, 148),
        (4_652_353, 154),
        (17_051_707, 180),
        (20_831_323, 210),
        (47_326_693, 220),
        (122_164_747, 222),
        (189_695_659, 234),
        (191_912_783, 248),
        (387_096_133, 250),
        (436_273_009, 282),
        (1_294_268_491, 288),
        (1_453_168_141, 292),
        (2_300_942_549, 320),
        (3_842_610_773, 336),
        (4_302_407_359, 354),
        (10_726_904_659, 382),
        (20_678_048_297, 384),
        (22_367_084_959, 394),
        (25_056_082_087, 456),
        (42_652_618_343, 464),
        (127_976_334_671, 468),
        (182_226_896_239, 474),
        (241_160_624_143, 486),
        (297_501_075_799, 490),
        (303_371_455_241, 500),
        (304_599_508_537, 514),
        (416_608_695_821, 516),
        (461_690_510_011, 532),
        (614_487_453_523, 534),
        (738_832_927_927, 540),
    ];
    let below = ALL.iter().filter(|(after, size)| after + size < limit);
    below.map(|&(after, size)| Gap { after, size }).collect()
}

/// The odd primes found so far, in order: worked out once, used for every
/// piece.
#[derive(Debug, Default)]
pub struct Small {
    primes: Vec<u32>,
    up_to: u64,
}

impl Small {
    /// Makes sure every prime that a sieve of numbers below `end` needs is
    /// here. It does nothing when they already are.
    pub fn ready_for(&mut self, end: u64) {
        let need = end.isqrt() + 1;
        if need <= self.up_to {
            return;
        }
        // index i stands for the odd number 2i + 1
        let size = usize::try_from(need / 2 + 1).unwrap_or(usize::MAX);
        let mut struck = vec![false; size];
        self.primes.clear();
        for i in 1..size {
            if struck[i] {
                continue;
            }
            let prime = 2 * i + 1;
            self.primes.extend(u32::try_from(prime));
            for multiple in (prime * prime / 2..size).step_by(prime) {
                struck[multiple] = true;
            }
        }
        self.up_to = need;
    }
}

/// How many odd numbers are struck at a time: one byte each, and as many as
/// fit in the first-level memory of the processors a box has (32 KB).
const AT_ONCE: usize = 32 * 1024;

/// Sieves one stretch. `small` must be ready for its end.
fn sieve_stretch(small: &Small, piece: Piece) -> Found {
    let mut found = Found::default();
    if piece.from <= 2 && 2 < piece.to {
        // 2 is the one prime that is not odd
        (found.primes, found.first, found.last) = (1, Some(2), Some(2));
    }
    let first = piece.from.max(3) | 1;
    if first >= piece.to {
        return found;
    }
    let odd = (piece.to - first).div_ceil(2);
    // for each small prime, how far from `first` its next multiple is, in odd
    // numbers; a prime is first struck out at its own square
    let mut next = Vec::with_capacity(small.primes.len());
    for &prime in &small.primes {
        let prime = u64::from(prime);
        if prime * prime >= piece.to {
            break;
        }
        let mut multiple = first.next_multiple_of(prime);
        if multiple % 2 == 0 {
            multiple += prime;
        }
        next.push(((multiple.max(prime * prime) - first) / 2, prime));
    }
    let mut struck = vec![0_u8; AT_ONCE];
    let mut done = 0;
    while done < odd {
        let here = usize::try_from(odd - done).map_or(AT_ONCE, |left| left.min(AT_ONCE));
        let window = &mut struck[..here];
        window.fill(0);
        for (at, prime) in &mut next {
            let mut place = *at;
            while let Some(number) = usize::try_from(place).ok().and_then(|place| window.get_mut(place)) {
                *number = 1;
                place += *prime;
            }
            *at = place - here as u64;
        }
        found.primes += here as u64 - window.iter().map(|&number| u64::from(number)).sum::<u64>();
        gaps_in(&mut found, window, first + 2 * done);
        done += here as u64;
    }
    found
}

/// Takes in the primes of one window: `window[i]` is 0 where `base + 2i` is
/// prime. Only a gap larger than the largest so far is of interest, so from
/// a prime it looks that far ahead and then back: a prime found there is
/// the next to look from, with no need to see the ones between.
fn gaps_in(found: &mut Found, window: &[u8], base: u64) {
    let prime_at = |at: usize| base + 2 * at as u64;
    loop {
        let Some(last) = found.last else {
            let Some(at) = window.iter().position(|&struck| struck == 0) else {
                return;
            };
            (found.first, found.last) = (Some(prime_at(at)), Some(prime_at(at)));
            continue;
        };
        // the places after `last`, and the last of them that is no farther
        // than the largest gap: nothing between the two is a record
        let from = if last >= base {
            ((last - base) / 2 + 1) as usize
        } else {
            0
        };
        if from >= window.len() {
            return;
        }
        let near = (last + found.largest())
            .checked_sub(base)
            .map(|ahead| (ahead / 2) as usize);
        let mut after = from;
        if let Some(near) = near.filter(|near| *near >= from) {
            let to = near.min(window.len() - 1);
            if let Some(back) = window[from..=to].iter().rposition(|&struck| struck == 0) {
                found.last = Some(prime_at(from + back));
                continue;
            }
            if near >= window.len() {
                return;
            }
            after = near + 1;
        }
        let Some(ahead) = window[after..].iter().position(|&struck| struck == 0) else {
            return;
        };
        let prime = prime_at(after + ahead);
        found.records.push(Gap {
            after: last,
            size: prime - last,
        });
        found.last = Some(prime);
    }
}

/// Sieves a piece, on every processor the machine has.
pub fn sieve(small: &mut Small, piece: Piece) -> Found {
    small.ready_for(piece.to);
    let small = &*small;
    let workers = thread::available_parallelism().map_or(1, NonZeroUsize::get);
    // more stretches than workers, so that none waits long for the last
    let stretches = cut(
        piece,
        (piece.to.saturating_sub(piece.from) / (workers as u64 * 8)).max(1 << 20),
    );
    let next = AtomicU64::new(0);
    let found: Vec<OnceLock<Found>> = stretches.iter().map(|_| OnceLock::new()).collect();
    thread::scope(|scope| {
        let work = || {
            while let Some(number) = usize::try_from(next.fetch_add(1, Ordering::Relaxed))
                .ok()
                .filter(|number| *number < stretches.len())
            {
                let _ = found[number].set(sieve_stretch(small, stretches[number]));
            }
        };
        for _ in 1..workers {
            // with fewer it takes longer, and is as right
            let _ = thread::Builder::new().spawn_scoped(scope, work);
        }
        work();
    });
    // in order: a gap may lie across two stretches
    let found = found.into_iter().map(|one| one.into_inner().unwrap_or_default());
    found.fold(Found::default(), join)
}

/// Cuts the numbers of a piece into pieces of `size`, the last one smaller.
fn cut(whole: Piece, size: u64) -> Vec<Piece> {
    let mut pieces = Vec::new();
    let mut from = whole.from;
    while from < whole.to {
        let to = from.saturating_add(size).min(whole.to);
        pieces.push(Piece { from, to });
        from = to;
    }
    pieces
}

/// One count over several boxes: which pieces are waiting, who has which,
/// and what came back. A box is known by its id.
#[derive(Debug)]
pub struct Run {
    limit: u64,
    waiting: VecDeque<Piece>,
    out: BTreeMap<Piece, String>,
    done: BTreeMap<Piece, (String, Found)>,
}

impl Run {
    /// A count of the primes below `limit`, in pieces of `size`.
    pub fn new(limit: u64, size: u64) -> Self {
        let whole = Piece { from: 0, to: limit };
        Run {
            limit,
            waiting: cut(whole, size.max(1)).into(),
            out: BTreeMap::new(),
            done: BTreeMap::new(),
        }
    }

    /// The next piece, for this box to count.
    pub fn take(&mut self, member: &str) -> Option<Piece> {
        let piece = self.waiting.pop_front()?;
        self.out.insert(piece, member.into());
        Some(piece)
    }

    /// What a box found in a piece it took. An answer for a piece that is
    /// not that box's, because it was given up for lost and the piece went to
    /// another, is not used: no piece is ever taken in twice.
    pub fn sieved(&mut self, member: &str, piece: Piece, found: Found) -> bool {
        if self.out.get(&piece).is_none_or(|who| who != member) {
            return false;
        }
        self.out.remove(&piece);
        self.done.insert(piece, (member.into(), found));
        true
    }

    /// Whether every piece is in.
    pub fn is_done(&self) -> bool {
        self.waiting.is_empty() && self.out.is_empty()
    }

    /// Everything that was found, as one: the pieces joined in order. It is
    /// the part of the work that one box does alone.
    pub fn joined(&self) -> Option<Found> {
        let found = self.done.values().map(|(_, found)| found.clone());
        self.is_done().then(|| found.fold(Found::default(), join))
    }

    /// Who sieved which piece, in order.
    pub fn who(&self) -> impl Iterator<Item = (Piece, Option<&str>)> {
        let done = self
            .done
            .iter()
            .map(|(piece, (member, _))| (*piece, Some(member.as_str())));
        let mut all: Vec<_> = done.collect();
        all.extend(self.out.keys().chain(&self.waiting).map(|piece| (*piece, None)));
        all.sort();
        all.into_iter()
    }

    /// A box is gone: the pieces it had go to the front of the line. What it
    /// had finished still counts.
    pub fn lost(&mut self, member: &str) {
        let pieces: Vec<Piece> = self
            .out
            .iter()
            .filter(|(_, who)| *who == member)
            .map(|(piece, _)| *piece)
            .collect();
        for piece in pieces.into_iter().rev() {
            self.out.remove(&piece);
            self.waiting.push_front(piece);
        }
    }

    /// How much of the count is done, from 0 to 1.
    pub fn progress(&self) -> f64 {
        let done: u64 = self.done.keys().map(|piece| piece.to - piece.from).sum();
        if self.limit == 0 {
            1.0
        } else {
            done as f64 / self.limit as f64
        }
    }

    /// How many pieces each box has finished.
    pub fn shares(&self) -> BTreeMap<&str, usize> {
        let mut shares = BTreeMap::new();
        for (member, _) in self.done.values() {
            *shares.entry(member.as_str()).or_default() += 1;
        }
        shares
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MILLION: u64 = 1_000_000;

    fn whole(run: &mut Run, member: &str) {
        let mut small = Small::default();
        while let Some(piece) = run.take(member) {
            let found = sieve(&mut small, piece);
            assert!(found.fits(piece), "{piece:?}: {found:?}");
            assert!(run.sieved(member, piece, found));
        }
    }

    #[test]
    fn the_count_and_the_record_gaps_are_the_published_ones_whatever_the_pieces() {
        for size in [997, 65_536, MILLION, 5 * MILLION] {
            let mut run = Run::new(10 * MILLION, size);
            whole(&mut run, "one");
            let found = run.joined().unwrap();
            assert_eq!(Some(found.primes), published(10 * MILLION), "in pieces of {size}");
            assert_eq!(found.records, published_gaps(10 * MILLION), "in pieces of {size}");
            assert_eq!((found.first, found.last), (Some(2), Some(9_999_991)));
        }
    }

    #[test]
    fn small_and_empty_ranges_are_right() {
        let is_prime = |n: u64| n >= 2 && (2..n).take_while(|d| d * d <= n).all(|d| !n.is_multiple_of(d));
        for from in [0, 1, 2, 3, 4, 8, 9, 25, 90, 113] {
            for to in from..260 {
                let primes: Vec<u64> = (from..to).filter(|&n| is_prime(n)).collect();
                let mut records: Vec<Gap> = Vec::new();
                for pair in primes.windows(2) {
                    let (after, size) = (pair[0], pair[1] - pair[0]);
                    if records.last().is_none_or(|gap| size > gap.size) {
                        records.push(Gap { after, size });
                    }
                }
                let want = Found {
                    primes: primes.len() as u64,
                    first: primes.first().copied(),
                    last: primes.last().copied(),
                    records,
                };
                let piece = Piece { from, to };
                assert_eq!(sieve(&mut Small::default(), piece), want, "{from}..{to}");
                assert!(from == to || want.fits(piece), "{from}..{to}");
            }
        }
    }

    #[test]
    fn what_cannot_have_been_found_in_a_piece_does_not_fit_it() {
        let piece = Piece { from: 100, to: 200 };
        let found = sieve(&mut Small::default(), piece);
        assert!(found.fits(piece));
        let wrong = |change: fn(&mut Found)| {
            let mut found = found.clone();
            change(&mut found);
            !found.fits(piece)
        };
        assert!(wrong(|found| found.first = Some(97)));
        assert!(wrong(|found| found.last = Some(211)));
        assert!(wrong(|found| found.primes = 101));
        assert!(wrong(|found| found.records[0].size = 4000));
        assert!(wrong(|found| found.records.reverse()));
        assert!(wrong(|found| found.records[0].after = u64::MAX));
    }

    #[test]
    fn the_small_primes_are_worked_out_once() {
        let mut small = Small::default();
        small.ready_for(100 * MILLION);
        let (before, at) = (small.primes.len(), small.primes.as_ptr());
        small.ready_for(MILLION);
        small.ready_for(100 * MILLION);
        assert_eq!((small.primes.len(), small.primes.as_ptr()), (before, at));
        assert_eq!(small.primes.len(), 1228, "the odd primes below 10,000");
    }

    #[test]
    fn a_box_lost_in_the_middle_changes_nothing_in_what_is_found() {
        let mut small = Small::default();
        let mut run = Run::new(10 * MILLION, MILLION);
        let finished = run.take("two").unwrap();
        assert!(run.sieved("two", finished, sieve(&mut small, finished)));
        let held = run.take("two").unwrap();
        run.lost("two");
        assert_eq!(run.joined(), None);
        assert!((run.progress() - 0.1).abs() < 1e-9);
        whole(&mut run, "one");
        // it was only slow, and answers after all
        assert!(!run.sieved("two", held, Found::default()));
        let found = run.joined().unwrap();
        assert_eq!(Some(found.primes), published(10 * MILLION));
        assert_eq!(found.records, published_gaps(10 * MILLION));
        assert_eq!(run.shares(), BTreeMap::from([("one", 9), ("two", 1)]));
    }

    /// Not run by itself: how long it takes on this machine, and the record
    /// gaps it finds, to hold against the published ones.
    #[test]
    #[ignore = "a measurement, not a check"]
    fn how_long() {
        for limit in [1_000 * MILLION, 10_000 * MILLION, 100_000 * MILLION, MILLION * MILLION] {
            let started = std::time::Instant::now();
            let found = sieve(&mut Small::default(), Piece { from: 0, to: limit });
            println!("{limit}: {} in {:?}", found.primes, started.elapsed());
            assert_eq!(Some(found.primes), published(limit));
            assert_eq!(found.records, published_gaps(limit), "below {limit}");
        }
    }
}
