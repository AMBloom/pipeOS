//! The table of what each role may open and do (#391).
//!
//! A path that is not in it is the Owner's alone, so a page somebody adds
//! and forgets to list here is closed, not open.

use door::Role;

/// Who may ask for a path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Who {
    /// Anyone on the network. What such a path does, it limits by itself.
    Anyone,
    /// Anyone who is signed in.
    Viewer,
    /// Whoever looks at results before others do: a Reviewer or an Owner.
    Reviewer,
    /// An Owner.
    Owner,
}

use Who::{Anyone, Owner, Reviewer, Viewer};

/// Every path there is.
pub const TABLE: &[(&str, &str, Who)] = &[
    ("GET", "/box.css", Anyone),
    ("GET", "/box.js", Anyone),
    ("GET", "/cantarell-400.woff2", Anyone),
    ("GET", "/cantarell-700.woff2", Anyone),
    // a box nobody has claimed yet, and nothing else
    ("GET", "/setup", Anyone),
    ("GET", "/setup/you", Anyone),
    ("POST", "/setup/name", Anyone),
    ("POST", "/setup/you", Anyone),
    ("GET", "/sign-in", Anyone),
    ("POST", "/sign-in", Anyone),
    ("GET", "/recover", Anyone),
    ("POST", "/recover", Anyone),
    ("GET", "/", Viewer),
    ("GET", "/cluster", Viewer),
    ("GET", "/cluster/now", Viewer),
    ("POST", "/cluster/accept", Owner),
    ("POST", "/cluster/rename", Owner),
    ("POST", "/cluster/remove", Owner),
    ("POST", "/cluster/count", Owner),
    ("POST", "/cluster/count/stop", Owner),
    ("GET", "/jobs", Owner),
    ("GET", "/jobs/one", Owner),
    ("POST", "/jobs/save", Owner),
    ("POST", "/jobs/run", Owner),
    ("POST", "/jobs/trust", Owner),
    ("POST", "/jobs/lan", Owner),
    ("POST", "/jobs/tls12", Owner),
    ("POST", "/jobs/remove", Owner),
    ("GET", "/secrets", Owner),
    ("POST", "/secrets/add", Owner),
    ("POST", "/secrets/remove", Owner),
    ("GET", "/leaving", Viewer),
    ("GET", "/results", Viewer),
    ("GET", "/results/file", Viewer),
    ("GET", "/results/waiting", Reviewer),
    ("POST", "/results/approve", Reviewer),
    ("POST", "/results/reject", Reviewer),
    ("GET", "/updates", Viewer),
    ("GET", "/updates/back", Owner),
    ("POST", "/updates/back", Owner),
    ("POST", "/updates/clock", Owner),
    ("GET", "/me", Viewer),
    ("POST", "/me/password", Viewer),
    ("POST", "/sign-out", Viewer),
    ("GET", "/setup/done", Owner),
    ("POST", "/recovery-code/kept", Owner),
    ("GET", "/users", Owner),
    ("POST", "/users/add", Owner),
    ("POST", "/users/role", Owner),
    ("POST", "/users/remove", Owner),
    ("POST", "/users/copy", Owner),
    ("POST", "/users/uncopy", Owner),
    ("POST", "/users/recovery-code", Owner),
];

/// Who may ask for this.
pub fn who_may(method: &str, path: &str) -> Who {
    let listed = TABLE.iter().find(|line| line.0 == method && line.1 == path);
    listed.map_or(Owner, |line| line.2)
}

impl Who {
    /// Whether someone with this role, or with none, is among them.
    pub fn includes(self, role: Option<Role>) -> bool {
        match self {
            Who::Anyone => true,
            Who::Viewer => role.is_some(),
            Who::Reviewer => matches!(role, Some(Role::Owner | Role::Reviewer)),
            Who::Owner => role == Some(Role::Owner),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_not_listed_is_the_owners_alone() {
        let who = who_may("POST", "/something/new");
        assert!(who.includes(Some(Role::Owner)));
        for role in [None, Some(Role::Viewer), Some(Role::Reviewer)] {
            assert!(!who.includes(role));
        }
        assert!(
            !who_may("POST", "/").includes(Some(Role::Viewer)),
            "listed for GET only"
        );
    }
}
