//! Which box answers for `pipeos.local` (`docs/cluster.md` section 7).
//!
//! Every box tells the others, every few seconds, that it is there and
//! whether it has the name. The box that has it keeps it. When it has been
//! quiet for [`QUIET`], the earliest in the join order that is up takes it.
//!
//! Each taking has a number, one more than any the box has heard of. When a
//! split network heals there are two boxes with the name, and the one that
//! took it later, with the higher number, gives it up. Numbers and not times
//! decide, so that both boxes always come to the same answer.

use std::collections::BTreeMap;
use std::time::Duration;

/// How often a box says that it is there.
pub const EVERY: Duration = Duration::from_secs(3);

/// How long a box is quiet before the others take it to be down.
pub const QUIET: Duration = Duration::from_secs(15);

/// What a box says: whether it has the name, and the number of its taking.
pub type Said = Option<u64>;

/// What one box knows about the name. Times are counted from when the box
/// started, by a clock that only goes forward.
#[derive(Debug)]
pub struct Name {
    me: String,
    /// The number of this box's taking, while it has the name.
    mine: Option<u64>,
    /// The highest number heard of.
    highest: u64,
    /// When each other box was last heard, and what it said.
    heard: BTreeMap<String, (Duration, Said)>,
    /// Since when this box has been listening.
    since: Duration,
}

impl Name {
    /// For the box with this id, which starts listening at `now`.
    pub fn new(me: &str, now: Duration) -> Self {
        Name {
            me: me.into(),
            mine: None,
            highest: 0,
            heard: BTreeMap::new(),
            since: now,
        }
    }

    /// Another box said that it is there. Who it is has been proved already.
    pub fn heard(&mut self, from: &str, said: Said, now: Duration) {
        self.highest = self.highest.max(said.unwrap_or(0));
        self.heard.insert(from.into(), (now, said));
    }

    /// Another box is about to stop, and says so: nobody waits for it.
    pub fn leaving(&mut self, from: &str) {
        self.heard.remove(from);
    }

    /// Gives the name up, before this box stops.
    pub fn give_up(&mut self) {
        self.mine = None;
    }

    /// The boxes that are up, of the others in the cluster.
    fn up(&self, now: Duration) -> impl Iterator<Item = (&str, Said)> {
        self.heard
            .iter()
            .filter(move |(_, (at, _))| now.saturating_sub(*at) < QUIET)
            .map(|(id, (_, said))| (id.as_str(), *said))
    }

    /// Whether another box is up.
    pub fn is_up(&self, id: &str, now: Duration) -> bool {
        self.up(now).any(|(up, _)| up == id)
    }

