//! The hello world of a cluster: counting primes (#549).
//!
//! The numbers below a limit are cut into pieces. A box counts the primes in
//! a piece by itself, so any box can take any piece, and the total is the
//! same whoever took which. This file is the counting and the bookkeeping;
//! it knows nothing of networks.
//!
//! To sieve a piece a box needs the primes up to the square root of the
//! piece's end. It works those out once and keeps them ([`Small`]) for every
//! piece it takes after. Only odd numbers are looked at, a part of a piece at
//! a time that fits in the processor's nearest memory.

use std::collections::{BTreeMap, VecDeque};
use std::num::NonZeroUsize;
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

/// Counts the primes in one stretch. `small` must be ready for its end.
fn count_stretch(small: &Small, piece: Piece) -> u64 {
    // 2 is the one prime that is not odd
    let mut count = u64::from(piece.from <= 2 && 2 < piece.to);
    let first = piece.from.max(3) | 1;
    if first >= piece.to {
        return count;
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
        count += here as u64 - window.iter().map(|&number| u64::from(number)).sum::<u64>();
        done += here as u64;
    }
    count
}

/// Counts the primes in a piece, on every processor the machine has.
pub fn count(small: &mut Small, piece: Piece) -> u64 {
    small.ready_for(piece.to);
    let small = &*small;
    let workers = thread::available_parallelism().map_or(1, NonZeroUsize::get);
    // more stretches than workers, so that none waits long for the last
    let stretches = cut(
        piece,
        (piece.to.saturating_sub(piece.from) / (workers as u64 * 8)).max(1 << 20),
    );
    let (total, next) = (AtomicU64::new(0), AtomicU64::new(0));
    thread::scope(|scope| {
        let work = || {
            while let Some(stretch) = usize::try_from(next.fetch_add(1, Ordering::Relaxed))
                .ok()
                .and_then(|number| stretches.get(number))
            {
                total.fetch_add(count_stretch(small, *stretch), Ordering::Relaxed);
            }
        };
        for _ in 1..workers {
            // with fewer it takes longer, and is as right
            let _ = thread::Builder::new().spawn_scoped(scope, work);
        }
        work();
    });
    total.into_inner()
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
    done: BTreeMap<Piece, (String, u64)>,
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

    /// What a box counted in a piece it took. An answer for a piece that is
    /// not that box's, because it was given up for lost and the piece went to
    /// another, is not used: no piece is ever counted into the total twice.
    pub fn counted(&mut self, member: &str, piece: Piece, primes: u64) -> bool {
        if self.out.get(&piece).is_none_or(|who| who != member) {
            return false;
        }
        self.out.remove(&piece);
        self.done.insert(piece, (member.into(), primes));
        true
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

    /// The total, once every piece is counted.
    pub fn total(&self) -> Option<u64> {
        (self.waiting.is_empty() && self.out.is_empty()).then(|| self.done.values().map(|(_, primes)| primes).sum())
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

    /// How many pieces there are in all.
    pub fn pieces(&self) -> usize {
        self.waiting.len() + self.out.len() + self.done.len()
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

    #[test]
    fn the_count_is_the_published_one_whatever_the_pieces() {
        for size in [997, 65_536, MILLION, 5 * MILLION] {
            let mut small = Small::default();
            let mut run = Run::new(10 * MILLION, size);
            while let Some(piece) = run.take("one") {
                let primes = count(&mut small, piece);
                assert!(run.counted("one", piece, primes));
            }
            assert_eq!(run.total(), published(10 * MILLION), "in pieces of {size}");
        }
    }

    #[test]
    fn small_and_empty_ranges_are_right() {
        let is_prime = |n: u64| n >= 2 && (2..n).take_while(|d| d * d <= n).all(|d| !n.is_multiple_of(d));
        for from in [0, 1, 2, 3, 4, 8, 9, 25] {
            for to in from..130 {
                let want = (from..to).filter(|&n| is_prime(n)).count() as u64;
                assert_eq!(count(&mut Small::default(), Piece { from, to }), want, "{from}..{to}");
            }
        }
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
    fn a_box_lost_in_the_middle_changes_nothing_in_the_total() {
        let mut small = Small::default();
        let mut run = Run::new(10 * MILLION, MILLION);
        let finished = run.take("two").unwrap();
        let primes = count(&mut small, finished);
        assert!(run.counted("two", finished, primes));
        let held = run.take("two").unwrap();
        run.lost("two");
        assert_eq!(run.total(), None);
        assert!((run.progress() - 0.1).abs() < 1e-9);
        while let Some(piece) = run.take("one") {
            let primes = count(&mut small, piece);
            assert!(run.counted("one", piece, primes));
        }
        // it was only slow, and answers after all
        assert!(!run.counted("two", held, 12_345));
        assert_eq!(run.total(), published(10 * MILLION));
        assert_eq!(run.shares(), BTreeMap::from([("one", 9), ("two", 1)]));
    }

    /// Not run by itself: how long a count takes on this machine.
    #[test]
    #[ignore = "a measurement, not a check"]
    fn how_long() {
        for limit in [1_000 * MILLION, 10_000 * MILLION, 100_000 * MILLION] {
            let started = std::time::Instant::now();
            let found = count(&mut Small::default(), Piece { from: 0, to: limit });
            println!("{limit}: {found} in {:?}", started.elapsed());
            assert_eq!(Some(found), published(limit));
        }
    }
}
