//! The dashboard (#361, #391): the pages a browser on the local network
//! opens, over an encrypted connection.
//!
//! It runs without privilege, because it reads what strangers send. What it
//! shows and does, it asks of `pipeosd`. It keeps no password, and nothing
//! of what it holds outlives it.

mod boxes;
mod guard;
mod html;
mod http;
mod jobs;
mod pages;
mod routes;
mod updates;

use std::collections::BTreeMap;
use std::io::{self, Write as _};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use crypto::tls::{Browsers, Timed};
use door::{Account, Request, Response, Verdict};

use crate::asks::{Asks, NOT_AN_ANSWER};
use crate::boxes::{Boxes, Limit};
use guard::Sessions;
use http::{Answer, Asked};
use routes::Who;

/// How long a browser has to ask, from the moment it is connected.
const TO_ASK: Duration = Duration::from_secs(20);

/// How long it has to take the answer.
const TO_TAKE: Duration = Duration::from_secs(20);

/// How many passwords are looked at at once. Each takes one of the few
/// places `pipeosd` has, and the people who are signed in need those.
const AT_ONCE: usize = 4;

/// What a wrong password costs whoever gave it.
const WRONG: Duration = Duration::from_secs(1);

/// For how long a health verdict is shown again: each is work for the box.
const HEALTH_HOLDS: Duration = Duration::from_secs(10);

/// How many connections are served at once, and how many of them may come
/// from one address.
const CONNECTIONS: usize = 128;
const FROM_ONE: usize = 24;

/// What may be asked for from one address in a minute, and how many
/// passwords, codes and claims may be tried.
const ASKS: u32 = 600;
const STRANGER_TRIES: u32 = 10;

/// How long the certificates are kept before `pipeosd` is asked again, which
/// makes new ones in time.
const CERTIFICATES_AGAIN: Duration = Duration::from_secs(24 * 60 * 60);

/// The name of the cookie. Its beginning has a browser send it to this very
/// address only, and only encrypted.
const COOKIE: &str = "__Host-pipeos";

/// The address every box is found at until it has a name, and after.
const SHARED: &str = "pipeos.local";

/// What `pipeosd` says about the accounts.
struct Accounts {
    people: Vec<Account>,
    /// Each time the recovery code was used.
    recovered: Vec<u64>,
    /// Whether an Owner has the code on paper.
    code_kept: bool,
}

/// What every page is answered from.
#[derive(Debug)]
struct Web {
    door: Asks,
    boxes: Arc<Boxes>,
    browsers: Browsers,
    sessions: Mutex<Sessions>,
    asks: Mutex<Limit>,
    tries: Mutex<Limit>,
    open: Mutex<BTreeMap<IpAddr, usize>>,
    /// How many passwords are being looked at.
    looking: Mutex<usize>,
    health: Mutex<Option<(Instant, Result<(), String>)>>,
    /// Held by each result file that is on its way to a browser.
    sending: Arc<()>,
    sending_each: Mutex<BTreeMap<String, Arc<()>>>,
}

fn held<T>(lock: &Mutex<T>) -> MutexGuard<'_, T> {
    lock.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Serves until it is stopped, with this box's part in its cluster: pages at
/// `secure`, and at `plain` only where to find them.
pub fn serve(door: &Path, secure: SocketAddr, plain: SocketAddr) -> io::Result<()> {
    let (secure, plain) = (TcpListener::bind(secure)?, TcpListener::bind(plain)?);
    let (door_at, door) = (door, Asks::at(door));
    let web = Arc::new(Web {
        boxes: Boxes::start(door.clone())?,
        door,
        browsers: Browsers::new().map_err(io::Error::other)?,
        sessions: Mutex::default(),
        asks: Mutex::new(Limit::new(ASKS)),
        tries: Mutex::new(Limit::new(STRANGER_TRIES)),
        open: Mutex::default(),
        looking: Mutex::default(),
        health: Mutex::default(),
        sending: Arc::default(),
        sending_each: Mutex::default(),
    });
    crate::measure::serve(web.boxes.clone(), door_at);
    let mut said = String::new();
    while let Err(why) = web.show_certificates() {
        if why != said {
            eprintln!("pipeos: the dashboard waits for its certificates: {why}");
            said = why;
        }
        thread::sleep(Duration::from_secs(1));
    }
    let keeps = web.clone();
    thread::spawn(move || {
        let (mut shown, mut at) = (keeps.boxes.names_and_authority(), Instant::now());
        loop {
            thread::sleep(Duration::from_secs(1));
            let now = keeps.boxes.names_and_authority();
            if now == shown && at.elapsed() < CERTIFICATES_AGAIN {
                continue;
            }
            match keeps.show_certificates() {
                Ok(()) => (shown, at) = (now, Instant::now()),
                Err(why) => eprintln!("pipeos: the dashboard keeps its old certificates: {why}"),
            }
        }
    });
    let port = secure.local_addr()?.port();
    let sends = web.clone();
    thread::spawn(move || sends.listen(&plain, move |web, stream, _| web.send_to_secure(stream, port)));
    web.listen(&secure, Web::converse);
    Ok(())
}

