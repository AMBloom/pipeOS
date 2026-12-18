//! The door between the two programs.
//!
//! `pipeos` runs without privilege. Anything that needs root is done by
//! `pipeosd`, and only when asked through this door. The list of things that
//! can be asked is [`Request`]: it is fixed at build time, and `pipeosd`
//! refuses anything that is not on it.
//!
//! One request and one answer per connection, each a single line of JSON
//! ending in a newline, over a local socket.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// Where `pipeosd` listens unless told otherwise.
pub const DEFAULT_SOCKET: &str = "/run/pipeos/door.sock";

/// The largest request or answer, in bytes, newline included. A longer line
/// is refused without being parsed.
pub const MAX_FRAME: usize = 64 * 1024;

/// How long either side waits for the other before giving up.
pub const TIMEOUT: Duration = Duration::from_secs(5);

/// How long the health verdict may take. A check that has not finished by
/// then has failed. Whoever asks for the verdict waits this long and
/// [`TIMEOUT`] more.
pub const HEALTH_LIMIT: Duration = Duration::from_secs(30);

/// How long writing an image to a slot and reading it back may take. A slow
/// stick needs minutes for it.
pub const UPDATE_LIMIT: Duration = Duration::from_secs(30 * 60);

/// How long a job may run. Then it is stopped.
pub const JOB_LIMIT: Duration = Duration::from_secs(10 * 60);

/// Default outbound data limit for one job run, in bytes (50 MB).
pub const DEFAULT_EGRESS_MAX_BYTES: u64 = 50 * 1024 * 1024;

/// A password or a recovery code on its way through the door. It is not shown
/// where a request or an answer is printed for a log.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Secret(String);

impl Secret {
    /// Wraps the text.
    #[must_use]
    pub fn new(text: String) -> Self {
        Secret(text)
    }

    /// The text itself.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret")
    }
}

/// What a person may do on this box. The table is the dashboard's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Role {
    /// Everything.
    Owner,
    /// Sees results, approves or rejects them, and asks for jobs.
    Reviewer,
    /// Sees how the box is, and what was published.
    Viewer,
}

/// Someone who may sign in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Account {
    /// The person's name, as they typed it.
    pub name: String,
    /// What they may do.
    pub role: Role,
    /// Another number after each change to the account, so that whoever signed
    /// in before the change is not taken for signed in after it.
    pub change: u64,
    /// The id of the box it was copied from, if it was not made here.
    #[serde(default)]
    pub from: Option<String>,
    /// The ids of the boxes it was copied to from here.
    #[serde(default)]
    pub copied_to: Vec<String>,
}

/// An account on its way to another box of the cluster, when an Owner copies
/// it (`docs/cluster.md` section 8). The password is as it is kept: not the
/// one that is typed, and enough to guess at it without being counted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccountCopy {
    /// The person's name.
    pub name: String,
    /// What they may do.
    pub role: Role,
    /// Their password, as it is kept.
    pub password: Secret,
}

/// When a job runs: at one time, on some days of the week.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct When {
    /// The days, 0 for Monday to 6 for Sunday.
    pub days: Vec<u8>,
    /// The hour there, 0 to 23.
    pub hour: u8,
    /// The minute.
    pub minute: u8,
    /// Where: a time zone, such as `Europe/London`.
    pub zone: String,
}

/// Where a job may send traffic, and which bound secrets the proxy may attach.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EgressPolicy {
    /// Allowed destination hostnames (or RFC1918 addresses when `allow_lan` is true).
    /// Empty means the job has no network access.
    #[serde(default)]
    pub hosts: Vec<String>,
    /// Names of vault secrets the gateway may inject for this job.
    #[serde(default)]
    pub secrets: Vec<String>,
    /// Maximum outbound and inbound bytes allowed per run, if set.
    #[serde(default)]
    pub max_bytes: Option<u64>,
    /// Whether an Owner approved reaching RFC1918 addresses on the local network.
    #[serde(default)]
    pub allow_lan: bool,
    /// Whether an Owner approved falling back to TLS 1.2 when a site lacks TLS 1.3.
    #[serde(default)]
    pub allow_tls12: bool,
}

