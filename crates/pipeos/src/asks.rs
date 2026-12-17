//! How the dashboard and the cluster ask `pipeosd`: a refusal is an error
//! with its reason, which is what a page shows.

use std::path::{Path, PathBuf};
use std::time::Duration;

use door::{Request, Response};

/// Said when the answer is to another question.
pub const NOT_AN_ANSWER: &str = "pipeosd answered something else";

/// The door, for those who ask through it often.
#[derive(Debug, Clone)]
pub struct Asks(PathBuf);

impl Asks {
    pub fn at(door: &Path) -> Self {
        Asks(door.into())
    }

    pub fn ask(&self, request: &Request) -> Result<Response, String> {
        self.ask_within(request, door::TIMEOUT)
    }

    /// The same for something that takes longer than an ordinary answer.
    pub fn ask_within(&self, request: &Request, limit: Duration) -> Result<Response, String> {
        match door::ask_within(&self.0, request, limit) {
            Ok(Response::Refused { reason }) => Err(reason),
            Ok(response) => Ok(response),
            Err(_) => Err("the box is busy, try again in a moment".into()),
        }
    }
}
