//! The little of HTTP/1.1 (RFC 9112) that a browser needs from this box: one
//! request on each connection, read with limits, and one answer.

use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::net::IpAddr;

/// The longest request line and headers together.
const LONGEST_HEAD: usize = 16 * 1024;

/// The most that a form may send.
const LONGEST_BODY: usize = 64 * 1024;

/// What a browser asks.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Asked {
    pub method: String,
    /// Without what follows a question mark.
    pub path: String,
    headers: BTreeMap<String, String>,
    /// What was typed, by the name of its field; for a GET, what follows the
    /// question mark.
    pub form: BTreeMap<String, String>,
    /// The address it came from, once whoever read it has said.
    pub from: Option<IpAddr>,
}

/// Why a request was not read: the status to answer with, or nothing if the
/// other end is gone.
pub type Unread = Option<u16>;

impl Asked {
    /// Reads a request. How long it may take is the connection's to say.
    pub fn read(from: &mut impl Read) -> Result<Self, Unread> {
        let mut held = Vec::new();
        let end = loop {
            if let Some(end) = held.windows(4).position(|four| four == b"\r\n\r\n") {
                break end;
            }
            if held.len() > LONGEST_HEAD {
                return Err(Some(431));
            }
            more(from, &mut held)?;
        };
        let mut asked = Self::head(&held[..end]).ok_or(Some(400))?;
        if asked.headers.contains_key("transfer-encoding") {
            return Err(Some(501));
        }
        let length = match asked.headers.get("content-length") {
            None => 0,
            Some(length) if length.bytes().all(|b| b.is_ascii_digit()) => length.parse().map_err(|_| Some(413))?,
            Some(_) => return Err(Some(400)),
        };
        if length > LONGEST_BODY {
            return Err(Some(413));
        }
        let mut body = held.split_off(end + 4);
        while body.len() < length {
            more(from, &mut body)?;
        }
        body.truncate(length);
        if asked.method != "GET" {
            asked.form = form(&body).ok_or(Some(400))?;
        }
        Ok(asked)
    }

    fn head(head: &[u8]) -> Option<Self> {
        let text = std::str::from_utf8(head).ok()?;
        let mut lines = text.split("\r\n");
        let mut first = lines.next()?.split(' ');
        let (method, target, version) = (first.next()?, first.next()?, first.next()?);
        if first.next().is_some() || !version.starts_with("HTTP/1.") || !target.starts_with('/') {
            return None;
        }
        let mut headers = BTreeMap::new();
        for line in lines {
            let (name, value) = line.split_once(':')?;
            if name.is_empty() || name.contains(|c: char| c.is_whitespace() || c.is_control()) {
                return None;
            }
            // the same header twice could be read one way here and another
            // way elsewhere
            if headers
                .insert(name.to_ascii_lowercase(), value.trim().to_string())
                .is_some()
            {
                return None;
            }
        }
        let (path, after) = target.split_once('?').unwrap_or((target, ""));
        Some(Asked {
            from: None,
            method: method.into(),
            path: path.into(),
            headers,
            form: if method == "GET" {
                form(after.as_bytes())?
            } else {
                BTreeMap::new()
            },
        })
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).map(String::as_str)
    }

    /// A cookie the browser sent back.
    pub fn cookie(&self, name: &str) -> Option<&str> {
        let pairs = self.header("cookie")?.split(';');
        pairs
            .filter_map(|pair| pair.trim().split_once('='))
            .find(|pair| pair.0 == name)
            .map(|pair| pair.1)
    }

    /// What was typed in a field, or nothing.
    pub fn typed(&self, field: &str) -> &str {
        self.form.get(field).map_or("", String::as_str)
    }
}

fn more(from: &mut impl Read, held: &mut Vec<u8>) -> Result<(), Unread> {
    let mut piece = [0; 4096];
    match from.read(&mut piece) {
        Ok(0) | Err(_) => Err(None),
        Ok(length) => {
            held.extend(&piece[..length]);
            Ok(())
        }
    }
}

/// The fields of a form, as a browser writes them in a body.
fn form(body: &[u8]) -> Option<BTreeMap<String, String>> {
    let text = std::str::from_utf8(body).ok()?;
    let pairs = text.split('&').filter(|pair| !pair.is_empty());
    pairs
        .map(|pair| {
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            Some((decoded(name)?, decoded(value)?))
        })
        .collect()
}

fn decoded(text: &str) -> Option<String> {
    let mut out = Vec::new();
    let mut bytes = text.bytes();
    while let Some(byte) = bytes.next() {
        out.push(match byte {
            b'+' => b' ',
            b'%' => {
                let digits = [bytes.next()?, bytes.next()?].map(|digit| char::from(digit).to_digit(16));
                u8::try_from(digits[0]? * 16 + digits[1]?).ok()?
            }
            other => other,
        });
    }
    String::from_utf8(out).ok()
}

