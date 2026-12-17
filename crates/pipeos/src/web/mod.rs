//! The dashboard (#361, #391): the pages a browser on the local network
//! opens, over an encrypted connection.
//!
//! It runs without privilege, because it reads what strangers send. What it
//! shows and does, it asks of `pipeosd`. It keeps no password, and nothing
//! of what it holds outlives it.

mod guard;
mod html;
mod http;
mod pages;
mod routes;

use std::collections::BTreeMap;
use std::io::{self, Write as _};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use crypto::tls::Browsers;
use door::{Account, Request, Response};

use guard::{Limit, Sessions};
use http::{Answer, Asked};

/// How long a browser has to ask, from the moment it is connected.
const TO_ASK: Duration = Duration::from_secs(20);

/// How long one read or write may take.
const PATIENCE: Duration = Duration::from_secs(10);

/// How many connections are served at once, and how many of them may come
/// from one address.
const CONNECTIONS: usize = 128;
const FROM_ONE: usize = 24;

/// What someone not signed in may ask for in a minute, and how many
/// passwords, codes and claims they may try.
const STRANGER_ASKS: u32 = 240;
const STRANGER_TRIES: u32 = 10;

/// How long the certificates are kept before `pipeosd` is asked again, which
/// makes new ones in time.
const CERTIFICATES_AGAIN: Duration = Duration::from_secs(24 * 60 * 60);

/// The name of the cookie. Its beginning has a browser send it to this very
/// address only, and only encrypted.
const COOKIE: &str = "__Host-pipeos";

/// The address every box is found at until it has a name, and after.
const SHARED: &str = "pipeos.local";

const NOT_AN_ANSWER: &str = "pipeosd answered something else";

/// What every page is answered from.
#[derive(Debug)]
struct Web {
    door: PathBuf,
    browsers: Browsers,
    sessions: Mutex<Sessions>,
    asks: Mutex<Limit>,
    tries: Mutex<Limit>,
    open: Mutex<BTreeMap<IpAddr, usize>>,
}

fn held<T>(lock: &Mutex<T>) -> MutexGuard<'_, T> {
    lock.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Serves until it is stopped: pages at `secure`, and at `plain` only where
/// to find them.
pub fn serve(door: &Path, secure: SocketAddr, plain: SocketAddr) -> io::Result<()> {
    let web = Arc::new(Web {
        door: door.into(),
        browsers: Browsers::new().map_err(io::Error::other)?,
        sessions: Mutex::default(),
        asks: Mutex::new(Limit::new(STRANGER_ASKS)),
        tries: Mutex::new(Limit::new(STRANGER_TRIES)),
        open: Mutex::default(),
    });
    let (secure, plain) = (TcpListener::bind(secure)?, TcpListener::bind(plain)?);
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
        loop {
            thread::sleep(CERTIFICATES_AGAIN);
            if let Err(why) = keeps.show_certificates() {
                eprintln!("pipeos: the dashboard keeps its old certificates: {why}");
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
                let limits = stream
                    .set_read_timeout(Some(PATIENCE))
                    .and_then(|()| stream.set_write_timeout(Some(PATIENCE)));
                if limits.is_ok() {
                    serve(&web, stream, from);
                }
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

    /// Asks `pipeosd`. A refusal is an error, with its reason.
    fn ask(&self, request: &Request) -> Result<Response, String> {
        self.ask_within(request, door::TIMEOUT)
    }

    fn ask_within(&self, request: &Request, limit: Duration) -> Result<Response, String> {
        match door::ask_within(&self.door, request, limit) {
            Ok(Response::Refused { reason }) => Err(reason),
            Ok(response) => Ok(response),
            Err(_) => Err("the box is busy, try again in a moment".into()),
        }
    }

    fn accounts(&self) -> Result<(Vec<Account>, Vec<u64>), String> {
        match self.ask(&Request::Accounts {})? {
            Response::Accounts { accounts, recovered } => Ok((accounts, recovered)),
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
    fn send_to_secure(&self, mut stream: TcpStream, port: u16) {
        let Ok(asked) = Asked::read(&mut stream, Instant::now() + TO_ASK) else {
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
        let Ok(mut stream) = self.browsers.accept(stream) else {
            return;
        };
        let answer = match Asked::read(&mut stream, Instant::now() + TO_ASK) {
            Ok(asked) => self.answer(&asked, from),
            Err(Some(status)) => pages::sorry(status, "The browser sent something this box does not read."),
            Err(None) => return,
        };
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
        if let Some(file) = pages::file(&asked.path) {
            return file;
        }
        let token = asked.cookie(COOKIE).unwrap_or_default();
        let name = held(&self.sessions).whose(token).map(str::to_string);
        if name.is_none() && !held(&self.asks).allows(from) {
            return pages::sorry(429, "That was a lot at once. Wait a minute and try again.");
        }
        let accounts = match self.accounts() {
            Ok((accounts, _)) => accounts,
            Err(why) => return pages::sorry(503, &why),
        };
        // read again each time, so that a change of role holds at once
        let who = name.and_then(|name| accounts.iter().find(|account| account.name == name));
        let claimed = !accounts.is_empty();
        let in_setup = matches!(asked.path.as_str(), "/setup" | "/setup/you" | "/setup/name");
        if claimed == in_setup {
            return Answer::go_to(if claimed { "/" } else { "/setup" });
        }
        if !routes::who_may(&asked.method, &asked.path).includes(who.map(|who| who.role)) {
            return match who {
                None => Answer::go_to("/sign-in"),
                Some(_) => pages::sorry(403, "Only an Owner of this box may open that."),
            };
        }
        // a password is tried on these, by someone signed in too
        let tries = in_setup || matches!(asked.path.as_str(), "/sign-in" | "/recover" | "/me/password");
        if asked.method == "POST" && tries && !held(&self.tries).allows(from) {
            return pages::sorry(429, "That was a lot of tries. Wait a minute and try again.");
        }
        self.open_page(asked, who, &accounts)
    }

    /// The answer for someone who begins a session with it.
    fn signed_in(&self, name: &str, answer: Answer) -> Answer {
        match held(&self.sessions).begin(name) {
            Ok(token) => {
                let age = guard::LONGEST_SESSION.as_secs();
                let cookie = format!("{COOKIE}={token}; Path=/; Max-Age={age}; Secure; HttpOnly; SameSite=Strict");
                answer.with("Set-Cookie", cookie)
            }
            Err(e) => pages::sorry(503, &e.to_string()),
        }
    }
}

/// Prints the table of what each role may open and do.
pub fn print_table() {
    for (method, path, who) in routes::TABLE {
        println!("{method:4} {path:24} {}", format!("{who:?}").to_lowercase());
    }
}
