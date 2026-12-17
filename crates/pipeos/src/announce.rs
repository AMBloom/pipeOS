//! Answers for this box's names on the local network: `front-office.local`,
//! and `pipeos.local` (#528). This is multicast DNS (RFC 6762), which phones and laptops ask by
//! themselves, and only the part of it that turns one name into one address.
//!
//! It says the name and the address and nothing else: no list of services,
//! no model, no version. It answers only someone on the same network, and
//! runs as a user with no privilege, because it reads what strangers send.

use std::collections::BTreeSet;
use std::io;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::os::fd::AsRawFd;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use door::{Request, Response};

const GROUP: Ipv4Addr = Ipv4Addr::new(224, 0, 0, 251);
const PORT: u16 = 5353;

/// The name every box is found by, beside its own: a box that has none yet,
/// so that its setup page can be reached, and one that has, so that the page
/// is still there after the name is given.
const SHARED: &str = "pipeos";

/// How often the name and the addresses are looked at again.
const LOOK_AGAIN: Duration = Duration::from_secs(3);

/// For how long others may remember an answer, in seconds.
const REMEMBER: u32 = 120;

const TYPE_A: u16 = 1;
const TYPE_AAAA: u16 = 28;
const TYPE_NSEC: u16 = 47;
const TYPE_ANY: u16 = 255;
const CLASS_IN: u16 = 1;
/// In a question: answer me alone. In an answer: forget older ones.
const TOP_BIT: u16 = 0x8000;

/// One of this box's addresses, and how many of its bits are the network's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Address {
    ip: Ipv4Addr,
    bits: u32,
}

impl Address {
    fn same_network(self, other: Ipv4Addr) -> bool {
        let mask = u32::MAX.checked_shl(32 - self.bits).unwrap_or(0);
        self.ip.to_bits() & mask == other.to_bits() & mask
    }
}

/// Answers until it is stopped.
pub fn serve(door: &Path) -> io::Result<()> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, PORT))?;
    socket.set_read_timeout(Some(LOOK_AGAIN))?;
    // the standard asks for 255: no router has passed it on
    socket.set_multicast_ttl_v4(255)?;
    socket.set_ttl(255)?;
    socket.set_multicast_loop_v4(false)?;
    let mut names = BTreeSet::new();
    let mut addresses = BTreeSet::new();
    let mut looked: Option<Instant> = None;
    let mut packet = [0; 9000];
    loop {
        if looked.is_none_or(|at| at.elapsed() >= LOOK_AGAIN) {
            let now = read_names(door).unwrap_or_else(|| names.clone());
            let here = read_addresses();
            if now != names || here != addresses {
                for address in here.difference(&addresses) {
                    // refused when the card is already in the group
                    let _ = socket.join_multicast_v4(&GROUP, &address.ip);
                }
                for gone in names.difference(&now) {
                    tell_all(&socket, gone, &addresses, 0);
                }
                for name in &now {
                    tell_all(&socket, name, &here, REMEMBER);
                }
                (names, addresses) = (now, here);
            }
            looked = Some(Instant::now());
        }
        let (length, from) = match socket.recv_from(&mut packet) {
            Ok((length, SocketAddr::V4(from))) => (length, from),
            Ok(_) => continue,
            Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => continue,
            Err(e) => {
                eprintln!("pipeos: announce: {e}");
                std::thread::sleep(Duration::from_secs(1));
                continue;
            }
        };
        let Some(address) = addresses.iter().find(|address| address.same_network(*from.ip())) else {
            continue;
        };
        let asked = names
            .iter()
            .find_map(|name| Some((name, asked_for(&packet[..length], name)?)));
        let Some((name, asked)) = asked else {
            continue;
        };
        // someone not using the mDNS port is an ordinary DNS client, and
        // gets an ordinary DNS answer
        let plain = from.port() != PORT;
        let answer = if plain {
            answer(name, address.ip, asked.kind, 10, Some(asked.id))
        } else {
            answer(name, address.ip, asked.kind, REMEMBER, None)
        };
        if plain || asked.alone {
            let _ = socket.send_to(&answer, from);
        } else {
            let _ = send_to_group(&socket, &answer, address.ip);
        }
    }
}

/// Tells each network this box is on what its name is now, or with
/// `remember` 0, that it no longer is.
fn tell_all(socket: &UdpSocket, name: &str, addresses: &BTreeSet<Address>, remember: u32) {
    for address in addresses {
        let _ = send_to_group(socket, &answer(name, address.ip, TYPE_A, remember, None), address.ip);
    }
}