/// Public metadata about a secret kept in the box's vault (never its value).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SecretInfo {
    /// The secret's name.
    pub name: String,
    /// The single site host this secret is bound to.
    pub host: String,
    /// The HTTP header the gateway injects this secret into.
    pub header: String,
    /// Whether the injected value is prefixed with `Bearer `.
    pub bearer: bool,
}

/// Outbound traffic counted for one destination host during a job run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostTraffic {
    /// The destination hostname.
    pub host: String,
    /// Number of allowed requests or tunnels opened.
    pub requests: u32,
    /// Bytes sent to the upstream host.
    pub bytes_sent: u64,
    /// Bytes received from the upstream host.
    pub bytes_received: u64,
}

/// Tamper-proof summary of outbound network activity for one job run.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EgressSummary {
    /// Per-host traffic counts for allowed requests.
    #[serde(default)]
    pub allowed: Vec<HostTraffic>,
    /// Distinct hostnames or targets blocked by policy, SSRF filter, or TLS guard.
    #[serde(default)]
    pub blocked: Vec<String>,
    /// Secret names injected by the gateway during the run (never values).
    #[serde(default)]
    pub secrets_used: Vec<String>,
}

/// A job, and how it is getting on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Job {
    /// Its name.
    pub name: String,
    /// When it runs by itself, if it does.
    pub when: Option<When>,
    /// When that is next, as clocks there will say it.
    pub next: Option<String>,
    /// Whether what it leaves is published with nobody looking at it.
    pub trusted: bool,
    /// Whether it runs at this moment.
    pub running: bool,
    /// Its last runs, the latest first.
    pub runs: Vec<JobRun>,
    /// Where this job may reach on the network, if anywhere.
    #[serde(default)]
    pub egress: EgressPolicy,
}

/// One line of the file `decisions` beside the results, which `pipeosd`
/// writes and the dashboard reads: who decided what, and when. The fields
/// are in the order of the alphabet, as the lines have had them from the
/// first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Decision {
    /// The account that decided.
    pub by: String,
    /// What they decided.
    pub did: Decided,
    /// The job's name.
    pub job: String,
    /// The run it was about; none for trusting a job.
    pub run: Option<u64>,
    /// In seconds since 1970.
    pub when: u64,
}

/// What somebody decided about a run's results, or about a job.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Decided {
    /// The results may be seen.
    #[serde(rename = "approved")]
    Approved,
    /// The results are thrown away.
    #[serde(rename = "rejected")]
    Rejected,
    /// The job's results are published without being asked about.
    #[serde(rename = "trusted")]
    Trusted,
    /// They wait for approval again.
    #[serde(rename = "not trusted")]
    NotTrusted,
    /// The job may reach local-network (RFC1918) addresses.
    #[serde(rename = "lan allowed")]
    LanAllowed,
    /// The job may no longer reach local-network addresses.
    #[serde(rename = "lan blocked")]
    LanBlocked,
    /// The job may fall back to TLS 1.2 for older sites.
    #[serde(rename = "tls12 allowed")]
    Tls12Allowed,
    /// The job requires TLS 1.3 or newer.
    #[serde(rename = "tls12 blocked")]
    Tls12Blocked,
}

/// One run of a job.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JobRun {
    /// When it started, as clocks said where its schedule is.
    pub at: String,
    /// How long it took, in seconds.
    pub seconds: u64,
    /// Why it did not work, if it did not.
    pub problem: Option<String>,
}

/// A certificate for one name, and its key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Certificate {
    /// The name a browser asks for, such as `pipeos.local`.
    pub name: String,
    /// The certificate and the authority that signed it, PEM text.
    pub certificate: String,
    /// The certificate's key, PEM text.
    pub key: Secret,
}

/// The authority that signs for `pipeos.local`, which the boxes of a cluster
/// share (`docs/cluster.md` section 8).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SharedAuthority {
    /// How many came before it. Of two, the boxes take the later one.
    pub number: u64,
    /// Its certificate, PEM text.
    pub certificate: String,
    /// Its key, PEM text.
    pub key: Secret,
}

