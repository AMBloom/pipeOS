//! Which other boxes are on the local network. A box asks everyone "who?"
//! every few seconds, and each box answers it alone, in one word: that it
//! waits to be accepted, or that it is here; and whether it answers for
//! `pipeos.local`. It says nothing else. Who a box is, is proved over a link.
//!
//! Nothing heard here is believed further than that: it says where to open a
//! link to, and whether a box that nobody has claimed keeps quiet about
//! `pipeos.local`.

use std::collections::BTreeMap;
use std::io;
use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use super::{PORT, held};
use crate::announce::{self, Address, GROUP};

const WHO: &[u8] = b"pipeos 1 who";
const WAITS: &[u8] = b"pipeos 1 waits";
const WAITS_NAMED: &[u8] = b"pipeos 1 waits, pipeos.local";
const HERE: &[u8] = b"pipeos 1 here";

/// How long an answer is good for: three times it was asked.
const GOOD_FOR: Duration = Duration::from_secs(10);

/// More boxes than one network has; the rest are not listened to.
const MOST: usize = 64;

/// What a box says of itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Word {
    /// Nobody has claimed it, and it waits to be accepted.
    Waits { has_name: bool },
    /// It has an Owner, or is in a cluster.
    Here,
}

impl Word {
    fn said(self) -> &'static [u8] {
        match self {
            Word::Waits { has_name: false } => WAITS,
            Word::Waits { has_name: true } => WAITS_NAMED,
            Word::Here => HERE,
        }
    }

    fn heard(packet: &[u8]) -> Option<Self> {
        let words = [
            Word::Waits { has_name: false },
            Word::Waits { has_name: true },
            Word::Here,
        ];
        words.into_iter().find(|word| word.said() == packet)
    }
}

/// The boxes heard, by address.
#[derive(Debug)]
pub struct Around {
    socket: UdpSocket,
    heard: Mutex<BTreeMap<Ipv4Addr, (Instant, Word)>>,
    addresses: Mutex<Vec<Address>>,
}

impl Around {
    pub fn new() -> io::Result<Self> {
        let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, PORT))?;
        socket.set_multicast_loop_v4(false)?;
        // no further than this network
        socket.set_multicast_ttl_v4(1)?;
        Ok(Around {
            socket,
            heard: Mutex::default(),
            addresses: Mutex::default(),
        })
    }

    /// Asks everyone on each network this box is on.
    pub fn who(&self) {
        let now: Vec<Address> = announce::read_addresses().into_iter().collect();
        for address in &now {
            // refused when the card is already in the group
            let _ = self.socket.join_multicast_v4(&GROUP, &address.ip);
            let _ = announce::send_to_group(&self.socket, WHO, address.ip, PORT);
        }
        *held(&self.addresses) = now;
        held(&self.heard).retain(|_, (at, _)| at.elapsed() < GOOD_FOR);
    }

    /// Answers and listens until it is stopped. `word` is what this box says.
    pub fn listen(&self, word: impl Fn() -> Option<Word>) {
        let mut packet = [0; 64];
        loop {
            let Ok((length, SocketAddr::V4(from))) = self.socket.recv_from(&mut packet) else {
                std::thread::sleep(Duration::from_millis(100));
                continue;
            };
            let ip = *from.ip();
            let near = {
                let mine = held(&self.addresses);
                mine.iter().any(|address| address.same_network(ip)) && !mine.iter().any(|address| address.ip == ip)
            };
            if !near || from.port() != PORT {
                continue;
            }
            let packet = &packet[..length];
            if packet == WHO {
                if let Some(word) = word() {
                    let _ = self.socket.send_to(word.said(), from);
                }
            } else if let Some(word) = Word::heard(packet) {
                let mut heard = held(&self.heard);
                if heard.len() < MOST || heard.contains_key(&ip) {
                    heard.insert(ip, (Instant::now(), word));
                }
            }
        }
    }

    /// The boxes that answered a moment ago.
    pub fn now(&self) -> Vec<(Ipv4Addr, Word)> {
        let heard = held(&self.heard);
        let fresh = heard.iter().filter(|(_, (at, _))| at.elapsed() < GOOD_FOR);
        fresh.map(|(ip, (_, word))| (*ip, *word)).collect()
    }

    /// Whether a box that waits may answer for `pipeos.local`: there is no
    /// box with an Owner, and of those that wait this one's address is the
    /// lowest.
    pub fn name_is_free(&self) -> bool {
        let mine = held(&self.addresses).iter().map(|address| address.ip).min();
        mine.is_some_and(|mine| self.now().iter().all(|(ip, word)| *word != Word::Here && *ip > mine))
    }
}