impl Web {
    /// Takes connections, each on a thread of its own, and drops those that
    /// are too many.
    fn listen(self: Arc<Self>, at: &TcpListener, serve: impl Fn(&Web, TcpStream, IpAddr) + Copy + Send + 'static) {
        loop {
            let Ok((stream, from)) = at.accept() else {
                // out of file descriptors: some are closed in a moment
                thread::sleep(Duration::from_millis(100));
                continue;
            };
            let from = from.ip();
            if !self.room_for(from) {
                continue;
            }
            let web = self.clone();
            let served = thread::Builder::new().spawn(move || {
                serve(&web, stream, from);
                web.closed(from);
            });
            if served.is_err() {
                self.closed(from);
            }
        }
    }

    fn room_for(&self, from: IpAddr) -> bool {
        let mut open = held(&self.open);
        let here = open.get(&from).copied().unwrap_or(0);
        if open.values().sum::<usize>() >= CONNECTIONS || here >= FROM_ONE {
            return false;
        }
        open.insert(from, here + 1);
        true
    }

    fn closed(&self, from: IpAddr) {
        let mut open = held(&self.open);
        match open.get(&from).copied() {
            Some(here) if here > 1 => {
                open.insert(from, here - 1);
            }
            _ => {
                open.remove(&from);
            }
        }
    }