/// Everything `pipeos` may ask `pipeosd` to do. Adding a line here is how a
/// new privileged action comes to exist, and each one gets a test.
///
/// A request that carries nothing is still written with braces, `Version {}`:
/// that is what makes the parser refuse a field it does not know.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "request", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Request {
    /// Which version of `pipeosd` is running.
    Version {},
    /// What the hardware says it is. The serial number is readable only by
    /// root, which is why this goes through the door.
    HardwareFacts {},
    /// Is this box healthy: one verdict, pass or fail, within
    /// [`HEALTH_LIMIT`]. It is what decides whether a new version is kept.
    Health {},
    /// The box's name, from the saved state.
    Name {},
    /// Update from a file: write the system image in it to the idle slot
    /// of the box's own stick, read it back, set that slot to be tried
    /// once, and restart.
    Update {
        /// The file, as a whole path.
        file: String,
    },
    /// What going back would do, for the Owner to see before saying yes:
    /// the version this box ran before, and what would be lost. Nothing is
    /// changed.
    GoBackPlan {},
    /// Go back to the version this box ran before, in the other slot: set
    /// it to be tried once, and restart.
    GoBack {},
    /// Which version is running, which slot the box starts from, and what
    /// became of the versions that were tried.
    Versions {},
    /// Give the box a name, and save it.
    SetName {
        /// The new name.
        name: String,
    },
    /// Give a job what it runs. A new job gets a folder and a user of its
    /// own.
    SetJob {
        /// The job.
        job: String,
        /// The script, whole, with its first line saying what runs it.
        script: String,
    },
    /// Every job, and where results are.
    Jobs {},
    /// What a job runs.
    Script {
        /// The job.
        job: String,
    },
    /// Have a job run by itself, or no longer.
    SetSchedule {
        /// The job.
        job: String,
        /// When, or never.
        when: Option<When>,
    },
    /// Have what a job leaves published with nobody looking, or no longer.
    SetTrusted {
        /// The job.
        job: String,
        /// Whether.
        trusted: bool,
        /// Who said so.
        by: String,
    },
    /// Set where a job may send network traffic and which bound secrets it may use.
    SetEgress {
        /// The job.
        job: String,
        /// Allowed destination hostnames.
        hosts: Vec<String>,
        /// Vault secret names the gateway may inject for this job.
        secrets: Vec<String>,
        /// Optional per-run byte cap.
        max_bytes: Option<u64>,
    },
    /// Allow or block a job from reaching RFC1918 local-network addresses.
    SetJobLan {
        /// The job.
        job: String,
        /// Whether local-network addresses are permitted.
        allow_lan: bool,
        /// Who approved or revoked this.
        by: String,
    },
    /// Allow or block a job from falling back to TLS 1.2.
    SetJobTls12 {
        /// The job.
        job: String,
        /// Whether TLS 1.2 fallback is permitted.
        allow_tls12: bool,
        /// Who approved or revoked this.
        by: String,
    },
    /// List every secret kept in the vault (metadata only, never values).
    Secrets {},
    /// Save or replace a domain-bound secret in the encrypted vault.
    SetSecret {
        /// The secret's name.
        name: String,
        /// The single site host this secret is bound to.
        host: String,
        /// The HTTP header name to inject.
        header: String,
        /// Whether to prepend `Bearer `.
        bearer: bool,
        /// The secret value.
        value: Secret,
    },
    /// Remove a secret from the vault.
    RemoveSecret {
        /// The secret's name.
        name: String,
    },
    /// Take a job away, with its files. What it published stays.
    RemoveJob {
        /// The job.
        job: String,
    },
    /// Publish what a run left, or throw it away.
    Decide {
        /// The job.
        job: String,
        /// The run: when it started, in seconds since 1970.
        run: u64,
        /// Whether to publish it.
        approve: bool,
        /// Who decided.
        by: String,
    },
    /// Write the working set, which is kept in memory, to the stick now.
    /// It is asked for when the box stops; otherwise it happens hourly.
    WriteOut {},
    /// The USB sticks a new stick could be made on: never an internal
    /// drive, nor the stick the box started from.
    Sticks {},
    /// Make a stick with the version that is running: everything on it is
    /// erased.
    MakeStick {
        /// Which, as [`Request::Sticks`] named it. A stick plugged in since
        /// has another name.
        stick: String,
    },
    /// Take a version list: which versions this box may be offered. It is
    /// refused unless both release keys signed it and it is no older than
    /// the one the box has.
    AcceptList {
        /// The list, whole.
        list: String,
        /// Its signature file, whole.
        signature: String,
    },
    /// Is there a newer version this box may be offered?
    Offer {},
    /// What the clock says, when it was last set, and whether it can be
    /// right. It is not part of the health verdict, which decides whether
    /// an update is kept.
    Clock {},
    /// Set the clock, and the machine's own.
    SetClock {
        /// Seconds since 1970-01-01, UTC.
        seconds: u64,
    },
    /// What the dashboard shows a browser to prove that it is this box. Made
    /// the first time it is asked for.
    Certificates {},
    /// What this box proves who it is to another box with.
    Identity {},
    /// The boxes of this box's cluster: itself alone, or with others.
    Cluster {},
    /// Add a box that an Owner accepted.
    AddMember {
        /// What it goes by until an Owner gives it another name.
        name: String,
        /// Its two keys.
        keys: cluster::Authority,
    },
    /// Give a box in the cluster another name.
    RenameMember {
        /// Which.
        id: String,
        /// The name.
        name: String,
    },
    /// Take a box out of the cluster. The others get a new authority.
    RemoveMember {
        /// Which.
        id: String,
    },
    /// Take in another member's copy of the list.
    MergeMembers {
        /// The id of the box it came from.
        from: String,
        /// It.
        members: cluster::Members,
    },
    /// The authority for `pipeos.local`, to hand to another member. It is
    /// refused when that box is not one at this moment.
    SharedAuthority {
        /// The id of the box it is for.
        to: String,
    },
    /// Take another member's authority, if it is later than this box's.
    TakeAuthority {
        /// The id of the box it came from, which has to be a member still.
        from: String,
        /// It.
        authority: SharedAuthority,
    },
    /// Join the cluster that accepted this box. Only for a box that nobody
    /// has claimed and that is in no cluster.
    Join {
        /// The list, with this box in it.
        members: cluster::Members,
        /// The cluster's authority.
        authority: SharedAuthority,
    },
    /// Show the six digits on the box's own screen.
    ShowDigits {
        /// Them.
        digits: u32,
    },
    /// Who may sign in to this box. Nobody: it has not been claimed.
    Accounts {},
    /// Claim a box that nobody has: make its first account, an Owner's.
    FirstOwner {
        /// The person's name.
        name: String,
        /// Their password.
        password: Secret,
    },
    /// Is this that person's password? Whoever asks for a stranger sees to it
    /// that they cannot ask often.
    SignIn {
        /// The name typed.
        name: String,
        /// The password typed.
        password: Secret,
    },
    /// Give an Owner a new password, for the recovery code.
    Recover {
        /// The code typed.
        code: Secret,
        /// Which Owner.
        name: String,
        /// Their new password.
        password: Secret,
    },
    /// Make a new recovery code, and end the old one.
    NewRecoveryCode {},
    /// An Owner has the recovery code on paper.
    RecoveryCodeKept {},
    /// Add an account.
    AddAccount {
        /// The person's name.
        name: String,
        /// What they may do.
        role: Role,
        /// Their password.
        password: Secret,
    },
    /// Change what someone may do.
    SetRole {
        /// Whose account.
        name: String,
        /// What they may do from now on.
        role: Role,
    },
    /// Give someone a new password.
    SetPassword {
        /// Whose account.
        name: String,
        /// The new password.
        password: Secret,
    },
    /// Take an account away.
    RemoveAccount {
        /// Whose.
        name: String,
    },
    /// An account as another member is to have it, for an Owner who copies
    /// it there.
    CopyOfAccount {
        /// Whose.
        name: String,
        /// The id of the box it is for, which has to be a member.
        to: String,
    },
    /// Write down which boxes an account was copied to from here.
    SetCopies {
        /// Whose.
        name: String,
        /// The ids of the boxes.
        to: Vec<String>,
    },
    /// Take an account that an Owner copied here from another member.
    TakeAccount {
        /// The id of the box it came from, which has to be a member.
        from: String,
        /// It.
        account: AccountCopy,
    },
    /// Take away an account that was copied here.
    DropAccount {
        /// The id of the box that says so, which has to be a member.
        from: String,
        /// Whose.
        name: String,
    },
    /// Run a job now, as its own user, and wait for it: at most
    /// [`JOB_LIMIT`].
    RunJob {
        /// The job.
        job: String,
    },
}

