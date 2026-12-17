//! The pages about other boxes: the ones that wait to be accepted, and the
//! ones in this box's cluster (`docs/cluster.md`).

use door::Account;

use super::Web;
use super::html::{alone, esc, group, icon, is_owner, problem, row};
use super::http::{Answer, Asked};
use super::pages::{hero, small_form};
use crate::boxes::Shown;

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
            );
        }
        if !self.boxes.in_a_cluster() && !is_owner(who) {
            body += &hero("", "One box", "This box is not in a cluster.");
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

fn six(digits: u32) -> String {
    format!("{:03} {:03}", digits / 1000, digits % 1000)
}
