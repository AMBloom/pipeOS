//! "What leaves this box" (#397, #571): live, kernel-enforced outbound manifest.

use std::fs;

use door::{Account, Decided, Decision, Role};

use super::Web;
use super::html::{esc, group, icon, page_link, row};
use super::http::Answer;
use super::pages::moment;

impl Web {
    pub(super) fn leaving(&self, who: &Account) -> Result<Answer, String> {
        let (jobs, results_dir) = self.the_jobs()?;
        let system = row(
            &icon("world", ""),
            "Version list",
            "raw.githubusercontent.com — checked once a day; signed by both release keys",
            "",
        ) + &row(
            &icon("clock", ""),
            "Clock",
            "pool.ntp.org — keeps the box's time right",
            "",
        );

        let job_rows: String = jobs
            .iter()
            .filter(|job| !job.egress.hosts.is_empty())
            .map(|job| {
                let mut detail = format!("Sites: {}", job.egress.hosts.join(", "));
                if !job.egress.secrets.is_empty() {
                    detail += &format!(" · Secrets: {}", job.egress.secrets.join(", "));
                }
                if job.egress.allow_lan {
                    detail += " · Local network allowed";
                }
                if job.egress.allow_tls12 {
                    detail += " · TLS 1.2 allowed";
                }
                let end = if who.role == Role::Owner {
                    format!(r#"<a class="btn" href="/jobs/one?job={}">Open</a>"#, esc(&job.name))
                } else {
                    String::new()
                };
                row(&icon("world", ""), &job.name, &detail, &end)
            })
            .collect();

        let jobs_group = if job_rows.is_empty() {
            group(
                "Jobs",
                &row(
                    &icon("yes", "ok"),
                    "No job may reach the network",
                    "The box's firewall blocks all outbound traffic from jobs unless an Owner allows specific sites.",
                    "",
                ),
                "",
            )
        } else {
            group(
                "Jobs",
                &job_rows,
                "Enforced by the kernel firewall and per-run proxy. Jobs cannot reach unlisted sites.",
            )
        };

        let mut body = group(
            "This box",
            &system,
            "System checks run without sending office files or secrets.",
        ) + &jobs_group;

        if matches!(who.role, Role::Owner | Role::Reviewer) {
            let decisions = fs::read_to_string(results_dir.join("decisions")).unwrap_or_default();
            let approval_rows: String = decisions
                .lines()
                .rev()
                .filter_map(|line| serde_json::from_str::<Decision>(line).ok())
                .filter(|d| {
                    matches!(
                        d.did,
                        Decided::LanAllowed
                            | Decided::LanBlocked
                            | Decided::Tls12Allowed
                            | Decided::Tls12Blocked
                            | Decided::Trusted
                            | Decided::NotTrusted
                    )
                })
                .take(25)
                .map(|d| {
                    let what = match d.did {
                        Decided::LanAllowed => "Local network allowed",
                        Decided::LanBlocked => "Local network blocked",
                        Decided::Tls12Allowed => "TLS 1.2 fallback allowed",
                        Decided::Tls12Blocked => "TLS 1.3 required",
                        Decided::Trusted => "Results trusted",
                        Decided::NotTrusted => "Results held for review",
                        Decided::Approved | Decided::Rejected => "",
                    };
                    let icon_name = if matches!(d.did, Decided::LanAllowed | Decided::Tls12Allowed | Decided::Trusted) {
                        "world"
                    } else {
                        "yes"
                    };
                    row(
                        &icon(icon_name, ""),
                        &format!("{}: {what}", d.job),
                        &format!("By {} on {}", d.by, moment(d.when)),
                        "",
                    )
                })
                .collect();
            if !approval_rows.is_empty() {
                body += &group("Owner approvals", &approval_rows, "");
            }
        }
        if who.role == Role::Owner {
            body += &group("", &page_link(&icon("key", ""), "Manage vault secrets", "/secrets"), "");
        }

        Ok(Answer::page(
            200,
            self.page(who, "/leaving", "What leaves this box", &body),
        ))
    }
}