/// A stick that a new one could be made on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BlankStick {
    /// What to call it when asking for it to be written.
    pub id: String,
    /// What it says it is: its maker and model.
    pub what: String,
    /// Its size, in bytes.
    pub size: u64,
    /// It has no partitions. One that is not empty may hold something.
    pub empty: bool,
}

/// What `pipeosd` says back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "answer", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Response {
    /// The answer to [`Request::Version`].
    Version {
        /// The version `pipeosd` was built as.
        version: String,
    },
    /// The answer to [`Request::HardwareFacts`]. A fact the hardware does
    /// not give is `None`.
    HardwareFacts {
        /// The model name, such as "ThinkCentre M920q".
        model: Option<String>,
        /// The machine's serial number.
        serial: Option<String>,
        /// The firmware (BIOS) version.
        firmware: Option<String>,
    },
    /// The answer to [`Request::Health`].
    Health {
        /// Pass, or fail with the check that failed and why.
        verdict: Verdict,
    },
    /// The answer to [`Request::Name`] and [`Request::SetName`]: the name
    /// that is saved now, or `None` if the box has never been named.
    Name {
        /// The box's name.
        name: Option<String>,
    },
    /// The answer to [`Request::Sticks`].
    Sticks {
        /// What there is, perhaps nothing.
        sticks: Vec<BlankStick>,
    },
    /// The answer to [`Request::MakeStick`]: it is finished, and was read
    /// back and checked.
    StickMade {},
    /// The answer to [`Request::AcceptList`] and [`Request::Offer`].
    Offer {
        /// The version that is running.
        running: String,
        /// The newest version the box may be offered, if one is newer.
        newer: Option<String>,
        /// The day the list was signed, such as 2027-03-02.
        signed: Option<String>,
        /// Why nothing can be said about newer versions: there is no list,
        /// or it is out of date.
        problem: Option<String>,
    },
    /// The answer to [`Request::Clock`] and [`Request::SetClock`]. Times are
    /// seconds since 1970-01-01, UTC.
    Clock {
        /// What the clock says now.
        now: u64,
        /// When it was last set; `None` if it never was on this box.
        last_set: Option<u64>,
        /// Why it cannot be right, if it cannot.
        wrong: Option<String>,
    },
    /// The answer to [`Request::Update`]: the image is in the slot, the
    /// slot will be tried at the next start, and the box is restarting.
    Written {
        /// The slot that now holds it, `a` or `b`.
        slot: String,
        /// The version in it.
        version: String,
    },
    /// The answer to [`Request::GoBackPlan`].
    GoBackPlan {
        /// The slot the earlier version is in, `a` or `b`.
        slot: String,
        /// The version in it.
        version: String,
        /// The parts of the saved state that would be as they were before
        /// the update: changes made to them since would be lost.
        lost: Vec<String>,
    },
    /// The answer to [`Request::GoBack`]: the other slot will be tried at
    /// the next start, and the box is restarting.
    GoingBack {
        /// The slot, `a` or `b`.
        slot: String,
        /// The version in it.
        version: String,
    },
    /// The answer to [`Request::Versions`].
    Versions {
        /// The version that is running.
        running: String,
        /// The slot it is running from, `a` or `b`; `None` on a machine
        /// that was not started as a box.
        slot: Option<String>,
        /// The slot the box starts from.
        good: Option<String>,
        /// The version waiting to be tried at the next start, if any.
        waiting: Option<String>,
        /// What became of each version that was tried, oldest first.
        tried: Vec<Tried>,
    },
    /// The answer to [`Request::Certificates`]: one for `pipeos.local`, and
    /// one for the box's own name if it has been given one.
    Certificates {
        /// Them, `pipeos.local` first.
        certificates: Vec<Certificate>,
    },
    /// The answer to [`Request::Identity`]: a seed for each key, as
    /// hexadecimal text.
    Identity {
        /// For Ed25519.
        ed25519: Secret,
        /// For ML-DSA-87.
        ml_dsa_87: Secret,
    },
    /// The answer to [`Request::Cluster`], and to each request that changes
    /// it: how it is now.
    Cluster {
        /// This box's id.
        id: String,
        /// The list.
        members: cluster::Members,
        /// Which authority it has: two boxes that say the same have the same.
        authority: String,
    },
    /// The answer to [`Request::SharedAuthority`].
    SharedAuthority {
        /// It.
        authority: SharedAuthority,
    },
    /// The answer to [`Request::ShowDigits`].
    Shown {},
    /// The answer to [`Request::Accounts`], and to each request that changes
    /// them: how they are now.
    Accounts {
        /// Who may sign in.
        accounts: Vec<Account>,
        /// Each time the recovery code was used, in seconds since 1970.
        recovered: Vec<u64>,
        /// Whether an Owner said that they have the recovery code on paper.
        code_kept: bool,
    },
    /// The answer to [`Request::FirstOwner`] and
    /// [`Request::NewRecoveryCode`]. It is not kept, and not said again.
    RecoveryCode {
        /// The code.
        code: Secret,
    },
    /// The answer to [`Request::CopyOfAccount`].
    AccountCopy {
        /// It.
        account: AccountCopy,
    },
    /// The answer to [`Request::SignIn`], when the password was right.
    SignedIn {
        /// Whose it was.
        account: Account,
    },
    /// The answer to [`Request::WriteOut`]: all of it is on the stick.
    WrittenOut {},
    /// The answer to [`Request::Jobs`].
    Jobs {
        /// Them, by name.
        jobs: Vec<Job>,
        /// The folder with what they left: `held` and `published`, each with
        /// a folder for each job, with one for each run. The dashboard reads
        /// it itself, because a file can be larger than an answer.
        results: String,
    },
    /// The answer to [`Request::Script`].
    Script {
        /// It.
        script: String,
    },
    /// The answer to each request that changes a job, or what it left.
    JobSaved {
        /// The job.
        job: String,
    },
    /// The answer to [`Request::Secrets`].
    Secrets {
        /// Every secret in the vault (metadata only).
        secrets: Vec<SecretInfo>,
    },
    /// The answer to [`Request::SetSecret`] and [`Request::RemoveSecret`].
    SecretSaved {
        /// The secret's name.
        name: String,
    },
    /// The answer to [`Request::RunJob`]: it ran, well or not.
    JobRan {
        /// The number it ended with; `None` if something stopped it.
        code: Option<i32>,
        /// The end of what it printed.
        output: String,
    },
    /// The request was not carried out.
    Refused {
        /// Why, in words a person can read.
        reason: String,
    },
}

