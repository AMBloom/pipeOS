//! The pages about other boxes: the ones that wait to be accepted, and the
//! ones in this box's cluster (`docs/cluster.md`).

use std::time::Duration;

use door::Account;

use super::Web;
use super::html::{alone, esc, group, icon, is_owner, problem, row};
use super::http::{Answer, Asked};
use super::pages::{hero, small_form, verdict};
use crate::boxes::{Measured, SHORT, STANDARD, Share, Shown};

impl Web {
    /// The boxes, as they are this moment. The page asks for it again every
    /// few seconds.
    pub(super) fn live(&self, who: &Account) -> String {
        format!(
            r#"<div class="live" data-live="/cluster/now" aria-live="polite">{}</div>"#,
            self.cluster_now(who)
        )
    }

    pub(super) fn cluster_now(&self, who: &Account) -> String {
        let mut now = String::new();
        if self.boxes.in_a_cluster() {
            let rows: String = self.boxes.members().iter().map(member).collect();
            now += &group("Boxes", &rows, "Each keeps its own people, jobs and files.");
            now += &self.count();
            if is_owner(who) {
                now += &self.count_form();
            }
        }
        if is_owner(who) {
            now += &self.waiting();
        }
        now
    }

    /// The new boxes, all chosen already, and one button.
    fn waiting(&self) -> String {
        let waiting = self.boxes.waiting();
        if waiting.is_empty() {
            return String::new();
        }
        let rows: String = waiting
            .iter()
            .map(|one| {
                format!(
                    r#"<li><label class="row"><input type="checkbox" name="{id}" checked><span class="text"><b>{model}</b><small>Box {short}, check {digits}</small></span></label></li>"#,
                    id = esc(&one.id),
                    model = esc(&one.model),
                    short = esc(&one.id[..4]),
                    digits = six(one.digits),
                )
            })
            .collect();
        let (title, button) = match waiting.len() {
            1 => ("A new box is waiting", "Accept it"),
            _ => ("New boxes are waiting", "Accept them"),
        };
        let hint = "The same six digits are on the new box’s own screen. If you do not compare them, somebody on your \
                    network could pass another machine off as yours.";
        format!(
            r#"<form method="post" action="/cluster/accept" class="form">{}<div class="go"><button class="btn main pill">{button}</button></div></form>"#,
            group(title, &rows, hint)
        )
    }

    /// The measurement that runs, or the last result.
    fn count(&self) -> String {
        let (now, before) = self.boxes.count_now();
        if let Some(now) = now {
            let what = if now.together {
                "Every box together"
            } else {
                "This box alone, to have a time to compare with"
            };
            let second = format!(
                "{} percent, {} seconds",
                (now.progress * 100.0).floor(),
                now.took.as_secs()
            );
            let rows = row(&icon("boxes", ""), what, &second, "") + &strip(&now.shares, &now.pieces);
            let hint = format!(
                "The record gaps between the primes below {}. Each box takes the next piece when it has finished one.",
                words(now.limit)
            );
            return group("Measuring", &rows, &hint);
        }
        before.first().map_or_else(String::new, measured)
    }

    /// The button that starts a measurement, or stops it.
    fn count_form(&self) -> String {
        if self.boxes.count_now().0.is_some() {
            return r#"<form method="post" action="/cluster/count/stop" class="form"><div class="go"><button class="btn">Stop</button></div></form>"#.into();
        }
        let hint = format!(
            "The same sum each time: the record gaps between the primes below {}, on this box alone and then on \
             every box. The answer is known, so it is checked. It says how well the boxes share out plain \
             computing, and nothing about the network or the storage.",
            words(STANDARD)
        );
        format!(
            r#"<form method="post" action="/cluster/count" class="form">{}<div class="go"><button class="btn" name="below" value="{STANDARD}">Measure</button> <button class="btn" name="below" value="{SHORT}">A short try</button></div></form>"#,
            group("Measure", "", &hint)
        )
    }

