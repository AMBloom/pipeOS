//! The pages about jobs and what they leave (#386, #389). Jobs are the
//! Owner's alone: whoever writes a script decides what the box does. What a
//! job left is first seen by an Owner or a Reviewer, and by everybody once
//! one of them approved it.

use std::fs;
use std::path::{Path, PathBuf};

use door::{
    Account, DEFAULT_EGRESS_MAX_BYTES, Decided, Decision, EgressSummary, Job, Request, Response, Role, SecretInfo, When,
};

use super::Web;
use super::html::{esc, field, group, icon, page_link, problem, row};
use super::http::{Answer, Asked};
use super::pages::{moment, verdict};
use crate::asks::NOT_AN_ANSWER;

const DAYS: [&str; 7] = [
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
    "Sunday",
];

/// What a new job's script starts as.
const EXAMPLE: &str =
    "#!/bin/sh\n# What this leaves in \"$RESULTS\" waits for somebody to approve it.\ndate > \"$RESULTS/hello.txt\"\n";

/// How many runs of a side are listed, the latest first: every job's 20
/// that wait fit.
const LISTED: usize = 1000;

/// How many files are read and sent at once: each is in memory whole.
const FILES_AT_ONCE: usize = 4;

/// And by one person, so that one cannot keep the others from theirs.
const FILES_EACH: usize = 2;

/// How many published runs are shown, the latest first.
const SHOWN: usize = 50;

/// One run whose files are on the box.
struct Left {
    job: String,
    run: u64,
    files: Vec<String>,
}

struct JobDraft<'a> {
    job: Option<&'a Job>,
    name: &'a str,
    script: &'a str,
    when: Option<&'a When>,
    secrets: &'a [SecretInfo],
}

impl Web {
    pub(super) fn the_jobs(&self) -> Result<(Vec<Job>, PathBuf), String> {
        match self.ask(&Request::Jobs {})? {
            Response::Jobs { jobs, results } => Ok((jobs, results.into())),
            _ => Err(NOT_AN_ANSWER.into()),
        }
    }