/// What became of a version that was tried.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct Tried {
    /// The version.
    pub version: String,
    /// Whether the box stayed on it.
    pub kept: bool,
    /// If it did not: why, in words a person can read.
    pub reason: Option<String>,
}

/// The health verdict. There is no third answer: a check that could not be
/// made, or did not finish in time, is a fail.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "is", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Verdict {
    /// Every check passed.
    Pass {},
    /// The first check on the list that did not pass.
    Fail {
        /// Which check, in the words the list uses.
        check: String,
        /// Why, in words a person can read.
        reason: String,
    },
}

/// What can go wrong when asking.
#[derive(Debug)]
pub enum DoorError {
    /// The socket could not be reached, or the connection broke.
    Io(io::Error),
    /// A line was longer than [`MAX_FRAME`].
    TooLong,
    /// The other side closed the connection without a full line.
    Closed,
    /// The line was not a request or an answer this build knows.
    Malformed(String),
}

impl std::fmt::Display for DoorError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DoorError::Io(e) => write!(f, "{e}"),
            DoorError::TooLong => write!(f, "the message is longer than {MAX_FRAME} bytes"),
            DoorError::Closed => write!(f, "the connection closed before a full message arrived"),
            DoorError::Malformed(why) => write!(f, "not a message this version knows: {why}"),
        }
    }
}

