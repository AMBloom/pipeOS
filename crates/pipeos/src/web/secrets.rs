//! Domain-bound secrets management page (#439, #571).
//!
//! Secrets are never shown again once saved. Each secret is bound to a single
//! destination site so the egress gateway refuses to inject it anywhere else.

use door::{Account, Request, Response, Secret, SecretInfo};

use super::Web;
use super::html::{esc, field, group, icon, problem, row};
use super::http::{Answer, Asked};
use super::pages::{small_form, verdict};
use crate::asks::NOT_AN_ANSWER;

impl Web {
    pub(super) fn the_secrets(&self) -> Result<Vec<SecretInfo>, String> {
        match self.ask(&Request::Secrets {})? {
            Response::Secrets { secrets } => Ok(secrets),
            _ => Err(NOT_AN_ANSWER.into()),
        }
    }

    pub(super) fn secrets(&self, who: &Account, why: &str) -> Result<Answer, String> {
        let secrets = self.the_secrets()?;
        let rows: String = secrets
            .iter()
            .map(|one| {
                let name = esc(&one.name);
                let kind = if one.bearer {
                    format!("Sent to {} in {} (Bearer)", one.host, one.header)
                } else {
                    format!("Sent to {} in {}", one.host, one.header)
                };
                let end = format!(
                    r#"<form method="post" action="/secrets/remove" data-sure="Remove {name}?" data-lost="Jobs that use {name} will not be able to authenticate."><input type="hidden" name="name" value="{name}"><button class="btn" aria-label="Remove {name}">Remove</button></form>"#
                );
                row(&icon("key", ""), &one.name, &kind, &end)
            })
            .collect();

        let add = field(
            "Name",
            "name",
            "text",
            "",
            r#"autocomplete="off" autocapitalize="none" spellcheck="false" maxlength="63""#,
        ) + &field(
            "Site it belongs to",
            "host",
            "text",
            "",
            r#"autocomplete="off" autocapitalize="none" spellcheck="false" maxlength="253" placeholder="api.anthropic.com""#,
        ) + &field(
            "Header",
            "header",
            "text",
            "Authorization",
            r#"autocomplete="off" autocapitalize="none" spellcheck="false" maxlength="64""#,
        ) + r#"<li><label class="row"><span class="text"><b>Send as Bearer token</b><small>Prefixes the value with Bearer (used for Authorization headers)</small></span><input type="checkbox" name="bearer" checked></label></li>"#
            + &field(
                "Secret value",
                "value",
                "password",
                "",
                r#"autocomplete="new-password""#,
            );

        let list = if secrets.is_empty() {
            verdict(
                &icon("key", "big"),
                "No secrets yet",
                "Secrets are encrypted and injected by the box only when a job talks to the site they belong to.",
            )
        } else {
            group(
                "Saved secrets",
                &rows,
                "Values are never shown again once saved, and never handed to a job or the assistant.",
            )
        };
        let body = problem(why)
            + &list
            + &small_form(
                "/secrets/add",
                &group(
                    "Add a secret",
                    &add,
                    "Use small letters, numbers and dashes for the name.",
                ),
                "Save secret",
            );
        Ok(Answer::page(200, self.page(who, "/secrets", "Secrets", &body)))
    }

    pub(super) fn add_secret(&self, who: &Account, asked: &Asked) -> Result<Answer, String> {
        let name = asked.typed("name").trim().to_ascii_lowercase();
        let host = asked.typed("host").trim().to_ascii_lowercase();
        let header = asked.typed("header").trim().to_string();
        let bearer = !asked.typed("bearer").is_empty();
        let value = Secret::new(asked.typed("value").to_string());
        let req = Request::SetSecret {
            name,
            host,
            header,
            bearer,
            value,
        };
        match self.ask(&req) {
            Ok(_) => Ok(Answer::go_to("/secrets")),
            Err(why) => self.secrets(who, &why),
        }
    }

    pub(super) fn remove_secret(&self, who: &Account, asked: &Asked) -> Result<Answer, String> {
        let name = asked.typed("name").trim().to_string();
        match self.ask(&Request::RemoveSecret { name }) {
            Ok(_) => Ok(Answer::go_to("/secrets")),
            Err(why) => self.secrets(who, &why),
        }
    }
}