    /// Decides, as things are `now`, whether this box has the name; it is
    /// asked every few seconds. `order` is the cluster in its join order, with
    /// this box in it. What is returned is what to tell the others.
    pub fn decide(&mut self, order: &[&str], now: Duration) -> Said {
        self.heard.retain(|id, _| order.contains(&id.as_str()));
        let place = |id: &str| order.iter().position(|other| *other == id);
        let Some(my_place) = place(&self.me) else {
            // not in the cluster any more
            self.mine = None;
            return None;
        };
        let best_other = self.up(now).filter_map(|(id, said)| Some((said?, place(id)?))).min();
        match (self.mine, best_other) {
            (Some(mine), Some(other)) if other < (mine, my_place) => self.mine = None,
            (None, None) => {
                // a box that has only just started waits to hear who is there,
                // unless there is nobody else it could hear
                let listened = order.len() == 1 || now.saturating_sub(self.since) >= QUIET;
                let earlier = self
                    .up(now)
                    .filter_map(|(id, _)| place(id))
                    .any(|other| other < my_place);
                if listened && !earlier {
                    // a box that says the highest number there is stops nobody
                    self.highest = self.highest.saturating_add(1);
                    self.mine = Some(self.highest);
                }
            }
            _ => {}
        }
        self.mine
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ORDER: [&str; 4] = ["zero", "one", "two", "three"];

    /// Several boxes on a network that can be split, a second at a time.
    struct Network {
        now: u64,
        boxes: BTreeMap<&'static str, Name>,
        /// Which half each box is on.
        half: BTreeMap<&'static str, u8>,
    }

    impl Network {
        fn new() -> Self {
            Network {
                now: 0,
                boxes: BTreeMap::new(),
                half: BTreeMap::new(),
            }
        }

        fn start(&mut self, id: &'static str) {
            self.boxes.insert(id, Name::new(id, Duration::from_secs(self.now)));
            self.half.entry(id).or_insert(0);
        }

        /// Boxes speak at different seconds, as real ones do.
        fn run(&mut self, seconds: u64) {
            for _ in 0..seconds {
                self.now += 1;
                let now = Duration::from_secs(self.now);
                let ids: Vec<_> = self.boxes.keys().copied().collect();
                for (number, id) in (0..).zip(&ids) {
                    if !(self.now + number).is_multiple_of(EVERY.as_secs()) {
                        continue;
                    }
                    let said = self.boxes.get_mut(id).unwrap().decide(&ORDER, now);
                    for other in &ids {
                        if other != id && self.half[other] == self.half[id] {
                            self.boxes.get_mut(other).unwrap().heard(id, said, now);
                        }
                    }
                }
            }
        }

        fn holders(&self) -> Vec<&str> {
            self.boxes
                .iter()
                .filter(|(_, name)| name.mine.is_some())
                .map(|(id, _)| *id)
                .collect()
        }
    }

    fn all_up() -> Network {
        let mut network = Network::new();
        for id in ORDER {
            network.start(id);
        }
        network.run(30);
        assert_eq!(
            network.holders(),
            ["zero"],
            "all started at the same moment: the first in the order"
        );
        network
    }

    #[test]
    fn the_next_takes_over_in_time_and_the_old_one_waits_its_turn() {
        let mut network = all_up();
        network.boxes.remove("zero");
        network.run(QUIET.as_secs() + 2 * EVERY.as_secs());
        assert_eq!(network.holders(), ["one"]);
        network.start("zero");
        network.run(120);
        assert_eq!(network.holders(), ["one"], "the name does not go back");
        network.boxes.remove("one");
        network.run(30);
        assert_eq!(network.holders(), ["zero"]);
    }

    #[test]
    fn two_boxes_never_both_have_it_for_long_after_a_split_heals() {
        let mut network = all_up();
        network.half.insert("two", 1);
        network.half.insert("three", 1);
        network.run(60);
        assert_eq!(network.holders(), ["two", "zero"], "each half has one");
        network.half.insert("two", 0);
        network.half.insert("three", 0);
        network.run(EVERY.as_secs() * 2);
        assert_eq!(network.holders(), ["zero"], "the later one gave it up");
        network.run(120);
        assert_eq!(network.holders(), ["zero"]);
    }

    #[test]
    fn the_holders_cable_is_pulled_and_put_back() {
        let mut network = all_up();
        network.half.insert("zero", 1);
        network.run(40);
        assert_eq!(network.holders(), ["one", "zero"]);
        network.half.insert("zero", 0);
        network.run(6);
        assert_eq!(network.holders(), ["zero"]);
    }

    #[test]
    fn a_box_that_says_it_is_leaving_is_not_waited_for() {
        let mut network = all_up();
        network.boxes.remove("zero");
        for name in network.boxes.values_mut() {
            name.leaving("zero");
        }
        network.run(EVERY.as_secs());
        assert_eq!(network.holders(), ["one"]);
    }

    #[test]
    fn alone_it_has_the_name_at_once_and_removed_it_has_it_no_more() {
        let mut name = Name::new("zero", Duration::ZERO);
        assert!(name.decide(&["zero"], Duration::ZERO).is_some());
        assert!(name.decide(&["one", "two"], Duration::from_secs(1)).is_none());
    }
}