impl std::error::Error for DoorError {}

impl From<io::Error> for DoorError {
    fn from(e: io::Error) -> Self {
        DoorError::Io(e)
    }
}

/// Reads one line of at most [`MAX_FRAME`] bytes, without its newline.
///
/// Never holds more than `MAX_FRAME` bytes, however much the other side
/// sends.
pub fn read_frame(stream: impl Read) -> Result<Vec<u8>, DoorError> {
    let mut line = Vec::new();
    let mut limited = BufReader::new(stream.take(MAX_FRAME as u64));
    limited.read_until(b'\n', &mut line)?;
    match line.pop() {
        Some(b'\n') => Ok(line),
        Some(_) if line.len() + 1 >= MAX_FRAME => Err(DoorError::TooLong),
        _ => Err(DoorError::Closed),
    }
}

/// Writes one message as a line of JSON.
pub fn write_frame(mut stream: impl Write, message: &impl Serialize) -> Result<(), DoorError> {
    let mut line = serde_json::to_vec(message).map_err(|e| DoorError::Malformed(e.to_string()))?;
    line.push(b'\n');
    if line.len() > MAX_FRAME {
        return Err(DoorError::TooLong);
    }
    stream.write_all(&line)?;
    stream.flush()?;
    Ok(())
}

/// Turns one line into a request, or says why it is not one.
pub fn parse_request(line: &[u8]) -> Result<Request, DoorError> {
    serde_json::from_slice(line).map_err(|e| DoorError::Malformed(e.to_string()))
}

