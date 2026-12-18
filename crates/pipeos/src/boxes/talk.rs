//! What one box may ask another (`docs/cluster.md` section 6), and how it is
//! sent: one line of JSON for a question, one for its answer, over a
//! [`Link`]. The list is [`Ask`]. It is fixed when pipeOS is built, and a box
//! refuses whatever is not on it.

use std::io::{self, Read, Write};
use std::time::Instant;

use super::sieve::{Found, Piece};
use cluster::{Members, Said};
use crypto::tls::{KnownBy, Link};
use crypto::{password, sha256};
use door::{AccountCopy, SharedAuthority};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

/// The longest line: a full member list is a tenth of it.
const LONGEST: usize = 256 * 1024;

/// Everything one box may ask another.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum Ask {
    /// I am here, and this is how I am. And you? From a member.
    Here(Here),
    /// The authority for `pipeos.local`. From a member.
    Authority {},
    /// Sieve this piece, and say what is in it: how many primes, the first
    /// and the last, and the largest gaps. From a member.
    Count(Piece),
    /// An Owner here copies this account to you. From a member.
    TakeAccount(AccountCopy),
    /// An Owner here takes away the account that was copied to you. From a
    /// member.
    DropAccount { name: String },
    /// Let us work out six digits: this is the digest of my number. To a box
    /// that waits.
    Compare { commitment: String },
    /// And this is my number. To a box that waits.
    Reveal { number: String },
    /// An Owner accepted you. To a box that waits, from one it worked out
    /// digits with.
    Join {
        members: Members,
        authority: SharedAuthority,
    },
}

/// What the other box answers.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum Told {
    Here(Here),
    Authority(SharedAuthority),
    /// Not finished yet, said every second.
    StillCounting {},
    /// What a sieve of the piece found.
    Counted(Found),
    /// It counts something else now.
    Busy {},
    /// My own number, said before I know yours; and what I am.
    Number {
        number: String,
        model: String,
    },
    /// Both numbers are known.
    Compared {},
    Joined {},
    /// The account was taken, or taken away.
    Done {},
    /// Not done, and why.
    No {
        why: String,
    },
}

/// What a member says about itself every few seconds.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Here {
    /// Whether it has the name `pipeos.local` (the `cluster` crate).
    pub said: Said,
    pub members: Members,
    /// Which authority it has.
    pub authority: String,
    pub version: String,
    /// Its last health verdict, if it has had one.
    pub well: Option<bool>,
}

/// A link, and what has come over it that nobody read yet.
#[derive(Debug)]
pub struct Talk {
    pub link: Link,
    held: Vec<u8>,
}

impl Talk {
    pub fn over(link: Link) -> Self {
        Talk { link, held: Vec::new() }
    }

    /// The next line. One that is not on the list is an error of the kind
    /// `InvalidData`.
    pub fn hear<T: DeserializeOwned>(&mut self) -> io::Result<T> {
        // only what is new is looked through
        let mut looked = 0;
        let end = loop {
            if let Some(end) = self.held[looked..].iter().position(|byte| *byte == b'\n') {
                break looked + end;
            }
            looked = self.held.len();
            if self.held.len() > LONGEST {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let mut piece = [0; 16 * 1024];
            let length = self.link.read(&mut piece)?;
            if length == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            self.held.extend(&piece[..length]);
        };
        let line: Vec<u8> = self.held.drain(..=end).collect();
        serde_json::from_slice(&line).map_err(|_| io::ErrorKind::InvalidData.into())
    }

    pub fn say(&mut self, what: &impl Serialize) -> io::Result<()> {
        let mut line = serde_json::to_vec(what)?;
        line.push(b'\n');
        self.link.write_all(&line)?;
        self.link.flush()
    }

    /// Asks, and waits for the answer. A no is an error with its reason.
    pub fn ask(&mut self, what: &Ask) -> Result<Told, String> {
        self.link.set_until(Instant::now() + super::TO_ANSWER);
        self.say(what).map_err(|e| e.to_string())?;
        match self.hear().map_err(|e| e.to_string())? {
            Told::No { why } => Err(why),
            told => Ok(told),
        }
    }
}

/// The digest of a number, said before the number itself, so that whoever
/// said it cannot choose another once it has seen the other box's.
pub fn commitment(number: &str) -> String {
    password::hex(&sha256(&[b"pipeos-digits-commitment", number.as_bytes()].concat()))
}

/// The six digits that both boxes show. They are made from the connection,
/// both boxes' keys and a number from each: somebody between the two boxes
/// has two connections, and gets the same digits on both only by luck, one
/// time in a million.
pub fn digits(tied: &[u8; 32], opened: &KnownBy, accepted: &KnownBy, numbers: (&str, &str)) -> u32 {
    let digest = sha256(
        &[
            b"pipeos-digits",
            &tied[..],
            &opened.ed25519,
            &opened.ml_dsa_87,
            &accepted.ed25519,
            &accepted.ml_dsa_87,
            &sha256(numbers.0.as_bytes()),
            &sha256(numbers.1.as_bytes()),
        ]
        .concat(),
    );
    let mut eight = [0; 8];
    eight.copy_from_slice(&digest[..8]);
    // below a million, so it fits
    u32::try_from(u64::from_be_bytes(eight) % 1_000_000).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_not_on_the_list_is_not_a_question() {
        for line in [
            r#"{"run":{"command":"id"}}"#,
            r#"{"authority":{"of":"another"}}"#,
            r#"{"files":{}}"#,
            r#""here""#,
            "",
        ] {
            assert!(serde_json::from_str::<Ask>(line).is_err(), "{line}");
        }
        assert!(serde_json::from_str::<Ask>(r#"{"authority":{}}"#).is_ok());
    }

    #[test]
    fn the_digits_are_of_one_connection_and_of_both_numbers() {
        let who = |byte| KnownBy {
            ed25519: [byte; 32],
            ml_dsa_87: [byte; 32],
        };
        let one = digits(&[1; 32], &who(1), &who(2), ("a", "b"));
        assert!(one < 1_000_000);
        for other in [
            digits(&[2; 32], &who(1), &who(2), ("a", "b")),
            digits(&[1; 32], &who(3), &who(2), ("a", "b")),
            digits(&[1; 32], &who(1), &who(2), ("a", "c")),
            digits(&[1; 32], &who(1), &who(2), ("c", "b")),
        ] {
            assert_ne!(one, other);
        }
    }
}
