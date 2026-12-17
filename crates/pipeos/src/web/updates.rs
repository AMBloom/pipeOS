//! The Updates page (#376): which version runs, whether there is a newer one,
//! what became of those that were tried, the way back, and the clock, which
//! is what makes the version list look out of date when it is wrong.

use door::{Account, Request, Response, Tried};

use super::Web;
use super::html::{alone, esc, group, icon, is_owner, picture, problem, row};
use super::http::Answer;
use super::pages::{hero, moment, verdict};
use crate::asks::NOT_AN_ANSWER;

impl Web {
    pub(super) fn updates(&self, who: &Account, why: &str) -> Result<Answer, String> {
        let Response::Versions {
            running,
            waiting,
            tried,
            ..
        } = self.ask(&Request::Versions {})?
        else {
            return Err(NOT_AN_ANSWER.into());
        };
        let Response::Offer {
            newer,
            signed,
            problem: unknown,
            ..
        } = self.ask(&Request::Offer {})?
        else {
            return Err(NOT_AN_ANSWER.into());
        };
        let Response::Clock { now, wrong, .. } = self.ask(&Request::Clock {})? else {
            return Err(NOT_AN_ANSWER.into());
        };

        let rejected = tried.last().filter(|last| !last.kept);
        let (well, title, text) = match (&waiting, rejected, &newer, &unknown) {
            (Some(version), ..) => (
                true,
                format!("{version} is tried next"),
                "The box tries it the next time it starts.".to_string(),
            ),
            (None, Some(last), ..) => (
                true,
                format!("Back on {running}"),
                format!(
                    "{} was tried and did not stay{}. Your people and files are still here.",
                    last.version,
                    last.reason.as_ref().map_or(String::new(), |why| format!(": {why}"))
                ),
            ),
            (None, None, Some(newer), _) => (
                true,
                format!("{newer} is ready"),
                "Nothing is installed by itself. For now an update is installed from a file, with pipeos update."
                    .into(),
            ),
            (None, None, None, Some(why)) => (
                true,
                format!("This box runs {running}"),
                format!("Whether there is a newer version is not known: {why}."),
            ),
            (None, None, None, None) => (
                true,
                "Up to date".into(),
                format!(
                    "{running} is the newest version, by the list of {}.",
                    signed.unwrap_or_default()
                ),
            ),
        };
        let mut body = problem(why) + &verdict(&picture(well), &title, &text);

        let mut versions = row(&icon("yes", "ok"), &running, "", r#"<span class="ok">Running</span>"#);
        // what there is to go back to; that there is nothing is no problem
        if let Ok(Response::GoBackPlan { version, .. }) = self.ask(&Request::GoBackPlan {}) {
            let end = r#"<a class="btn" href="/updates/back">Go back</a>"#;
            let end = if is_owner(who) { end } else { "" };
            versions += &row(
                &icon("down", ""),
                &version,
                "Kept on the box, so going back needs no download",
                end,
            );
        }
        versions += &tried
            .iter()
            .rev()
            .filter(|one| !one.kept)
            .map(not_kept)
            .collect::<String>();
        body += &group("Versions on this box", &versions, "");

        // with a list that is out of date the clock may be what is wrong
        let (second, odd) = match &wrong {
            None => (moment(now), unknown.is_some()),
            Some(why) => (format!("{}: {why}", moment(now)), true),
        };
        let set = r#"<form method="post" action="/updates/clock" data-clock><input type="hidden" name="seconds"><button class="btn">Set it from this device</button></form>"#;
        let end = if odd && is_owner(who) { set } else { "" };
        let mark = if wrong.is_none() {
            icon("yes", "ok")
        } else {
            icon("clock", "")
        };
        body += &group("The clock", &row(&mark, "The box’s clock", &second, end), "");
        Ok(Answer::page(200, self.page(who, "/updates", "Updates", &body)))
    }

    /// What would happen, for the Owner to read before saying yes.
    pub(super) fn before_going_back(&self, who: &Account) -> Result<Answer, String> {
        let (version, lost) = match self.ask(&Request::GoBackPlan {}) {
            Ok(Response::GoBackPlan { version, lost, .. }) => (version, lost),
            Ok(_) => return Err(NOT_AN_ANSWER.into()),
            Err(why) => return self.updates(who, &why),
        };
        let lost: String = lost
            .iter()
            .map(|part| {
                row(
                    &icon("no", "bad"),
                    &format!("Changes to the {part} since the update"),
                    "",
                    "",
                )
            })
            .collect();
        let lost = if lost.is_empty() {
            group("Lost", &row(&icon("yes", "ok"), "Nothing", "", ""), "")
        } else {
            group("Lost", &lost, "These are as they were before the update.")
        };
        let version = esc(&version);
        let body = verdict(
            "",
            &format!("Go back to {version}?"),
            "The box restarts once and is away for a few minutes. People, jobs and files stay.",
        ) + &lost
            + &format!(
                r#"<form method="post" action="/updates/back" class="form"><input type="hidden" name="version" value="{version}"><div class="go"><a class="btn" href="/updates">Stay</a> <button class="btn main">Go back</button></div></form>"#
            );
        Ok(Answer::page(200, self.page(who, "/updates", "Updates", &body)))
    }

    /// `version` is the one that was read and agreed to.
    pub(super) fn go_back(&self, who: &Account, version: &str) -> Result<Answer, String> {
        match self.ask(&Request::GoBackPlan {}) {
            Ok(Response::GoBackPlan { version: now, .. }) if now == version => {}
            Ok(_) => return self.updates(who, "the version to go back to is another one now; read it again"),
            Err(why) => return self.updates(who, &why),
        }
        match self.door.ask_within(&Request::GoBack {}, door::UPDATE_LIMIT) {
            Ok(Response::GoingBack { version, .. }) => {
                let body = hero(
                    &picture(true),
                    &format!("Going back to {version}"),
                    "The box restarts now. This page goes on by itself when the box is back, and you sign in again.",
                );
                let body = format!("<div data-restarts>{body}</div>");
                Ok(Answer::page(200, alone("Restarting", None, &body)))
            }
            Ok(_) => Err(NOT_AN_ANSWER.into()),
            Err(why) => self.updates(who, &why),
        }
    }

    pub(super) fn set_clock(&self, who: &Account, seconds: &str) -> Result<Answer, String> {
        let Ok(seconds) = seconds.parse() else {
            return self.updates(who, "this device did not say what time it is");
        };
        match self.ask(&Request::SetClock { seconds }) {
            Ok(_) => Ok(Answer::go_to("/updates")),
            Err(why) => self.updates(who, &why),
        }
    }
}

fn not_kept(one: &Tried) -> String {
    let why = one.reason.as_deref().unwrap_or("It did not stay");
    row(
        &icon("no", "bad"),
        &one.version,
        why,
        r#"<span class="bad">Rejected</span>"#,
    )
}
