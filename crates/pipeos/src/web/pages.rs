//! The pages themselves. Whether someone may open one was settled before
//! (`routes.rs`).

use door::{Account, Request, Response, Role, Secret};

use super::html::{On, alone, esc, field, group, icon, is_owner, page, picture, problem, row};
use super::http::{Answer, Asked};
use super::{Accounts, Web, held};
use crate::asks::NOT_AN_ANSWER;

/// A page that says why there is no other.
pub fn sorry(status: u16, why: &str) -> Answer {
    let body = hero("", "That did not work", why)
        + r#"<div class="go"><a class="btn" href="/">Back to the first page</a></div>"#;
    Answer::page(status, alone("That did not work", None, &body))
}

/// The same when the box itself could not do its part. Why is for the log:
/// whoever reads the page may be anyone.
pub fn not_now(why: &str) -> Answer {
    eprintln!("pipeos: a page was not shown: {why}");
    sorry(503, "The box could not do that just now. Try again in a moment.")
}

/// The files every page uses, which are in this program.
pub fn file(path: &str) -> Option<Answer> {
    let (kind, body): (_, &[u8]) = match path {
        "/box.css" => ("text/css", include_bytes!("look/box.css")),
        "/box.js" => ("text/javascript", include_bytes!("look/box.js")),
        "/cantarell-400.woff2" => ("font/woff2", include_bytes!("look/cantarell-400.woff2")),
        "/cantarell-700.woff2" => ("font/woff2", include_bytes!("look/cantarell-700.woff2")),
        _ => return None,
    };
    Some(Answer::file(kind, body.to_vec()).with("Cache-Control", "max-age=300".into()))
}

/// The same on a page that has its title already.
pub(super) fn verdict(picture: &str, title: &str, text: &str) -> String {
    format!(
        r#"<section class="hero">{picture}<h2>{}</h2><p class="quiet">{}</p></section>"#,
        esc(title),
        esc(text)
    )
}

pub(super) fn hero(picture: &str, title: &str, text: &str) -> String {
    format!(
        r#"<section class="hero">{picture}<h1 class="t">{}</h1><p class="quiet">{}</p></section>"#,
        esc(title),
        esc(text)
    )
}

/// What is typed, and the page's main button.
fn form(to: &str, inside: &str, button: &str) -> String {
    form_with("btn main pill", to, inside, button)
}

/// The same with a quiet button, where a page has more than one form.
pub(super) fn small_form(to: &str, inside: &str, button: &str) -> String {
    form_with("btn", to, inside, button)
}

fn form_with(class: &str, to: &str, inside: &str, button: &str) -> String {
    format!(
        r#"<form method="post" action="{to}" class="form">{inside}<div class="go"><button class="{class}">{button}</button></div></form>"#
    )
}

const PASSWORD_HINT: &str = "12 characters or more. Four ordinary words work well.";
const NEW_PASSWORD: &str = r#"autocomplete="new-password" minlength="12""#;
const STEPS: usize = 4;