    pub(super) fn jobs(&self, who: &Account, why: &str) -> Result<Answer, String> {
        let (jobs, _) = self.the_jobs()?;
        let rows: String = jobs
            .iter()
            .map(|job| {
                let mark = match job.runs.first() {
                    Some(last) if last.problem.is_some() => icon("no", "bad"),
                    Some(_) => icon("yes", "ok"),
                    None => icon("clock", ""),
                };
                let end = format!(r#"<a class="btn" href="/jobs/one?job={}">Open</a>"#, esc(&job.name));
                row(&mark, &job.name, &how(job), &end)
            })
            .collect();
        let new = r#"<div class="go"><a class="btn main pill" href="/jobs/one">New job</a></div>"#;
        let body = if jobs.is_empty() {
            problem(why)
                + &verdict(
                    &icon("clock", "big"),
                    "No jobs yet",
                    "A job is a script that the box runs at the times you choose.",
                )
                + new
        } else {
            problem(why) + &group("Jobs", &rows, "") + new
        };
        Ok(Answer::page(200, self.page(who, "/jobs", "Jobs", &body)))
    }

    /// One job to look at and change, or a new one.
    pub(super) fn one_job(&self, who: &Account, name: &str, why: &str) -> Result<Answer, String> {
        let secrets = self.the_secrets()?;
        if name.is_empty() {
            let draft = JobDraft {
                job: None,
                name: "",
                script: EXAMPLE,
                when: None,
                secrets: &secrets,
            };
            return Ok(self.job_form(who, &draft, why));
        }
        let (jobs, _) = self.the_jobs()?;
        let Some(job) = jobs.into_iter().find(|job| job.name == name) else {
            return self.jobs(who, &format!("there is no job {name}"));
        };
        let script = match self.ask(&Request::Script { job: name.into() })? {
            Response::Script { script } => script,
            _ => return Err(NOT_AN_ANSWER.into()),
        };
        let draft = JobDraft {
            job: Some(&job),
            name,
            script: &script,
            when: job.when.as_ref(),
            secrets: &secrets,
        };
        Ok(self.job_form(who, &draft, why))
    }

    fn job_form(&self, who: &Account, draft: &JobDraft<'_>, why: &str) -> Answer {
        let (job, name, script, when, known_secrets) = (draft.job, draft.name, draft.script, draft.when, draft.secrets);
        let fixed = if job.is_some() { "readonly" } else { "autofocus" };
        let more = format!(r#"autocapitalize="none" spellcheck="false" maxlength="63" {fixed}"#);
        let mut what = field("Name", "job", "text", name, &more);
        // the first line end in a text area is not part of what is in it
        what += &format!(
            r#"<li><label class="entry"><span>Script</span><textarea name="script" rows="10" required spellcheck="false" autocapitalize="none">{}{}</textarea></label></li>"#,
            "\n",
            esc(script)
        );
        let days: String = DAYS
            .iter()
            .enumerate()
            .map(|(number, day)| {
                let on = when.is_some_and(|when| when.days.iter().any(|on| usize::from(*on) == number));
                let on = if on { " checked" } else { "" };
                format!(
                    r#"<li><label class="row"><span class="text"><b>{day}</b></span><input type="checkbox" name="day{number}"{on}></label></li>"#
                )
            })
            .collect();
        let time = when.map_or("09:00".into(), |when| format!("{:02}:{:02}", when.hour, when.minute));
        let zone = when.map_or("UTC", |when| &when.zone);
        let times = field("Time", "time", "time", &time, "")
            + &field(
                "Time zone",
                "zone",
                "text",
                zone,
                r#"spellcheck="false" maxlength="64""#,
            );
        let egress = job.map(|j| &j.egress);
        let hosts_text = egress.map_or(String::new(), |e| e.hosts.join("\n"));
        let max_mb = egress.and_then(|e| e.max_bytes).unwrap_or(DEFAULT_EGRESS_MAX_BYTES) / (1024 * 1024);
        let mut network = format!(
            r#"<li><label class="entry"><span>Allowed sites (one per line)</span><textarea name="hosts" rows="4" spellcheck="false" autocapitalize="none" placeholder="api.anthropic.com">{}{}</textarea></label></li>"#,
            "\n",
            esc(&hosts_text)
        ) + &field(
            "Data limit per run (MB)",
            "max_mb",
            "number",
            &max_mb.max(1).to_string(),
            r#"min="1" max="500""#,
        );
        for secret in known_secrets {
            let checked = egress.is_some_and(|e| e.secrets.iter().any(|s| s == &secret.name));
            let on = if checked { " checked" } else { "" };
            let sname = esc(&secret.name);
            let shost = esc(&secret.host);
            network += &format!(
                r#"<li><label class="row"><span class="text"><b>Use secret {sname}</b><small>Sent only to {shost}</small></span><input type="checkbox" name="secret_{sname}"{on}></label></li>"#
            );
        }
        // the page puts this device's own zone in a new one
        let new = if when.is_none() { " data-zone" } else { "" };
        if job.is_none() {
            what += r#"<input type="hidden" name="new" value="yes">"#;
        }
        let mut body = problem(why)
            + &format!(
                r#"<form method="post" action="/jobs/save" class="form"{new}>{}{}{}{}<div class="go"><button class="btn main pill">Save</button></div></form>"#,
                group(
                    "What it runs",
                    &what,
                    "It runs as a user of its own, for ten minutes at most."
                ),
                group("Days", &days, "With no day ticked it runs only when you press Run now."),
                group("At", &times, "It stays the same local time when the clocks change."),
                group(
                    "Network",
                    &network,
                    "Empty means this job cannot reach the network. Secrets are injected by the box and never given to the job."
                ),
            );
        if let Some(job) = job {
            body += &about(job);
        }
        Answer::page(200, self.page(who, "/jobs", "Jobs", &body))
    }

    pub(super) fn save_job(&self, who: &Account, asked: &Asked) -> Result<Answer, String> {
        let known_secrets = self.the_secrets()?;
        let job = asked.typed("job").trim().to_lowercase();
        let script = asked.typed("script");
        let days: Vec<u8> = (0..7)
            .filter(|day| !asked.typed(&format!("day{day}")).is_empty())
            .collect();
        let time = asked.typed("time").split_once(':');
        let time = time.and_then(|(hour, minute)| Some((hour.parse().ok()?, minute.get(..2)?.parse().ok()?)));
        let when = match time {
            _ if days.is_empty() => None,
            Some((hour, minute)) => Some(When {
                days,
                hour,
                minute,
                zone: asked.typed("zone").trim().into(),
            }),
            None => {
                let draft = JobDraft {
                    job: None,
                    name: &job,
                    script,
                    when: None,
                    secrets: &known_secrets,
                };
                return Ok(self.job_form(who, &draft, "that is not a time of day"));
            }
        };
        let hosts: Vec<String> = asked
            .typed("hosts")
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(str::to_ascii_lowercase)
            .collect();
        let secrets: Vec<String> = known_secrets
            .iter()
            .filter(|s| !asked.typed(&format!("secret_{}", s.name)).is_empty())
            .map(|s| s.name.clone())
            .collect();
        let max_bytes = match asked.typed("max_mb").trim() {
            "" => None,
            raw => match raw.parse::<u64>() {
                Ok(mb) if (1..=500).contains(&mb) => Some(mb * 1024 * 1024),
                _ => {
                    let draft = JobDraft {
                        job: None,
                        name: &job,
                        script,
                        when: when.as_ref(),
                        secrets: &known_secrets,
                    };
                    return Ok(self.job_form(who, &draft, "the data limit must be between 1 and 500 MB"));
                }
            },
        };
        // a new job must not take the place of one with its name
        if !asked.typed("new").is_empty() && self.the_jobs()?.0.iter().any(|one| one.name == job) {
            let why = format!("there is a job {job} already");
            let draft = JobDraft {
                job: None,
                name: &job,
                script,
                when: when.as_ref(),
                secrets: &known_secrets,
            };
            return Ok(self.job_form(who, &draft, &why));
        }
        let save = Request::SetJob {
            job: job.clone(),
            script: script.into(),
        };
        if let Err(why) = self.ask(&save) {
            let draft = JobDraft {
                job: None,
                name: &job,
                script,
                when: when.as_ref(),
                secrets: &known_secrets,
            };
            return Ok(self.job_form(who, &draft, &why));
        }
        let schedule = Request::SetSchedule { job: job.clone(), when };
        if let Err(why) = self.ask(&schedule) {
            return self.one_job(who, &job, &format!("the script was saved, but not when it runs: {why}"));
        }
        let egress = Request::SetEgress {
            job: job.clone(),
            hosts,
            secrets,
            max_bytes,
        };
        match self.ask(&egress) {
            Ok(_) => Ok(Answer::go_to(&format!("/jobs/one?job={job}"))),
            Err(why) => self.one_job(
                who,
                &job,
                &format!("the script was saved, but its network settings were not: {why}"),
            ),
        }
    }

    /// Starts a job and does not wait for it.
    pub(super) fn run_job(&self, who: &Account, job: &str) -> Result<Answer, String> {
        if !self.the_jobs()?.0.iter().any(|one| one.name == job) {
            return self.jobs(who, "there is no such job");
        }
        let (door, request) = (self.door.clone(), Request::RunJob { job: job.into() });
        let run = move || {
            // how it went is in the job's history
            let _ = door.ask_within(&request, door::JOB_LIMIT + 2 * door::TIMEOUT);
        };
        std::thread::Builder::new().spawn(run).map_err(|e| e.to_string())?;
        // most scripts are done by the time the page is there
        std::thread::sleep(std::time::Duration::from_millis(700));
        Ok(Answer::go_to(&format!("/jobs/one?job={job}")))
    }

    pub(super) fn trust_job(&self, who: &Account, asked: &Asked) -> Result<Answer, String> {
        let job = asked.typed("job");
        let trust = Request::SetTrusted {
            job: job.into(),
            trusted: asked.typed("trusted") == "yes",
            by: who.name.clone(),
        };
        match self.ask(&trust) {
            Ok(_) => Ok(Answer::go_to(&format!("/jobs/one?job={job}"))),
            Err(why) => self.one_job(who, job, &why),
        }
    }

    pub(super) fn lan_job(&self, who: &Account, asked: &Asked) -> Result<Answer, String> {
        let job = asked.typed("job");
        let req = Request::SetJobLan {
            job: job.into(),
            allow_lan: asked.typed("allow_lan") == "yes",
            by: who.name.clone(),
        };
        match self.ask(&req) {
            Ok(_) => Ok(Answer::go_to(&format!("/jobs/one?job={job}"))),
            Err(why) => self.one_job(who, job, &why),
        }
    }

    pub(super) fn tls12_job(&self, who: &Account, asked: &Asked) -> Result<Answer, String> {
        let job = asked.typed("job");
        let req = Request::SetJobTls12 {
            job: job.into(),
            allow_tls12: asked.typed("allow_tls12") == "yes",
            by: who.name.clone(),
        };
        match self.ask(&req) {
            Ok(_) => Ok(Answer::go_to(&format!("/jobs/one?job={job}"))),
            Err(why) => self.one_job(who, job, &why),
        }
    }

    pub(super) fn remove_job(&self, who: &Account, job: &str) -> Result<Answer, String> {
        match self.ask(&Request::RemoveJob { job: job.into() }) {
            Ok(_) => Ok(Answer::go_to("/jobs")),
            Err(why) => self.jobs(who, &why),
        }
    }

    // ---- what they left

    pub(super) fn results(&self, who: &Account, why: &str) -> Result<Answer, String> {
        let (_, folder) = self.the_jobs()?;
        let mut body = problem(why);
        if who.role != Role::Viewer {
            let waiting = left(&folder.join("held"));
            for one in &waiting {
                body += &waits(&folder, one);
            }
            if waiting.is_empty() {
                body += &group(
                    "Waiting for approval",
                    &row(&icon("yes", "ok"), "Nothing waits", "", ""),
                    "",
                );
            }
        }
        let decisions = fs::read_to_string(folder.join("decisions")).unwrap_or_default();
        let published = left(&folder.join("published"));
        for one in published.iter().take(SHOWN) {
            let by = match approved_by(&decisions, one) {
                Some((by, when)) => format!("Approved by {by}, {}", moment(when)),
                None => "Published by itself: an Owner trusts this job".into(),
            };
            let rows = files(one, "/results/file") + &egress_rows(&folder, one);
            body += &group(&title(one), &rows, &by);
        }
        if published.is_empty() {
            body += &group("Published", &row(&icon("file", ""), "Nothing yet", "", ""), "");
        }
        Ok(Answer::page(200, self.page(who, "/results", "Results", &body)))
    }

    pub(super) fn decide(&self, who: &Account, asked: &Asked) -> Result<Answer, String> {
        let Ok(run) = asked.typed("run").parse() else {
            return self.results(who, "there is no such result");
        };
        let decide = Request::Decide {
            job: asked.typed("job").into(),
            run,
            approve: asked.path == "/results/approve",
            by: who.name.clone(),
        };
        match self.ask(&decide) {
            Ok(_) => Ok(Answer::go_to("/results")),
            Err(why) => self.results(who, &why),
        }
    }

    /// One file. `side` is `held` or `published`.
    pub(super) fn result_file(&self, who: &Account, side: &str, asked: &Asked) -> Result<Answer, String> {
        // counted by how many hold it: all in all, and this person's
        let sending = self.sending.clone();
        let mine = {
            let mut each = super::held(&self.sending_each);
            each.retain(|_, held| std::sync::Arc::strong_count(held) > 1);
            each.entry(who.name.clone()).or_default().clone()
        };
        let many = std::sync::Arc::strong_count(&sending) > FILES_AT_ONCE + 1
            || std::sync::Arc::strong_count(&mine) > FILES_EACH + 1;
        if many {
            return Ok(super::pages::sorry(
                429,
                "Many files are being fetched. Try again in a moment.",
            ));
        }
        let (_, folder) = self.the_jobs()?;
        let (job, run, name) = (asked.typed("job"), asked.typed("run"), asked.typed("name"));
        // only what is in the list: nothing that was typed becomes a path
        let listed = left(&folder.join(side))
            .into_iter()
            .find(|one| one.job == job && one.run.to_string() == run && one.files.iter().any(|file| file == name));
        let Some(one) = listed else {
            return self.results(who, "that file is not there any more");
        };
        let path = folder.join(side).join(&one.job).join(one.run.to_string()).join(name);
        let body = fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let ending = name
            .rsplit_once('.')
            .map_or("", |(_, ending)| ending)
            .to_ascii_lowercase();
        let is_text = matches!(ending.as_str(), "txt" | "csv" | "md" | "log" | "json");
        let answer = if is_text && std::str::from_utf8(&body).is_ok() {
            Answer::file("text/plain; charset=utf-8", body)
        } else {
            let name = format!("attachment; filename*=UTF-8''{}", encoded(name));
            Answer::file("application/octet-stream", body).with("Content-Disposition", name)
        };
        Ok(answer.holding(sending).holding(mine))
    }
}

/// When it runs, and how it last went, in a line.
fn how(job: &Job) -> String {
    let next = match &job.next {
        Some(next) => format!("Next {next}"),
        None => "Runs when you press Run now".into(),
    };
    let last = match job.runs.first() {
        _ if job.running => "running now".into(),
        None => "has not run yet".into(),
        Some(last) => match &last.problem {
            None => format!("last {}, worked", last.at),
            Some(why) => format!("last {}, did not work: {why}", last.at),
        },
    };
    format!("{next}; {last}")
}

/// Under the form: how it went, and what else there is to do with it.
fn about(job: &Job) -> String {
    let name = esc(&job.name);
    let press = |to: &str, more: &str, hidden: &str, button: &str| {
        format!(
            r#"<form method="post" action="{to}"{more}><input type="hidden" name="job" value="{name}">{hidden}<button class="btn">{button}</button></form>"#
        )
    };
    let mut runs: String = job
        .runs
        .iter()
        .map(|run| {
            let (mark, how) = match &run.problem {
                None => (icon("yes", "ok"), "Worked".to_string()),
                Some(why) => (icon("no", "bad"), format!("Did not work: {why}")),
            };
            row(&mark, &run.at, &format!("{how}. {} seconds", run.seconds), "")
        })
        .collect();
    if runs.is_empty() {
        runs = row(&icon("clock", ""), "It has not run yet", "", "");
    }
    let now = if job.running {
        "Running now".into()
    } else {
        press("/jobs/run", "", "", "Run now")
    };
    let (is, turn, button) = if job.trusted {
        ("What it leaves is published at once", "no", "Hold results")
    } else {
        ("What it leaves waits for somebody to approve it", "yes", "Trust it")
    };
    let trusted = format!(r#"<input type="hidden" name="trusted" value="{turn}">"#);
    let (lan_text, lan_turn, lan_button, lan_sure) = if job.egress.allow_lan {
        (
            "Allowed: local-network addresses may be reached",
            "no",
            "Block local network",
            String::new(),
        )
    } else {
        (
            "Blocked: only public sites may be reached",
            "yes",
            "Allow local network",
            format!(
                r#" data-sure="Allow local network for {name}?" data-lost="This job will be able to reach allowed addresses on your office network.""#
            ),
        )
    };
    let lan_hidden = format!(r#"<input type="hidden" name="allow_lan" value="{lan_turn}">"#);
    let (tls_text, tls_turn, tls_button, tls_sure) = if job.egress.allow_tls12 {
        (
            "TLS 1.2 fallback is allowed for older sites",
            "no",
            "Require TLS 1.3",
            String::new(),
        )
    } else {
        (
            "TLS 1.3 required",
            "yes",
            "Allow TLS 1.2",
            format!(
                r#" data-sure="Allow TLS 1.2 for {name}?" data-lost="This job will accept older TLS 1.2 encryption without post-quantum key exchange.""#
            ),
        )
    };
    let tls_hidden = format!(r#"<input type="hidden" name="allow_tls12" value="{tls_turn}">"#);
    let remove = format!(
        r#" data-sure="Remove {name}?" data-lost="Its script, its files and what waits for approval are erased. What it published stays.""#
    );
    group("Recent runs", &runs, "")
        + &group(
            "This job",
            &(row(&icon("clock", ""), "Run it", "Beside its schedule", &now)
                + &row(
                    &icon("person", ""),
                    "Approval",
                    is,
                    &press("/jobs/trust", "", &trusted, button),
                )
                + &row(
                    &icon("world", ""),
                    "Local network",
                    lan_text,
                    &press("/jobs/lan", &lan_sure, &lan_hidden, lan_button),
                )
                + &row(
                    &icon("key", ""),
                    "Older encryption",
                    tls_text,
                    &press("/jobs/tls12", &tls_sure, &tls_hidden, tls_button),
                )
                + &row(
                    &icon("no", ""),
                    "Remove it",
                    "",
                    &press("/jobs/remove", &remove, "", "Remove"),
                )),
            "",
        )
}

fn title(one: &Left) -> String {
    format!("{}, {}", one.job, moment(one.run))
}

fn files(one: &Left, at: &str) -> String {
    let links = one.files.iter().map(|name| {
        let to = format!("{at}?job={}&run={}&name={}", one.job, one.run, encoded(name));
        page_link(&icon("file", ""), name, &to)
    });
    links.collect()
}

fn waits(folder: &Path, one: &Left) -> String {
    let hidden = format!(
        r#"<input type="hidden" name="job" value="{}"><input type="hidden" name="run" value="{}">"#,
        esc(&one.job),
        one.run
    );
    let rows = files(one, "/results/waiting") + &egress_rows(folder, one);
    group(&format!("{} waits for approval", title(one)), &rows, "")
        + &format!(
            r#"<div class="answers"><form method="post" action="/results/reject" data-sure="Reject this result?" data-lost="Its files are erased.">{hidden}<button class="btn">Reject</button></form><form method="post" action="/results/approve">{hidden}<button class="btn main">Approve</button></form></div>"#
        )
}

fn egress_rows(folder: &Path, one: &Left) -> String {
    let path = folder.join("meta").join(&one.job).join(format!("{}.json", one.run));
    let Ok(bytes) = fs::read(path) else {
        return String::new();
    };
    let Ok(summary) = serde_json::from_slice::<EgressSummary>(&bytes) else {
        return String::new();
    };
    let mut out = String::new();
    if summary.allowed.is_empty() && summary.blocked.is_empty() {
        out += &row(&icon("world", ""), "Network", "None", "");
        return out;
    }
    if !summary.allowed.is_empty() {
        let sites: Vec<String> = summary
            .allowed
            .iter()
            .map(|h| {
                format!(
                    "{} ({} req, {} B out, {} B in)",
                    h.host, h.requests, h.bytes_sent, h.bytes_received
                )
            })
            .collect();
        let mut detail = sites.join(", ");
        if !summary.secrets_used.is_empty() {
            detail += &format!(" · Secrets used: {}", summary.secrets_used.join(", "));
        }
        out += &row(&icon("world", ""), "Network sent", &detail, "");
    }
    if !summary.blocked.is_empty() {
        out += &row(
            &icon("no", "bad"),
            "Blocked network attempts",
            &summary.blocked.join(", "),
            "",
        );
    }
    out
}

/// The runs in a folder, the latest first. What has a name that `pipeosd`
/// gives nothing is not one.
fn left(side: &Path) -> Vec<Left> {
    let names = |dir: &Path| -> Vec<String> {
        let entries = fs::read_dir(dir).into_iter().flatten().flatten();
        entries
            .filter_map(|entry| entry.file_name().into_string().ok())
            .collect()
    };
    let mut runs: Vec<(u64, String)> = Vec::new();
    for job in names(side) {
        let of_job = names(&side.join(&job)).into_iter().filter_map(|run| run.parse().ok());
        runs.extend(of_job.map(|run| (run, job.clone())));
    }
    runs.sort_by(|one, other| other.cmp(one));
    // the older ones are on the box still, and not looked into
    runs.truncate(LISTED);
    let files = |(run, job): (u64, String)| {
        let mut files = names(&side.join(&job).join(run.to_string()));
        files.sort();
        Left { job, run, files }
    };
    runs.into_iter().map(files).collect()
}

/// Who approved it, and when.
fn approved_by(decisions: &str, one: &Left) -> Option<(String, u64)> {
    let lines = decisions.lines().rev();
    let mut lines = lines.filter_map(|line| serde_json::from_str::<Decision>(line).ok());
    let line = lines.find(|line| line.job == one.job && line.run == Some(one.run) && line.did == Decided::Approved)?;
    Some((line.by, line.when))
}

/// Text as it is written in an address.
fn encoded(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' => out.push(char::from(byte)),
            other => out += &format!("%{other:02X}"),
        }
    }
    out
}