    /// Asks `pipeosd` for the certificates of the names the box has now.
    fn show_certificates(&self) -> Result<(), String> {
        let Response::Certificates { certificates } = self.ask(&Request::Certificates {})? else {
            return Err(NOT_AN_ANSWER.into());
        };
        for one in certificates {
            self.browsers
                .show(&one.name, one.certificate.as_bytes(), one.key.text().as_bytes())
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    fn ask(&self, request: &Request) -> Result<Response, String> {
        self.door.ask(request)
    }

    fn accounts(&self) -> Result<Accounts, String> {
        match self.ask(&Request::Accounts {})? {
            Response::Accounts {
                accounts,
                recovered,
                code_kept,
            } => Ok(Accounts {
                people: accounts,
                recovered,
                code_kept,
            }),
            _ => Err(NOT_AN_ANSWER.into()),
        }
    }

    /// The name the box was given.
    fn box_name(&self) -> Option<String> {
        match self.ask(&Request::Name {}) {
            Ok(Response::Name { name }) => name,
            _ => None,
        }
    }

    /// Port 80: where the pages are. The address a person typed is kept, if
    /// it is one of this box's.
    fn send_to_secure(&self, stream: TcpStream, port: u16) {
        let mut stream = Timed::new(stream, Instant::now() + TO_ASK);
        let Ok(asked) = Asked::read(&mut stream) else {
            return;
        };
        let host = asked.header("host").and_then(|host| self.ours(host));
        let host = host.unwrap_or_else(|| SHARED.into());
        let port = if port == 443 { String::new() } else { format!(":{port}") };
        let answer = Answer::go_to(&format!("https://{host}{port}/")).with_status(308);
        let _ = answer.write(&mut stream);
    }

    /// The name or the address in a Host header, without its port, if it is
    /// one this box has. Any other is a page elsewhere that had its own name
    /// lead here.
    fn ours(&self, host: &str) -> Option<String> {
        let host = host
            .rsplit_once(':')
            .map_or(host, |(host, _)| host)
            .to_ascii_lowercase();
        let named = host == SHARED
            || host
                .strip_suffix(".local")
                .is_some_and(|name| self.box_name().is_some_and(|ours| ours == name));
        (named || host.parse::<Ipv4Addr>().is_ok()).then_some(host)
    }

    /// One browser, one question, one answer.
    fn converse(&self, stream: TcpStream, from: IpAddr) {
        let Ok(mut stream) = self.browsers.accept(Timed::new(stream, Instant::now() + TO_ASK)) else {
            return;
        };
        let answer = match Asked::read(&mut stream) {
            Ok(mut asked) => {
                asked.from = Some(from);
                self.answer(&asked, from)
            }
            Err(Some(status)) => pages::sorry(status, "The browser sent something this box does not read."),
            Err(None) => return,
        };
        stream.sock.set_until(Instant::now() + TO_TAKE);
        if answer.write(&mut stream).is_ok() {
            stream.conn.send_close_notify();
            let _ = stream.flush();
        }
    }

    /// What holds for every page is seen to here, and only then is the page
    /// itself asked.
    fn answer(&self, asked: &Asked, from: IpAddr) -> Answer {
        let host = asked.header("host").unwrap_or_default();
        if self.ours(host).is_none() {
            return pages::sorry(421, "This box does not go by that name. Open pipeos.local instead.");
        }
        match asked.method.as_str() {
            "GET" => {}
            // a change is made only from a page of this box
            "POST" if asked.header("origin") == Some(&format!("https://{host}")) => {}
            "POST" => return pages::sorry(403, "That was sent from another site, so nothing was changed."),
            _ => return pages::sorry(501, "The browser asked for something this box does not do."),
        }
        if routes::who_may(&asked.method, &asked.path) == Who::Anyone
            && let Some(file) = pages::file(&asked.path)
        {
            return file;
        }
        if !held(&self.asks).allows(from) {
            return pages::sorry(429, "That was a lot at once. Wait a minute and try again.");
        }
        let accounts = match self.accounts() {
            Ok(accounts) => accounts,
            Err(why) => return pages::not_now(&why),
        };
        // read again each time, so that a change of role holds at once
        let token = asked.cookie(COOKIE).unwrap_or_default();
        let who = held(&self.sessions).whose(token, &accounts.people);
        let claimed = !accounts.people.is_empty();
        if !claimed && self.boxes.in_a_cluster() {
            return self.nobody_here();
        }
        let in_setup = matches!(asked.path.as_str(), "/setup" | "/setup/you" | "/setup/name");
        if claimed == in_setup {
            return Answer::go_to(if claimed { "/" } else { "/setup" });
        }
        if !routes::who_may(&asked.method, &asked.path).includes(who.map(|who| who.role)) {
            return match who {
                None => Answer::go_to("/sign-in"),
                Some(_) => pages::sorry(403, "Your role on this box does not open that. Ask an Owner."),
            };
        }
        // a password is tried on these, by someone signed in too
        let tries = in_setup || matches!(asked.path.as_str(), "/sign-in" | "/recover" | "/me/password");
        if asked.method == "POST" && tries && !held(&self.tries).allows(from) {
            return pages::sorry(429, "That was a lot of tries. Wait a minute and try again.");
        }
        self.open_page(asked, who, &accounts)
    }

    /// Asks `pipeosd` something that has a password in it. `Err(None)`: too
    /// many are being looked at.
    fn ask_with_password(&self, request: &Request) -> Result<Response, Option<String>> {
        {
            let mut looking = held(&self.looking);
            if *looking >= AT_ONCE {
                return Err(None);
            }
            *looking += 1;
        }
        let answer = self.ask(request);
        *held(&self.looking) -= 1;
        answer.map_err(|why| {
            thread::sleep(WRONG);
            Some(why)
        })
    }

    /// Whether the box is well. Everyone who asks within a few seconds gets
    /// one verdict.
    fn health(&self) -> Result<(), String> {
        let mut last = held(&self.health);
        if let Some((at, verdict)) = &*last
            && at.elapsed() < HEALTH_HOLDS
        {
            return verdict.clone();
        }
        let limit = door::HEALTH_LIMIT + door::TIMEOUT;
        let verdict = match self.door.ask_within(&Request::Health {}, limit) {
            Ok(Response::Health {
                verdict: Verdict::Pass {},
            }) => Ok(()),
            Ok(Response::Health {
                verdict: Verdict::Fail { check, reason },
            }) => Err(format!("{check}: {reason}")),
            Ok(_) => Err(NOT_AN_ANSWER.into()),
            Err(why) => Err(why),
        };
        *last = Some((Instant::now(), verdict.clone()));
        verdict
    }

    /// The answer for someone who begins a session with it.
    fn signed_in(&self, account: &Account, answer: Answer) -> Answer {
        match held(&self.sessions).begin(account) {
            Ok(token) => {
                let age = guard::LONGEST_SESSION.as_secs();
                let cookie = format!("{COOKIE}={token}; Path=/; Max-Age={age}; Secure; HttpOnly; SameSite=Strict");
                answer.with("Set-Cookie", cookie)
            }
            Err(e) => pages::not_now(&e.to_string()),
        }
    }
}

/// Prints the table of what each role may open and do.
pub fn print_table() {
    for (method, path, who) in routes::TABLE {
        println!("{method:4} {path:24} {}", format!("{who:?}").to_lowercase());
    }
}