impl Web {
    pub(super) fn open_page(&self, asked: &Asked, who: Option<&Account>, accounts: &Accounts) -> Answer {
        let done = match (asked.method.as_str(), asked.path.as_str(), who) {
            ("GET", "/setup", _) => Ok(self.setup_name("")),
            ("POST", "/setup/name", _) => self.give_name(asked),
            ("GET", "/setup/you", _) => Ok(setup_you("", "")),
            ("POST", "/setup/you", _) => self.claim(asked),
            ("GET", "/sign-in", Some(_)) => Ok(Answer::go_to("/")),
            ("GET", "/sign-in", None) => Ok(self.sign_in_page("Sign in to this box.", "", "")),
            ("POST", "/sign-in", _) => self.sign_in(asked),
            ("GET", "/recover", _) => Ok(recover_page("", "")),
            ("POST", "/recover", _) => Ok(self.recover(asked)),
            ("GET", "/", Some(who)) => Ok(self.home(who, accounts)),
            ("GET", "/cluster", Some(who)) => Ok(self.cluster(who, "")),
            ("GET", "/cluster/now", Some(who)) => Ok(Answer::page(200, self.cluster_now(who))),
            ("POST", "/cluster/accept", Some(who)) => Ok(self.accept_boxes(who, asked)),
            ("POST", "/cluster/rename", Some(who)) => {
                let name = asked.typed("name").trim().to_lowercase();
                Ok(self.cluster_changed(who, self.boxes.rename(asked.typed("id"), &name)))
            }
            ("POST", "/cluster/remove", Some(who)) => {
                Ok(self.cluster_changed(who, self.boxes.remove(asked.typed("id"))))
            }
            ("POST", "/cluster/count", Some(who)) => {
                let limit = asked.typed("below").parse().unwrap_or(0);
                let begun = self.boxes.begin_count(limit).map(|_| ());
                Ok(self.cluster_changed(who, begun))
            }
            ("POST", "/cluster/count/stop", Some(who)) => {
                self.boxes.stop_count();
                Ok(self.cluster_changed(who, Ok(())))
            }
            ("GET", "/jobs", Some(who)) => self.jobs(who, ""),
            ("GET", "/jobs/one", Some(who)) => self.one_job(who, asked.typed("job"), ""),
            ("POST", "/jobs/save", Some(who)) => self.save_job(who, asked),
            ("POST", "/jobs/run", Some(who)) => self.run_job(who, asked.typed("job")),
            ("POST", "/jobs/trust", Some(who)) => self.trust_job(who, asked),
            ("POST", "/jobs/lan", Some(who)) => self.lan_job(who, asked),
            ("POST", "/jobs/tls12", Some(who)) => self.tls12_job(who, asked),
            ("POST", "/jobs/remove", Some(who)) => self.remove_job(who, asked.typed("job")),
            ("GET", "/secrets", Some(who)) => self.secrets(who, ""),
            ("POST", "/secrets/add", Some(who)) => self.add_secret(who, asked),
            ("POST", "/secrets/remove", Some(who)) => self.remove_secret(who, asked),
            ("GET", "/leaving", Some(who)) => self.leaving(who),
            ("GET", "/results", Some(who)) => self.results(who, ""),
            ("GET", "/results/file", Some(who)) => self.result_file(who, "published", asked),
            ("GET", "/results/waiting", Some(who)) => self.result_file(who, "held", asked),
            ("POST", "/results/approve" | "/results/reject", Some(who)) => self.decide(who, asked),
            ("GET", "/updates", Some(who)) => self.updates(who, ""),
            ("GET", "/updates/back", Some(who)) => self.before_going_back(who),
            ("POST", "/updates/back", Some(who)) => self.go_back(who, asked.typed("version")),
            ("POST", "/updates/clock", Some(who)) => self.set_clock(who, asked.typed("seconds")),
            ("GET", "/me", Some(who)) => Ok(self.me(who, "")),
            ("POST", "/me/password", Some(who)) => Ok(self.my_password(who, asked)),
            ("POST", "/sign-out", Some(_)) => {
                held(&self.sessions).end(asked.cookie(super::COOKIE).unwrap_or_default());
                Ok(Answer::go_to("/sign-in"))
            }
            ("POST", "/recovery-code/kept", Some(_)) => self.ask(&Request::RecoveryCodeKept {}).map(|_| {
                let then = if asked.typed("then") == "setup" {
                    "/setup/done"
                } else {
                    "/users"
                };
                Answer::go_to(then)
            }),
            ("GET", "/setup/done", Some(_)) => Ok(self.ready()),
            ("GET", "/users", Some(who)) => Ok(self.users(who, accounts, "")),
            ("POST", "/users/add", Some(who)) => {
                let add = role(asked.typed("role")).map(|role| Request::AddAccount {
                    name: asked.typed("name").into(),
                    role,
                    password: secret(asked, "password"),
                });
                self.change_users(who, accounts, add)
            }
            ("POST", "/users/role", Some(who)) => {
                let set = role(asked.typed("role")).map(|role| Request::SetRole {
                    name: asked.typed("name").into(),
                    role,
                });
                self.change_users(who, accounts, set)
            }
            ("POST", "/users/remove", Some(who)) => {
                let name: String = asked.typed("name").into();
                let copied = accounts
                    .people
                    .iter()
                    .any(|one| one.name == name && !one.copied_to.is_empty());
                let remove = if copied {
                    Err("they are on other boxes too: take them off those first".into())
                } else {
                    Ok(Request::RemoveAccount { name })
                };
                self.change_users(who, accounts, remove)
            }
            ("POST", "/users/copy" | "/users/uncopy", Some(who)) => {
                Ok(self.copy_user(who, accounts, asked.typed("name"), asked.path == "/users/uncopy"))
            }
            ("POST", "/users/recovery-code", Some(_)) => self.new_code(),
            _ => Ok(sorry(404, "There is no such page.")),
        };
        done.unwrap_or_else(|why| not_now(&why))
    }