/// The names to answer for; `None` if `pipeosd` did not say.
fn read_names(door: &Path) -> Option<BTreeSet<String>> {
    match door::ask(door, &Request::Name {}) {
        Ok(Response::Name { name }) => Some(name.into_iter().chain([SHARED.into()]).collect()),
        _ => None,
    }
}

fn read_addresses() -> BTreeSet<Address> {
    let output = Command::new("ip").args(["-4", "addr", "show", "up"]).output();
    output.map_or_else(
        |_| BTreeSet::new(),
        |out| addresses_in(&String::from_utf8_lossy(&out.stdout)),
    )
}

/// The addresses in what `ip -4 addr` prints, without this box's own
/// loopback.
fn addresses_in(text: &str) -> BTreeSet<Address> {
    text.lines()
        .filter_map(|line| line.trim().strip_prefix("inet "))
        .filter_map(|rest| {
            let (ip, bits) = rest.split_whitespace().next()?.split_once('/')?;
            let (ip, bits) = (ip.parse::<Ipv4Addr>().ok()?, bits.parse::<u32>().ok()?);
            (!ip.is_loopback() && bits <= 32).then_some(Address { ip, bits })
        })
        .collect()
}

/// Sends to everyone on the network that `from`, one of our addresses, is
/// on. The standard library cannot choose the network card.
#[allow(unsafe_code)]
fn send_to_group(socket: &UdpSocket, message: &[u8], from: Ipv4Addr) -> io::Result<()> {
    let card = libc::in_addr {
        s_addr: from.to_bits().to_be(),
    };
    // SAFETY: `card` is a valid `in_addr` that outlives the call, the length
    // is its exact size, and the descriptor is open while `socket` is
    // borrowed. The kernel only reads from it.
    let rc = unsafe {
        libc::setsockopt(
            socket.as_raw_fd(),
            libc::IPPROTO_IP,
            libc::IP_MULTICAST_IF,
            (&raw const card).cast(),
            size_of::<libc::in_addr>() as libc::socklen_t,
        )
    };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    socket.send_to(message, SocketAddrV4::new(GROUP, PORT)).map(|_| ())
}

/// A question about our name.
#[derive(Debug, PartialEq, Eq)]
struct Asked {
    id: u16,
    kind: u16,
    /// The answer is wanted by the one who asked and not by everyone.
    alone: bool,
}

/// The first question in `packet` that is about `name`.local and that we
/// answer; `None` for anything else, and for what is not a question at all.
fn asked_for(packet: &[u8], name: &str) -> Option<Asked> {
    let word = |at: usize| Some(u16::from_be_bytes([*packet.get(at)?, *packet.get(at + 1)?]));
    // an answer, or another kind of request
    if word(2)? & 0xf800 != 0 {
        return None;
    }
    let mut at = 12;
    for _ in 0..word(4)? {
        let (labels, after) = read_labels(packet, at)?;
        let (kind, class) = (word(after)?, word(after + 2)?);
        at = after + 4;
        let ours = matches!(&labels[..], [first, second] if first.eq_ignore_ascii_case(name.as_bytes())
            && second.eq_ignore_ascii_case(b"local"));
        if ours && matches!(kind, TYPE_A | TYPE_AAAA | TYPE_ANY) && matches!(class & !TOP_BIT, CLASS_IN | 255) {
            return Some(Asked {
                id: word(0)?,
                kind,
                alone: class & TOP_BIT != 0,
            });
        }
    }
    None
}

/// The parts of the name at `at`, and where what follows it begins. A name
/// may end by pointing at an earlier one.
fn read_labels(packet: &[u8], mut at: usize) -> Option<(Vec<&[u8]>, usize)> {
    let mut labels = Vec::new();
    let mut after = None;
    // more than any real name has; also what ends a circle of pointers
    for _ in 0..128 {
        let length = usize::from(*packet.get(at)?);
        match length {
            0 => return Some((labels, after.unwrap_or(at + 1))),
            1..=63 => {
                labels.push(packet.get(at + 1..at + 1 + length)?);
                at += 1 + length;
            }
            192.. => {
                after.get_or_insert(at + 2);
                at = (length & 0x3f) << 8 | usize::from(*packet.get(at + 1)?);
            }
            _ => return None,
        }
    }
    None
}