    pub(super) fn cluster(&self, who: &Account, why: &str) -> Answer {
        let mut body = problem(why) + &self.live(who);
        let others: Vec<Shown> = self.boxes.members().into_iter().filter(|one| !one.is_this).collect();
        if is_owner(who) && !others.is_empty() {
            let choice = |boxes: &[Shown]| -> String {
                let options: String = boxes
                    .iter()
                    .map(|one| format!(r#"<option value="{}">{}</option>"#, esc(&one.id), esc(&one.name)))
                    .collect();
                format!(r#"<li><label class="entry"><span>Box</span><select name="id">{options}</select></label></li>"#)
            };
            let name = r#"<li><label class="entry"><span>New name</span><input type="text" name="name" required maxlength="63" autocapitalize="none" autocomplete="off" spellcheck="false"></label></li>"#;
            body += &small_form(
                "/cluster/rename",
                &group(
                    "Give a box a name",
                    &(choice(&self.boxes.members()) + name),
                    "Small letters, numbers and dashes. A box named desk is at desk.local",
                ),
                "Give it",
            );
            body += &small_form(
                "/cluster/remove",
                &group(
                    "Take a box out",
                    &choice(&others),
                    "It keeps its own data. Every phone and computer that trusted pipeos.local is asked to trust it again.",
                ),
                "Take it out",
            )
            .replace(
                "<form ",
                r#"<form data-sure="Take this box out of the cluster?" data-lost="To have it back, it has to be accepted again." "#,
            );
        }
        if !self.boxes.in_a_cluster() && !is_owner(who) {
            body += &verdict("", "One box", "This box is not in a cluster.");
        }
        Answer::page(200, self.page(who, "/cluster", "Cluster", &body))
    }

    pub(super) fn accept_boxes(&self, who: &Account, asked: &Asked) -> Answer {
        let ids: Vec<&str> = asked.form.keys().map(String::as_str).collect();
        let problems = self.boxes.accept(&ids);
        self.cluster_changed(
            who,
            if problems.is_empty() {
                Ok(())
            } else {
                Err(problems.join("; "))
            },
        )
    }

    pub(super) fn cluster_changed(&self, who: &Account, done: Result<(), String>) -> Answer {
        match done {
            Ok(()) => Answer::go_to("/cluster"),
            Err(why) => self.cluster(who, &why),
        }
    }

    /// On a box that waits, the digits to compare with another box's page.
    pub(super) fn digits_here(&self) -> String {
        let rows: String = self
            .boxes
            .digits_here()
            .into_iter()
            .map(|digits| row(&icon("boxes", ""), &format!("Check {}", six(digits)), "", ""))
            .collect();
        if rows.is_empty() {
            return rows;
        }
        group(
            "Another box can take this one in",
            &rows,
            "Compare this with that box’s page, and accept it there. Then there is nothing to do here.",
        )
    }

    /// A box that joined a cluster and has no people of its own.
    pub(super) fn nobody_here(&self) -> Answer {
        let rows: String = self
            .boxes
            .members()
            .iter()
            .filter(|one| !one.is_this)
            .map(|one| {
                let name = esc(&one.name);
                let end = format!(r#"<a class="btn" href="https://{name}.local/">Open</a>"#);
                let second = if one.up { "" } else { "Not answering" };
                row(&icon("box", ""), &one.name, second, if one.up { &end } else { "" })
            })
            .collect();
        let body = hero(
            &icon("boxes", "big"),
            &format!("This is {}", self.name_or_default()),
            "It is part of a cluster, and nobody has an account on it. Sign in on the box you were using.",
        ) + &group("The other boxes", &rows, "");
        Answer::page(200, alone("Part of a cluster", None, &body))
    }
}

fn member(one: &Shown) -> String {
    let mut second = Vec::new();
    if one.up {
        second.push(match one.well {
            Some(true) => "Working".to_string(),
            Some(false) => "Needs somebody".to_string(),
            None => "Here".to_string(),
        });
        if one.has_name {
            second.push("answers to pipeos.local".into());
        }
        if !one.version.is_empty() {
            second.push(format!("version {}", one.version));
        }
    } else {
        second.push(match one.heard {
            Some(ago) if ago.as_secs() < 120 => format!("Not answering, last heard {} seconds ago", ago.as_secs()),
            Some(ago) => format!("Not answering, last heard {} minutes ago", ago.as_secs() / 60),
            None => "Not answering".into(),
        });
    }
    let picture = match (one.up, one.well) {
        (false, _) | (_, Some(false)) => icon("no", "bad"),
        _ => icon("yes", "ok"),
    };
    let end = if one.is_this {
        r#"<span class="quiet">This box</span>"#.to_string()
    } else if one.up {
        format!(r#"<a class="btn" href="https://{}.local/">Open</a>"#, esc(&one.name))
    } else {
        String::new()
    };
    row(&picture, &one.name, &second.join(", "), &end)
}

/// A result: whether it is right, the two times, and what they come to.
fn measured(one: &Measured) -> String {
    let largest = one.records.last().map_or_else(String::new, |gap| {
        format!(", the largest {} after {}", gap.size, spaced(gap.after))
    });
    let found = format!(
        "{} primes and {} record gaps below {}{largest}",
        spaced(one.primes),
        one.records.len(),
        words(one.limit)
    );
    let mut rows = if one.right {
        row(&icon("yes", "ok"), "Right: it is what is published", &found, "")
    } else {
        row(&icon("no", "bad"), "Wrong: it is not what is published", &found, "")
    };
    rows += &row("", &format!("This box alone: {}", seconds(one.alone)), "", "");
    if one.boxes > 1 {
        let part = 100.0 * one.joining.as_secs_f64() / one.together.as_secs_f64().max(0.001);
        rows += &row(
            "",
            &format!("{} boxes together: {}", one.boxes, seconds(one.together)),
            &format!("{:.1} times faster, of {} at most", one.faster(), one.boxes),
            "",
        );
        rows += &row(
            "",
            &format!(
                "Joining the pieces: {:.1} thousandths of a second",
                one.joining.as_secs_f64() * 1000.0
            ),
            &format!("{part:.2} percent of the time. One box does it, however many there are"),
            "",
        );
    }
    if one.busy {
        rows += &row(
            &icon("no", "warn"),
            "The box had other work",
            "This goes after everything else, so its times say less",
            "",
        );
    }
    rows += &strip(&one.shares, &one.pieces);
    rows += &format!(r#"<li><p class="result">{}</p></li>"#, esc(&one.line()));
    let hint = if one.limit == STANDARD {
        "The line at the end is the whole result, to hold beside another cluster’s."
    } else {
        "A short try. Its times are not for comparing."
    };
    group("How the boxes work together", &rows, hint)
}

/// The numbers from nothing to the limit as a strip, each piece in the
/// colour of the box that sieved it, and under it which box has which.
fn strip(shares: &[Share], pieces: &[Option<usize>]) -> String {
    let piece = |(at, who): (usize, &Option<usize>)| {
        let class = who.map_or_else(|| "none".into(), |who| format!("b{}", who % 8));
        format!(r#"<rect class="{class}" x="{at}" width="1.05" height="1"/>"#)
    };
    let bars: String = pieces.iter().enumerate().map(piece).collect();
    let name = |(at, share): (usize, &Share)| {
        let lost = if share.lost { ", stopped answering" } else { "" };
        format!(
            r#"<span><svg class="dot" viewBox="0 0 1 1" aria-hidden="true"><rect class="b{}" width="1" height="1"/></svg>{}: {} pieces{lost}</span>"#,
            at % 8,
            esc(&share.name),
            share.pieces
        )
    };
    let names: String = shares.iter().enumerate().map(name).collect();
    format!(
        r#"<li><div class="strip"><svg viewBox="0 0 {} 1" preserveAspectRatio="none" role="img" aria-label="Which box sieved which piece"><rect class="none" width="100%" height="1"/>{bars}</svg><p class="quiet">{names}</p></div></li>"#,
        pieces.len().max(1)
    )
}

fn seconds(took: Duration) -> String {
    format!("{:.1} seconds", took.as_secs_f64())
}

/// A limit in words, as the choice and the result have it.
fn words(limit: u64) -> String {
    match limit {
        10_000_000_000 => "ten billion".into(),
        100_000_000_000 => "a hundred billion".into(),
        1_000_000_000_000 => "a thousand billion".into(),
        other => spaced(other),
    }
}

/// A number with a comma between thousands.
fn spaced(number: u64) -> String {
    let digits = number.to_string();
    let mut spaced = String::new();
    for (at, digit) in digits.char_indices() {
        if at > 0 && (digits.len() - at).is_multiple_of(3) {
            spaced.push(',');
        }
        spaced.push(digit);
    }
    spaced
}

fn six(digits: u32) -> String {
    format!("{:03} {:03}", digits / 1000, digits % 1000)
}
