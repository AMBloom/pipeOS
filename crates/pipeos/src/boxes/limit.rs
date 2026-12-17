//! How often an address may ask: for everyone who has not proved who they are.

use std::collections::BTreeMap;
use std::net::IpAddr;
use std::time::{Duration, Instant};

/// So many from one address in each minute, and no more.
#[derive(Debug)]
pub struct Limit {
    most: u32,
    seen: BTreeMap<IpAddr, (u32, Instant)>,
}

const MINUTE: Duration = Duration::from_secs(60);

/// How many addresses are remembered: more than an office has devices.
const MOST_ADDRESSES: usize = 4096;

impl Limit {
    pub fn new(most: u32) -> Self {
        Limit {
            most,
            seen: BTreeMap::new(),
        }
    }

    /// Counts one more from `who`. No: that is too many.
    pub fn allows(&mut self, who: IpAddr) -> bool {
        self.seen.retain(|_, (_, began)| began.elapsed() < MINUTE);
        if self.seen.len() >= MOST_ADDRESSES && !self.seen.contains_key(&who) {
            return false;
        }
        let (count, _) = self.seen.entry(who).or_insert((0, Instant::now()));
        *count = count.saturating_add(1);
        *count <= self.most
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_address_using_up_its_turns_takes_none_from_another() {
        let mut limit = Limit::new(2);
        let (one, two) = (IpAddr::from([10, 0, 0, 1]), IpAddr::from([10, 0, 0, 2]));
        assert_eq!(
            [limit.allows(one), limit.allows(one), limit.allows(one)],
            [true, true, false]
        );
        assert!(limit.allows(two));
    }
}