/// The message that says `name`.local is at `ip`, and that the name has
/// nothing else: without the second half a phone waits for an IPv6 address
/// that never comes. `plain` is the number of the ordinary DNS question it
/// answers, which is then repeated in it.
fn answer(name: &str, ip: Ipv4Addr, kind: u16, remember: u32, plain: Option<u16>) -> Vec<u8> {
    let mut named = Vec::new();
    for label in [name, "local"] {
        // a box's name is at most 63 bytes (pipeosd sees to it)
        named.push(label.len() as u8);
        named.extend(label.as_bytes());
    }
    named.push(0);
    let has_address = kind != TYPE_AAAA;
    let mut out = Vec::new();
    let words = |out: &mut Vec<u8>, words: &[u16]| out.extend(words.iter().flat_map(|word| word.to_be_bytes()));
    // an answer, with authority; how many questions, answers, and extras
    words(
        &mut out,
        &[
            plain.unwrap_or(0),
            0x8400,
            plain.is_some().into(),
            1,
            0,
            has_address.into(),
        ],
    );
    if plain.is_some() {
        out.extend(&named);
        words(&mut out, &[kind, CLASS_IN]);
    }
    let class = if plain.is_some() { CLASS_IN } else { CLASS_IN | TOP_BIT };
    let mut record = |kind: u16, data: &[u8]| {
        out.extend(&named);
        words(&mut out, &[kind, class]);
        out.extend(remember.to_be_bytes());
        words(&mut out, &[data.len() as u16]);
        out.extend(data);
    };
    if has_address {
        record(TYPE_A, &ip.octets());
    }
    // which kinds of record the name has: kind 1, an address, and no other
    let only_an_address = [&named[..], &[0, 1, 0x40]].concat();
    record(TYPE_NSEC, &only_an_address);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn question(name: &[&str], kind: u16, class: u16) -> Vec<u8> {
        let mut packet = vec![0, 7, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0];
        for label in name {
            packet.push(label.len() as u8);
            packet.extend(label.as_bytes());
        }
        packet.push(0);
        packet.extend([kind.to_be_bytes(), class.to_be_bytes()].concat());
        packet
    }

    #[test]
    fn it_answers_for_its_own_name_and_for_nothing_else() {
        let asked = asked_for(&question(&["Desk", "LOCAL"], TYPE_A, CLASS_IN | TOP_BIT), "desk");
        assert_eq!(
            asked,
            Some(Asked {
                id: 7,
                kind: TYPE_A,
                alone: true
            })
        );
        for (name, kind) in [
            (&["other", "local"][..], TYPE_A),
            (&["desk", "com"], TYPE_A),
            (&["a", "desk", "local"], TYPE_A),
            (&["_services", "_dns-sd", "_udp", "local"], 12),
            (&["desk", "local"], 16),
        ] {
            assert_eq!(asked_for(&question(name, kind, CLASS_IN), "desk"), None, "{name:?}");
        }
    }

    #[test]
    fn no_packet_stops_it() {
        let whole = question(&["desk", "local"], TYPE_A, CLASS_IN);
        for end in 0..whole.len() {
            assert_eq!(asked_for(&whole[..end], "desk"), None);
        }
        // a name that points at itself, and one that points past the end
        for pointer in [[0xc0, 12], [0xff, 0xff]] {
            let mut packet = whole[..12].to_vec();
            packet.extend(pointer);
            packet.extend([0, 1, 0, 1]);
            assert_eq!(asked_for(&packet, "desk"), None);
        }
        // an answer is not a question
        assert_eq!(
            asked_for(&answer("desk", Ipv4Addr::LOCALHOST, TYPE_A, 1, None), "desk"),
            None
        );
    }

    #[test]
    fn its_addresses_are_read_and_know_their_network() {
        let text = "1: lo: <UP> mtu 65536\n    inet 127.0.0.1/8 scope host lo\n2: eth0: <UP>\n    inet 192.168.1.20/24 brd 192.168.1.255 scope global eth0\n";
        let found = addresses_in(text);
        assert_eq!(found.len(), 1);
        let address = found.first().unwrap();
        assert!(address.same_network(Ipv4Addr::new(192, 168, 1, 77)));
        assert!(!address.same_network(Ipv4Addr::new(192, 168, 2, 77)));
    }
}