    pub(super) fn page(&self, who: &Account, at: &str, title: &str, body: &str) -> String {
        let on = On {
            box_name: &self.name_or_default(),
            in_a_cluster: self.boxes.in_a_cluster(),
        };
        page(&on, who, at, title, body)
    }

    pub(super) fn name_or_default(&self) -> String {
        self.box_name().unwrap_or_else(|| "pipeos".into())
    }

    // ---- setup

    fn setup_name(&self, why: &str) -> Answer {
        let name = field(
            "Name",
            "name",
            "text",
            &self.box_name().unwrap_or_default(),
            r#"autocapitalize="none" spellcheck="false" maxlength="63" autofocus"#,
        );
        let hint = "Small letters, numbers and dashes. A box named desk is at desk.local";
        let inside = problem(why) + &group("", &name, hint);
        let body = hero(
            &icon("box", "big"),
            "Name this box",
            "People reach it by this name on your network.",
        ) + &self.digits_here()
            + &form("/setup/name", &inside, "Continue");
        Answer::page(200, alone("Set up this box", Some((1, STEPS)), &body))
    }

    fn give_name(&self, asked: &Asked) -> Result<Answer, String> {
        let name = asked.typed("name").trim().to_lowercase();
        if let Err(why) = self.ask(&Request::SetName { name }) {
            return Ok(self.setup_name(&why));
        }
        // the name's own certificate, so that the new address works at once
        self.show_certificates()?;
        Ok(Answer::go_to("/setup/you"))
    }

    fn claim(&self, asked: &Asked) -> Result<Answer, String> {
        let name = asked.typed("name").trim();
        let request = Request::FirstOwner {
            name: name.into(),
            password: secret(asked, "password"),
        };
        match self.ask(&request) {
            Ok(Response::RecoveryCode { code }) => {
                let accounts = self.accounts()?;
                let account = accounts.people.first().ok_or(NOT_AN_ANSWER)?;
                Ok(self.signed_in(account, code_page(&code, "setup", Some((3, STEPS)))))
            }
            Ok(_) => Err(NOT_AN_ANSWER.into()),
            Err(why) => Ok(setup_you(name, &why)),
        }
    }

    fn ready(&self) -> Answer {
        let name = self.name_or_default();
        let (well, text) = match self.health() {
            Ok(()) => (true, "Health check passed.".to_string()),
            Err(why) => (false, why),
        };
        let rows = [
            (
                "yes",
                "ok",
                "It runs your office’s routine jobs",
                "Each result waits until a person approves it",
            ),
            (
                "no",
                "",
                "It never changes files on your server",
                "Or publishes unapproved results, unless you trust that job",
            ),
            (
                "world",
                "",
                "It asks two things: the time, and for a newer version",
                "Nothing else leaves it until you turn something on",
            ),
        ];
        let rows: String = rows
            .iter()
            .map(|(picture, class, name, second)| row(&icon(picture, class), name, second, ""))
            .collect();
        let body = hero(&picture(well), &format!("{name} is ready"), &text)
            + &group("", &rows, &format!("Its address is {name}.local"))
            + r#"<div class="go"><a class="btn main pill" href="/">Open the first screen</a></div>"#;
        Answer::page(200, alone("Set up this box", Some((STEPS, STEPS)), &body))
    }

    // ---- signing in