/// Asks `pipeosd`, listening at `socket`, to carry out `request`.
pub fn ask(socket: &Path, request: &Request) -> Result<Response, DoorError> {
    ask_within(socket, request, TIMEOUT)
}

/// As [`ask`], waiting up to `wait` for the answer: for a request whose
/// answer takes time by design.
pub fn ask_within(socket: &Path, request: &Request, wait: Duration) -> Result<Response, DoorError> {
    let stream = UnixStream::connect(socket)?;
    stream.set_read_timeout(Some(wait))?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    // `pipeosd` may refuse and close before it has read the request: then
    // the write can fail, and the refusal is still there to be read. The
    // answer is what the caller came for, so a failed write is reported only
    // when no answer arrived.
    let sent = write_frame(&stream, request);
    let line = match (read_frame(&stream), sent) {
        (Ok(line), _) => line,
        (Err(_), Err(not_sent)) => return Err(not_sent),
        (Err(no_answer), Ok(())) => return Err(no_answer),
    };
    serde_json::from_slice(&line).map_err(|e| DoorError::Malformed(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_decision_is_written_as_the_lines_in_the_file_are() {
        let line = r#"{"by":"Sam","did":"not trusted","job":"report","run":null,"when":86400}"#;
        let decision: Decision = serde_json::from_str(line).unwrap();
        assert_eq!((decision.did, decision.run), (Decided::NotTrusted, None));
        assert_eq!(serde_json::to_string(&decision).unwrap(), line);
    }

    #[test]
    fn a_request_is_one_short_line() {
        let mut out = Vec::new();
        write_frame(&mut out, &Request::HardwareFacts {}).unwrap();
        assert_eq!(out, b"{\"request\":\"hardware-facts\"}\n");
    }

    #[test]
    fn every_request_survives_the_trip() {
        let named = Request::SetName { name: "desk".into() };
        for request in [
            Request::Version {},
            Request::HardwareFacts {},
            Request::Health {},
            Request::Name {},
            Request::Versions {},
            Request::GoBackPlan {},
            Request::GoBack {},
            Request::Update { file: "/x".into() },
            named,
            Request::SetJob {
                job: "x".into(),
                script: "#!/bin/sh\n".into(),
            },
            Request::SetEgress {
                job: "x".into(),
                hosts: vec!["api.example".into()],
                secrets: vec!["api-key".into()],
                max_bytes: Some(1024),
            },
            Request::SetJobLan {
                job: "x".into(),
                allow_lan: true,
                by: "Sam".into(),
            },
            Request::SetJobTls12 {
                job: "x".into(),
                allow_tls12: true,
                by: "Sam".into(),
            },
            Request::Secrets {},
            Request::SetSecret {
                name: "api-key".into(),
                host: "api.example".into(),
                header: "Authorization".into(),
                bearer: true,
                value: Secret::new("sk_test".into()),
            },
            Request::RemoveSecret { name: "api-key".into() },
            Request::RunJob { job: "x".into() },
            Request::WriteOut {},
            Request::Clock {},
            Request::Offer {},
            Request::Sticks {},
            Request::MakeStick { stick: "sdb-9".into() },
            Request::AcceptList {
                list: "{}".into(),
                signature: "{}".into(),
            },
            Request::SetClock { seconds: 1 },
        ] {
            let mut out = Vec::new();
            write_frame(&mut out, &request).unwrap();
            let line = read_frame(out.as_slice()).unwrap();
            assert_eq!(parse_request(&line).unwrap(), request);
        }
    }

    #[test]
    fn a_verdict_is_pass_or_fail_and_nothing_else() {
        let fail = Response::Health {
            verdict: Verdict::Fail {
                check: "the door".into(),
                reason: "shut".into(),
            },
        };
        let mut out = Vec::new();
        write_frame(&mut out, &fail).unwrap();
        assert_eq!(
            out,
            b"{\"answer\":\"health\",\"verdict\":{\"is\":\"fail\",\"check\":\"the door\",\"reason\":\"shut\"}}\n"
        );
        let pass: Response = serde_json::from_str(r#"{"answer":"health","verdict":{"is":"pass"}}"#).unwrap();
        assert_eq!(
            pass,
            Response::Health {
                verdict: Verdict::Pass {}
            }
        );
        assert!(serde_json::from_str::<Response>(r#"{"answer":"health","verdict":{"is":"unknown"}}"#).is_err());
        assert!(serde_json::from_str::<Response>(r#"{"answer":"health","verdict":{"is":"pass","but":"x"}}"#).is_err());
    }

    #[test]
    fn only_a_request_on_the_list_with_its_own_fields_is_a_request() {
        for not_one in [
            &br#"{"request":"run","command":"id"}"#[..],
            br#"{"request":"version","as":"root"}"#,
        ] {
            assert!(matches!(parse_request(not_one), Err(DoorError::Malformed(_))));
        }
    }

    #[test]
    fn a_line_is_read_up_to_the_limit_and_refused_unparsed_over_it() {
        let mut exact = vec![b'a'; MAX_FRAME - 1];
        exact.push(b'\n');
        assert_eq!(read_frame(exact.as_slice()).unwrap().len(), MAX_FRAME - 1);
        let long = vec![b'a'; MAX_FRAME * 2];
        assert!(matches!(read_frame(long.as_slice()), Err(DoorError::TooLong)));
    }

    #[test]
    fn a_line_cut_short_is_not_accepted() {
        assert!(matches!(
            read_frame(&b"{\"request\":\"version\"}"[..]),
            Err(DoorError::Closed)
        ));
        assert!(matches!(read_frame(&b""[..]), Err(DoorError::Closed)));
    }

    #[test]
    fn a_refusal_sent_before_the_request_was_read_is_still_heard() {
        use std::os::unix::net::UnixListener;

        let dir = std::env::temp_dir().join(format!("door-refusal-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let socket = dir.join("door.sock");
        let _ = std::fs::remove_file(&socket);
        let listener = UnixListener::bind(&socket).unwrap();
        const TIMES: usize = 200;
        // answers without reading, then closes: what pipeosd does to a
        // caller it will not serve
        let server = std::thread::spawn(move || {
            for stream in listener.incoming().take(TIMES) {
                let refusal = Response::Refused { reason: "no".into() };
                write_frame(&stream.unwrap(), &refusal).unwrap();
            }
        });
        // many times, because which side gets there first is a race, and
        // the answer must be heard either way
        for _ in 0..TIMES {
            let answer = ask(&socket, &Request::Version {});
            assert!(matches!(answer, Ok(Response::Refused { .. })), "{answer:?}");
        }
        server.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
