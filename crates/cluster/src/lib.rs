//! What the boxes of a cluster agree on (`docs/cluster.md`): who is in it
//! ([`Members`]) and which of them answers for `pipeos.local` ([`Name`]).
//!
//! Both are rules and nothing else: no network, no clock of their own and no
//! files, so every case can be tried in a test.

mod members;
mod name;

pub use members::{Authority, HIGHEST, Member, Members, NotDone};
pub use name::{EVERY, Name, QUIET, Said};