/// What the box answers.
#[derive(Debug)]
pub struct Answer {
    pub status: u16,
    kind: &'static str,
    headers: Vec<(&'static str, String)>,
    pub body: Vec<u8>,
    /// Held until the answer is sent and gone.
    held: Vec<std::sync::Arc<()>>,
}

impl Answer {
    /// A whole page.
    pub fn page(status: u16, html: String) -> Self {
        Self::file("text/html; charset=utf-8", html.into_bytes()).with_status(status)
    }

    pub fn file(kind: &'static str, body: Vec<u8>) -> Self {
        Answer {
            status: 200,
            kind,
            headers: Vec::new(),
            body,
            held: Vec::new(),
        }
    }

    /// Sends the browser to another page.
    pub fn go_to(address: &str) -> Self {
        Self::file("text/plain; charset=utf-8", Vec::new())
            .with_status(303)
            .with("Location", address.into())
    }

    /// Holds something for as long as this answer is there.
    pub fn holding(mut self, held: std::sync::Arc<()>) -> Self {
        self.held.push(held);
        self
    }

    pub fn with_status(mut self, status: u16) -> Self {
        self.status = status;
        self
    }

    pub fn with(mut self, name: &'static str, value: String) -> Self {
        self.headers.push((name, value));
        self
    }

    pub fn write(&self, to: &mut impl Write) -> io::Result<()> {
        let reason = match self.status {
            200 => "OK",
            303 => "See Other",
            308 => "Permanent Redirect",
            400 => "Bad Request",
            403 => "Forbidden",
            404 => "Not Found",
            413 => "Content Too Large",
            421 => "Misdirected Request",
            429 => "Too Many Requests",
            431 => "Request Header Fields Too Large",
            501 => "Not Implemented",
            _ => "Service Unavailable",
        };
        let mut head = format!("HTTP/1.1 {} {reason}\r\n", self.status);
        let fixed = [
            ("Content-Type", self.kind),
            // nothing from anywhere else, nothing inline, in nobody's frame
            (
                "Content-Security-Policy",
                "default-src 'none'; style-src 'self'; font-src 'self'; script-src 'self'; connect-src 'self'; \
                 img-src 'self'; form-action 'self'; base-uri 'none'; frame-ancestors 'none'",
            ),
            ("X-Content-Type-Options", "nosniff"),
            ("X-Frame-Options", "DENY"),
            ("Referrer-Policy", "same-origin"),
            ("Cross-Origin-Opener-Policy", "same-origin"),
            ("Cross-Origin-Resource-Policy", "same-origin"),
            (
                "Permissions-Policy",
                "camera=(), geolocation=(), microphone=(), payment=(), usb=()",
            ),
            ("Connection", "close"),
        ];
        for (name, value) in fixed {
            head += &format!("{name}: {value}\r\n");
        }
        if !self.headers.iter().any(|header| header.0 == "Cache-Control") {
            head += "Cache-Control: no-store\r\n";
        }
        for (name, value) in &self.headers {
            head += &format!("{name}: {value}\r\n");
        }
        head += &format!("Content-Length: {}\r\n\r\n", self.body.len());
        to.write_all(head.as_bytes())?;
        to.write_all(&self.body)?;
        to.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> Result<Asked, Unread> {
        Asked::read(&mut text.as_bytes())
    }

    #[test]
    fn a_form_is_read_as_it_was_typed() {
        let asked = read(
            "POST /sign-in?x=1 HTTP/1.1\r\nHost: pipeos.local\r\nCookie: a=1; b=2\r\nContent-Length: 36\r\n\r\n\
             name=Zo%C3%AB+B&password=a%26b%3Dc+d",
        )
        .unwrap();
        assert_eq!((asked.method.as_str(), asked.path.as_str()), ("POST", "/sign-in"));
        assert_eq!((asked.typed("name"), asked.typed("password")), ("Zoë B", "a&b=c d"));
        assert_eq!((asked.cookie("b"), asked.cookie("c")), (Some("2"), None));
    }

    #[test]
    fn what_is_not_one_plain_request_is_refused() {
        let host = "Host: pipeos.local\r\n";
        for (text, status) in [
            (format!("GET http://other/ HTTP/1.1\r\n{host}\r\n"), 400),
            (format!("GET / HTTP/1.1\r\n{host}{host}\r\n"), 400),
            (format!("GET / HTTP/1.1\r\n{host} : folded\r\n\r\n"), 400),
            (format!("POST / HTTP/1.1\r\n{host}Content-Length: +5\r\n\r\nhello"), 400),
            (format!("POST / HTTP/1.1\r\n{host}Content-Length: 65537\r\n\r\n"), 413),
            (
                format!("POST / HTTP/1.1\r\n{host}Transfer-Encoding: chunked\r\n\r\n0\r\n\r\n"),
                501,
            ),
            (format!("GET / HTTP/1.1\r\nLong: {}\r\n\r\n", "x".repeat(40_000)), 431),
        ] {
            assert_eq!(read(&text), Err(Some(status)), "{}", &text[..40]);
        }
        assert_eq!(read("GET / HTTP/1.1\r\n"), Err(None));
    }
}
