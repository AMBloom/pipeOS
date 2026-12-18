//! The parts every page is made of (`docs/style.md`). A page uses these and
//! writes no markup for them itself.

use door::{Account, Role};

/// Text as it is written in a page: nothing in it is taken for markup.
pub fn esc(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out += "&amp;",
            '<' => out += "&lt;",
            '>' => out += "&gt;",
            '"' => out += "&quot;",
            '\'' => out += "&#39;",
            other => out.push(other),
        }
    }
    out
}

/// An icon, by name, with its colour's class: "", "ok", "bad" or "big".
pub fn icon(name: &str, class: &str) -> String {
    let line = match name {
        "home" => "M4 11l8-7 8 7v8a1 1 0 0 1-1 1h-4v-6H9v6H5a1 1 0 0 1-1-1z",
        "down" => "M12 3a9 9 0 1 0 0 18 9 9 0 0 0 0-18zM12 7.500v8M8.500 12.500l3.500 3.500 3.500-3.500",
        "boxes" => "M3 4h18v6H3zM3 14h18v6H3zM6.500 7h.01M6.500 17h.01",
        "box" => "M3 8h18v8H3zM6.500 12h.01M11 12h7",
        "person" => "M12 4a4 4 0 1 0 0 8 4 4 0 0 0 0-8zM4 20.500c.5-4 3.500-5.500 8-5.500s7.500 1.500 8 5.500",
        "key" => "M8 11a4.500 4.500 0 1 0 0 9 4.500 4.500 0 0 0 0-9zM11.300 12.200L20 3.500M16 7.500l3 3",
        "clock" => "M12 3a9 9 0 1 0 0 18 9 9 0 0 0 0-18zM12 7v5l3.5 2",
        "yes" => "M5 12.500l4.500 4.500L19 7",
        "no" => "M6 6l12 12M18 6L6 18",
        "world" => "M12 3a9 9 0 1 0 0 18 9 9 0 0 0 0-18zM3 12h18M12 3c-5 5-5 13 0 18M12 3c5 5 5 13 0 18",
        "file" => "M6 3h8l4 4v14H6zM14 3v4h4M9 12h6M9 16h6",
        "menu" => "M4 7h16M4 12h16M4 17h16",
        _ => "",
    };
    format!(r#"<svg class="i {class}" viewBox="0 0 24 24" aria-hidden="true"><path d="{line}"/></svg>"#)
}

/// The picture of the box, with a mark that says how it is.
pub fn picture(well: bool) -> String {
    let (colour, mark) = if well {
        ("#26a269", "M5 12.500l4.500 4.500L19 7")
    } else {
        ("#c01c28", "M12 5v8M12 18.500v.01")
    };
    format!(
        r##"<svg class="machine" viewBox="0 0 152 104" aria-hidden="true"><rect x="8" y="22" width="128" height="62" rx="11" fill="#17181c"/><rect x="8" y="16" width="128" height="62" rx="11" fill="#45474f"/><rect x="8" y="16" width="128" height="62" rx="11" fill="none" stroke="#fff" stroke-opacity=".13" stroke-width="2"/><g fill="#2b2c32"><rect x="56" y="30" width="66" height="5" rx="2.5"/><rect x="56" y="40" width="66" height="5" rx="2.5"/><rect x="56" y="50" width="66" height="5" rx="2.5"/><rect x="56" y="62" width="14" height="6" rx="1.5"/><rect x="75" y="62" width="14" height="6" rx="1.5"/></g><circle cx="32" cy="47" r="12" fill="#2b2c32"/><circle cx="32" cy="47" r="7" fill="none" stroke="#57e389" stroke-width="3"/><circle cx="130" cy="80" r="20" fill="{colour}" stroke="var(--window)" stroke-width="4"/><g transform="translate(116.800 66.800) scale(1.1)"><path d="{mark}" fill="none" stroke="#fff" stroke-width="3" stroke-linecap="round" stroke-linejoin="round"/></g></svg>"##
    )
}

/// A row: an icon, a name, a second line, and one thing at the end, which is
/// markup already.
pub fn row(icon: &str, name: &str, second: &str, end: &str) -> String {
    let second = if second.is_empty() {
        String::new()
    } else {
        format!("<small>{}</small>", esc(second))
    };
    format!(
        r#"<li><div class="row">{icon}<span class="text"><b>{}</b>{second}</span>{end}</div></li>"#,
        esc(name)
    )
}

/// A row that is a link, whole.
pub fn page_link(icon: &str, name: &str, to: &str) -> String {
    format!(
        r#"<li><a class="row" href="{}">{icon}<span class="text"><b>{}</b></span></a></li>"#,
        esc(to),
        esc(name)
    )
}

/// A row to type in. `more` is further attributes of the field.
pub fn field(label: &str, name: &str, kind: &str, value: &str, more: &str) -> String {
    format!(
        r#"<li><label class="entry"><span>{}</span><input type="{kind}" name="{name}" value="{}" required {more}></label></li>"#,
        esc(label),
        esc(value)
    )
}

/// A list under its title, with a line of help under it.
pub fn group(title: &str, rows: &str, hint: &str) -> String {
    let title = if title.is_empty() {
        String::new()
    } else {
        format!("<h2>{}</h2>", esc(title))
    };
    let hint = if hint.is_empty() {
        String::new()
    } else {
        format!(r#"<p class="hint">{}</p>"#, esc(hint))
    };
    format!(r#"<section class="group">{title}<ul class="list">{rows}</ul>{hint}</section>"#)
}

/// What went wrong, said where a person reads next.
pub fn problem(why: &str) -> String {
    let mut letters = why.chars();
    let Some(first) = letters.next() else {
        return String::new();
    };
    let rest = letters.as_str().trim_end_matches('.');
    format!(
        r#"<p class="bad" role="alert">{}.</p>"#,
        esc(&format!("{}{rest}", first.to_uppercase()))
    )
}

/// A page with nothing beside it: setup and signing in. `step` is which of
/// how many, for setup.
pub fn alone(title: &str, step: Option<(usize, usize)>, body: &str) -> String {
    let (bar, dots) = match step {
        None => (String::new(), String::new()),
        Some((now, of)) => {
            let dots: String = (1..=of)
                .map(|i| if i == now { r#"<i class="now"></i>"# } else { "<i></i>" })
                .collect();
            (
                format!("<p>Step {now} of {of}</p>"),
                format!(r#"<div class="dots" aria-hidden="true">{dots}</div>"#),
            )
        }
    };
    whole(
        title,
        &format!(
            r#"<main class="setup"><header class="bar">{bar}</header><div class="column">{body}{dots}</div></main>"#
        ),
    )
}

/// The pages in the sidebar: address, name and icon.
const PAGES: &[(&str, &str, &str)] = &[
    ("/", "Home", "home"),
    (CLUSTER, "Cluster", "boxes"),
    ("/jobs", "Jobs", "clock"),
    ("/results", "Results", "file"),
    ("/secrets", "Secrets", "key"),
    ("/leaving", "What leaves", "world"),
    ("/updates", "Updates", "down"),
    ("/users", "Users", "person"),
];

/// The page that a box by itself does not have.
const CLUSTER: &str = "/cluster";

/// Where a page is shown: on which box, and whether that is in a cluster.
pub struct On<'a> {
    pub box_name: &'a str,
    pub in_a_cluster: bool,
}

/// A page of the dashboard. The sidebar has the pages this person may open.
pub fn page(on: &On<'_>, who: &Account, at: &str, title: &str, body: &str) -> String {
    let links: String = PAGES
        .iter()
        .filter(|page| on.in_a_cluster || page.0 != CLUSTER)
        .filter(|page| super::routes::who_may("GET", page.0).includes(Some(who.role)))
        .map(|(address, name, picture)| {
            let current = if *address == at { r#" aria-current="page""# } else { "" };
            format!(
                r#"<li><a href="{address}"{current}>{}{name}</a></li>"#,
                icon(picture, "")
            )
        })
        .collect();
    let body = format!(
        r#"<div class="frame"><div class="side" id="side"><p class="name">{name}<small>pipeOS {version}</small></p><nav aria-label="Pages"><ul>{links}</ul><ul><li><a href="/me"{me}>{person}{who}</a></li></ul></nav></div><main><header class="bar"><button class="btn flat menu" aria-expanded="false" aria-controls="side" aria-label="Pages">{menu}</button><h1>{title}</h1></header><div class="column">{body}</div></main></div>"#,
        name = esc(on.box_name),
        version = release::Version::built_as_text(),
        me = if at == "/me" { r#" aria-current="page""# } else { "" },
        person = icon("person", ""),
        who = esc(&who.name),
        menu = icon("menu", ""),
        title = esc(title),
    );
    whole(&format!("{title} - {}", on.box_name), &body)
}

/// Whether this person's role is an Owner's.
pub fn is_owner(who: &Account) -> bool {
    who.role == Role::Owner
}

fn whole(title: &str, body: &str) -> String {
    format!(
        r#"<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{}</title>
<link rel="stylesheet" href="/box.css">
<script src="/box.js" defer></script>
</head>
<body>
{body}
</body>
</html>
"#,
        esc(title)
    )
}
