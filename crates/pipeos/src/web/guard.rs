//! Who is asking, and how often (#361, #391): the sessions of people who
//! signed in, and the limits on everyone who has not.

use std::collections::BTreeMap;
use std::net::IpAddr;
use std::time::{Duration, Instant};

use crypto::{password, sha256};
use door::Account;

/// How long a person stays signed in, whatever they do meanwhile.
pub const LONGEST_SESSION: Duration = Duration::from_secs(12 * 60 * 60);

/// More than a hundred accounts on a few devices each.
const MOST_SESSIONS: usize = 1000;

/// Somebody's session: whose, and the number their account had when they
/// signed in. After any change to the account it has another, and then this
/// is nobody's session.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Session {
    name: String,
    change: u64,
    began: Instant,
}

/// The people who are signed in. Only a digest of what each browser holds is
/// kept, and none of it outlives this program.
#[derive(Debug, Default)]
pub struct Sessions(BTreeMap<[u8; 32], Session>);

impl Sessions {
    /// Begins a session. Returns what the browser is to show.
    pub fn begin(&mut self, account: &Account) -> Result<String, crypto::Failed> {
        self.0.retain(|_, session| session.began.elapsed() < LONGEST_SESSION);
        if self.0.len() >= MOST_SESSIONS {
            let oldest = self.0.iter().min_by_key(|(_, session)| session.began);
            oldest.map(|(token, _)| *token).and_then(|token| self.0.remove(&token));
        }
        let token = password::token()?;
        let session = Session {
            name: account.name.clone(),
            change: account.change,
            began: Instant::now(),
        };
        self.0.insert(sha256(token.as_bytes()), session);
        Ok(token)
    }

    /// Whose session it is, of the accounts as they are now.
    pub fn whose<'a>(&self, token: &str, accounts: &'a [Account]) -> Option<&'a Account> {
        let session = self.0.get(&sha256(token.as_bytes()))?;
        let fresh = session.began.elapsed() < LONGEST_SESSION;
        let its = |account: &&Account| account.name == session.name && account.change == session.change;
        accounts.iter().find(its).filter(|_| fresh)
    }

    pub fn end(&mut self, token: &str) {
        self.0.remove(&sha256(token.as_bytes()));
    }
}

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
    use door::Role;

    #[test]
    fn a_session_is_of_an_account_as_it_was_when_it_began() {
        let account = |name: &str, change| Account {
            name: name.into(),
            role: Role::Viewer,
            change,
        };
        let mut sessions = Sessions::default();
        let (sam, ben) = (account("Sam", 1), account("Ben", 2));
        let (one, two) = (sessions.begin(&sam).unwrap(), sessions.begin(&ben).unwrap());
        let before = [sam.clone(), ben.clone()];
        assert_eq!(sessions.whose(&one, &before), Some(&sam));
        let after = [account("Sam", 3), ben.clone()];
        assert_eq!(sessions.whose(&one, &after), None);
        assert_eq!(sessions.whose(&two, &after), Some(&ben));
        assert_eq!(sessions.whose("x", &after), None);
    }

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