    fn sign_in_page(&self, text: &str, name: &str, why: &str) -> Answer {
        let fields = field("Name", "name", "text", name, r#"autocomplete="username" autofocus"#)
            + &field(
                "Password",
                "password",
                "password",
                "",
                r#"autocomplete="current-password""#,
            );
        let body = hero(&icon("box", "big"), &self.name_or_default(), text)
            + &form("/sign-in", &(problem(why) + &group("", &fields, "")), "Sign in")
            + r#"<div class="go"><a class="btn flat" href="/recover">Use the recovery code</a></div>"#;
        Answer::page(200, alone("Sign in", None, &body))
    }

    fn sign_in(&self, asked: &Asked) -> Result<Answer, String> {
        let request = Request::SignIn {
            name: asked.typed("name").into(),
            password: secret(asked, "password"),
        };
        match self.ask_with_password(&request) {
            Ok(Response::SignedIn { account }) => Ok(self.signed_in(&account, Answer::go_to("/"))),
            Ok(_) => Err(NOT_AN_ANSWER.into()),
            Err(None) => Ok(too_many()),
            Err(Some(why)) => Ok(self.sign_in_page("Sign in to this box.", asked.typed("name"), &why)),
        }
    }

    fn recover(&self, asked: &Asked) -> Answer {
        let name = asked.typed("name");
        let request = Request::Recover {
            code: secret(asked, "code"),
            name: name.into(),
            password: secret(asked, "password"),
        };
        match self.ask_with_password(&request) {
            Ok(_) => {}
            Err(None) => return too_many(),
            Err(Some(why)) => return recover_page(name, &why),
        }
        self.sign_in_page("Your password is changed. Sign in with the new one.", name, "")
    }

    // ---- the pages of someone signed in

    fn home(&self, who: &Account, accounts: &Accounts) -> Answer {
        // why is said to an Owner only: it can name files and disks
        let well = self.health().map_err(|why| {
            if is_owner(who) {
                why
            } else {
                "An Owner of this box can see why".into()
            }
        });
        let mut needs = String::new();
        let mut checks = match &well {
            Ok(()) => row(&icon("yes", "ok"), "Health", "Every check passed", ""),
            Err(why) => row(&icon("no", "bad"), "Health", why, ""),
        };
        if let Ok(Response::Clock { now, wrong, .. }) = self.ask(&Request::Clock {}) {
            let time = moment(now);
            match wrong {
                None => checks += &row(&icon("yes", "ok"), "Clock", &time, ""),
                Some(why) => {
                    let end = r#"<a class="btn" href="/updates">Set it</a>"#;
                    let end = if is_owner(who) { end } else { "" };
                    needs += &row(&icon("clock", ""), "The clock is wrong", &format!("{time}: {why}"), end);
                }
            }
        }
        checks += &row(&icon("yes", "ok"), "Version", &release::Version::built_as_text(), "");
        if is_owner(who)
            && let Some(last) = accounts.recovered.last()
        {
            needs += &row(
                &icon("key", ""),
                "The recovery code was used",
                &format!("Last on {}", moment(*last)),
                r#"<a class="btn" href="/users">See users</a>"#,
            );
        }
        if is_owner(who) && !accounts.code_kept {
            needs += &row(
                &icon("key", ""),
                "Nobody has the recovery code on paper",
                "Make a new one, and write it down",
                r#"<a class="btn" href="/users">See users</a>"#,
            );
        }
        if self.boxes.has_listened() {
            for gone in self.boxes.members().iter().filter(|one| !one.up) {
                needs += &row(
                    &icon("boxes", ""),
                    &format!("{} is not answering", gone.name),
                    "Is it switched on, and is its cable in?",
                    r#"<a class="btn" href="/cluster">See the cluster</a>"#,
                );
            }
        }
        let (title, text) = match &well {
            Ok(()) if needs.is_empty() => ("This box is working", "Nothing needs you."),
            Ok(()) => ("This box is working", ""),
            Err(why) => ("This box needs you", why.as_str()),
        };
        let mut body = verdict(&picture(well.is_ok()), title, text);
        if !needs.is_empty() {
            body += &group("Needs you", &needs, "");
        }
        if is_owner(who) && !self.boxes.in_a_cluster() {
            body += &self.live(who);
        }
        body += &group("Checks", &checks, "");
        Answer::page(200, self.page(who, "/", "Home", &body))
    }

    fn me(&self, who: &Account, why: &str) -> Answer {
        let fields = field(
            "Password now",
            "now",
            "password",
            "",
            r#"autocomplete="current-password""#,
        ) + &field("New password", "password", "password", "", NEW_PASSWORD);
        let inside = problem(why) + &group("Change your password", &fields, PASSWORD_HINT);
        let body = group("", &row(&icon("person", ""), &who.name, role_name(who.role), ""), "")
            + &form("/me/password", &inside, "Change it")
            + r#"<form method="post" action="/sign-out" class="go"><button class="btn">Sign out</button></form>"#;
        Answer::page(200, self.page(who, "/me", "You", &body))
    }

    fn my_password(&self, who: &Account, asked: &Asked) -> Answer {
        let check = Request::SignIn {
            name: who.name.clone(),
            password: secret(asked, "now"),
        };
        match self.ask_with_password(&check) {
            Ok(_) => {}
            Err(None) => return too_many(),
            Err(Some(_)) => return self.me(who, "that is not your password now"),
        }
        let change = Request::SetPassword {
            name: who.name.clone(),
            password: secret(asked, "password"),
        };
        let changed = match self.ask(&change) {
            Ok(Response::Accounts { accounts, .. }) => accounts.into_iter().find(|account| account.name == who.name),
            Ok(_) => None,
            Err(why) => return self.me(who, &why),
        };
        // signed out everywhere by the change, and in again here
        match changed {
            Some(account) => self.signed_in(&account, Answer::go_to("/me")),
            None => Answer::go_to("/sign-in"),
        }
    }

    fn users(&self, who: &Account, accounts: &Accounts, why: &str) -> Answer {
        let (mut people, mut names) = (String::new(), String::new());
        let members = self.boxes.members();
        let others = members.len() > 1;
        for account in &accounts.people {
            let name = esc(&account.name);
            let remove = format!(
                r#"<form method="post" action="/users/remove" data-sure="Remove {name}?" data-lost="They are signed out at once and cannot sign in again."><input type="hidden" name="name" value="{name}"><button class="btn" aria-label="Remove {name}">Remove</button></form>"#
            );
            let mut second = role_name(account.role).to_string();
            let mut end = remove;
            let box_name = |id: &String| {
                let found = members.iter().find(|one| one.id == *id);
                found.map_or("a box that is gone", |one| one.name.as_str())
            };
            if let Some(from) = &account.from {
                second += &format!(". Copied here from {}, and changed there", box_name(from));
            } else if others {
                let press = |to: &str, more: &str, button: &str| {
                    format!(
                        r#"<form method="post" action="/users/{to}"{more}><input type="hidden" name="name" value="{name}"><button class="btn">{button}</button></form>"#
                    )
                };
                if account.copied_to.is_empty() {
                    end = press("copy", "", "Copy to every box") + &end;
                } else {
                    let on: Vec<&str> = account.copied_to.iter().map(box_name).collect();
                    second += &format!(". Also on {}", on.join(", "));
                    let sure = format!(
                        r#" data-sure="Take {name} off the other boxes?" data-lost="They can still sign in on this one.""#
                    );
                    end = press("copy", "", "Copy again") + &press("uncopy", &sure, "Take off the others") + &end;
                }
            }
            people += &row(&icon("person", ""), &account.name, &second, &end);
            names += &format!("<option>{name}</option>");
        }
        let roles = r#"<li><label class="entry"><span>Role</span><select name="role"><option value="viewer">Viewer: sees how the box is</option><option value="reviewer">Reviewer: also approves results</option><option value="owner">Owner: everything</option></select></label></li>"#;
        let add = field("Name", "name", "text", "", r#"autocomplete="off" maxlength="200""#)
            + &field("Password", "password", "password", "", NEW_PASSWORD)
            + roles;
        let change = format!(
            r#"<li><label class="entry"><span>Who</span><select name="name">{names}</select></label></li>{roles}"#
        );
        let button =
            r#"<form method="post" action="/users/recovery-code"><button class="btn">Make a new code</button></form>"#;
        let mut code = row(&icon("key", ""), "Recovery code", "A new one ends the old one", button);
        for at in accounts.recovered.iter().rev() {
            code += &row(&icon("clock", ""), "The code was used", &moment(*at), "");
        }
        let body = problem(why)
            + &group(
                "People",
                &people,
                if others {
                    "Two Owners at most, and always one. Someone who is copied to every box can sign in when pipeos.local moves. Copy them again after a change to their password or role."
                } else {
                    "Two Owners at most, and always one."
                },
            )
            + &small_form("/users/add", &group("Add someone", &add, PASSWORD_HINT), "Add")
            + &small_form(
                "/users/role",
                &group("Change a role", &change, "It holds at once, and they are signed out."),
                "Change",
            )
            + &group("If every Owner forgets their password", &code, "");
        Answer::page(200, self.page(who, "/users", "Users", &body))
    }

    /// Asks for a change to the accounts. Whoever's it is, is signed out by it.
    fn change_users(
        &self,
        who: &Account,
        accounts: &Accounts,
        change: Result<Request, String>,
    ) -> Result<Answer, String> {
        match change.and_then(|request| self.ask(&request)) {
            Ok(_) => Ok(Answer::go_to("/users")),
            Err(why) => Ok(self.users(who, accounts, &why)),
        }
    }

    /// Copies someone to every other box, or takes those copies away.
    fn copy_user(&self, who: &Account, accounts: &Accounts, name: &str, take_away: bool) -> Answer {
        let Some(account) = accounts.people.iter().find(|one| one.name == name) else {
            return self.users(who, accounts, "there is no account with that name");
        };
        if account.from.is_some() {
            return self.users(who, accounts, "that account is copied from the box it was made on");
        }
        let (to, failed) = self.boxes.copy_account(name, &account.copied_to, take_away);
        let noted = self.ask(&Request::SetCopies { name: name.into(), to });
        match (noted, failed.is_empty()) {
            (Err(why), _) => self.users(who, accounts, &why),
            (Ok(_), true) => Answer::go_to("/users"),
            (Ok(_), false) => match self.accounts() {
                Ok(now) => self.users(who, &now, &format!("not on every box: {}", failed.join("; "))),
                Err(why) => not_now(&why),
            },
        }
    }

    fn new_code(&self) -> Result<Answer, String> {
        match self.ask(&Request::NewRecoveryCode {})? {
            Response::RecoveryCode { code } => Ok(code_page(&code, "users", None)),
            _ => Err(NOT_AN_ANSWER.into()),
        }
    }
}

fn setup_you(name: &str, why: &str) -> Answer {
    let fields = field(
        "Your name",
        "name",
        "text",
        name,
        r#"autocomplete="username" maxlength="200" autofocus"#,
    ) + &field("Password", "password", "password", "", NEW_PASSWORD);
    let body = hero(
        &icon("person", "big"),
        "Make your sign-in",
        "You are this box’s Owner. Add a second Owner later, so it does not depend on one person.",
    ) + &form(
        "/setup/you",
        &(problem(why) + &group("", &fields, PASSWORD_HINT)),
        "Continue",
    );
    Answer::page(200, alone("Set up this box", Some((2, STEPS)), &body))
}

/// The code, this once. The box has to be ticked before the page goes on.
fn code_page(code: &Secret, then: &str, step: Option<(usize, usize)>) -> Answer {
    let words: Vec<&str> = code.text().split(' ').collect();
    let lines: Vec<String> = words.chunks(2).map(|two| esc(&two.join(" "))).collect();
    let body = hero(
        &icon("key", "big"),
        "Keep this code",
        "The only way in if every Owner forgets their password. Nobody else has it, including us.",
    ) + &format!(
        r#"<p class="list code">{}</p><form method="post" action="/recovery-code/kept" class="form"><input type="hidden" name="then" value="{then}"><ul class="list"><li><label class="row"><input type="checkbox" required><span class="text"><b>I have written it on paper</b><small>It is not shown again. Keep it away from the box.</small></span></label></li></ul><div class="go"><button class="btn main pill">Continue</button></div></form>"#,
        lines.join("<br>")
    );
    Answer::page(200, alone("Keep this code", step, &body))
}

fn recover_page(name: &str, why: &str) -> Answer {
    let fields = field(
        "Recovery code",
        "code",
        "text",
        "",
        r#"autocomplete="off" autocapitalize="none" spellcheck="false" autofocus"#,
    ) + &field("Your name", "name", "text", name, r#"autocomplete="username""#)
        + &field("New password", "password", "password", "", NEW_PASSWORD);
    let body = hero(
        &icon("key", "big"),
        "Use the recovery code",
        "It gives an Owner a new password. Every Owner sees that it was used.",
    ) + &form(
        "/recover",
        &(problem(why) + &group("", &fields, PASSWORD_HINT)),
        "Change my password",
    );
    Answer::page(200, alone("Use the recovery code", None, &body))
}

fn too_many() -> Answer {
    sorry(429, "Many people are signing in at once. Try again in a moment.")
}

fn secret(asked: &Asked, field: &str) -> Secret {
    Secret::new(asked.typed(field).into())
}

fn role(typed: &str) -> Result<Role, String> {
    match typed {
        "owner" => Ok(Role::Owner),
        "reviewer" => Ok(Role::Reviewer),
        "viewer" => Ok(Role::Viewer),
        _ => Err("choose what they may do".into()),
    }
}

fn role_name(role: Role) -> &'static str {
    match role {
        Role::Owner => "Owner",
        Role::Reviewer => "Reviewer",
        Role::Viewer => "Viewer",
    }
}

/// A moment, as a page says it.
pub(super) fn moment(seconds: u64) -> String {
    let (hour, minute) = (seconds / 3600 % 24, seconds / 60 % 60);
    format!("{} {hour:02}:{minute:02} UTC", release::list::Day::from_clock(seconds))
}
