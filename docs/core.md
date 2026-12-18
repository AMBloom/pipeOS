# The core

Status: **accepted, open to change in review** (#385, decided 2026-12-10).
Each part is built when its issue is worked; `README.md` says what is there.

The core is what every box runs and what the reliability promise covers. If a
thing is not on this list it is an add-on, a lab tool, or gone. A single box
and a cluster run the same core; a box by itself is a cluster of one
(`docs/cluster.md`).

**The whole core is written in Rust (decided 2026-12-11, section 8).** None of
today's Python or shell is brought in as code.

How to read the "from today" columns: **carry** means the part keeps today's
behaviour and is rewritten in Rust from today's code, which is the reference
for what it must do; **rebuild** means the part is designed again and today's
code is reference only; **new** means nothing exists; **drop** means it
does not come along. Line counts are from the current version at commit
`19c634b`. The fate of each file is a proposal based on the 2026-12-07 size
research and the file's own description, not on a full read of every file.

## 1. The parts

| # | Part | What the owner gets | From today |
|---|---|---|---|
| 1 | Jobs and schedule | A job is a command or an assistant-built script, run on days and times in local time, with history (#386, #388) | carry the schedule and job rules; rebuild the runner |
| 2 | Review and requests | Results wait for a Reviewer; staff ask for jobs (#389, #390) | new |
| 3 | Storage share | Inputs read from the office's server, read-only; approved results on the box's own share (#393) | carry |
| 4 | Users, roles and sign-in | Owner, Reviewer, Viewer; two Owners at most per box; a recovery code (#391) | rebuild |
| 5 | Secrets vault | Secrets for jobs, kept encrypted; the key is sealed to the machine's TPM (#439) | carry, change how it is sealed |
| 6 | Usage and spending caps | What the assistant has cost, and a cap for the month and the day that never stops a script job | carry |
| 7 | Files browser | Work with the files on the box from the dashboard, with a bin for what is deleted (#521) | rebuild |
| 8 | Backup | To a USB drive, a folder on the office's server, or a second disk (#243) | carry, re-scoped |
| 9 | Updates | Ask first; whole versions; two slots; return by itself; go back (#376, #377) | rebuild |
| 10 | Health check | One verdict, with reasons (#394) | rebuild |
| 11 | Notices | Every notice in the dashboard, kept and acknowledged; a daily summary (#396) | new |
| 12 | Setup | The first hour, from a phone or a laptop (#398) | rebuild |
| 13 | Clustering | Equal boxes, one address, add a box from the dashboard (#400) | carry the primitive; rebuild what sits on it |
| 14 | Owner manual | One screen per routine task, on the box (#422) | new |
| 15 | What leaves this box | One page listing every service that sends data (#397) | new |

Built in, and off until the owner turns it on:

| Part | What it is | From today |
|---|---|---|
| The assistant | Builds and tests a job from a form; called back when a job breaks (#387, #405). No chat. A box with no assistant chosen works fully; only the form is absent. | rebuild around a provider choice |
| pipe | Messages to the owner, for owners who use pipe | carry the daemon; drop the agent loop |
| A terminal | Off. An Owner turns it on for a named person, who gets their own unprivileged user; never a root shell (#440) | rebuild |

## 2. Services

| Today | Next | Note |
|---|---|---|
| `pipeos-web` | core, rebuild | The dashboard (`pipeos-dashboard`). The same program answers for `NAME.local`, and for `pipeos.local` while this box holds it, and speaks to the other boxes (`docs/cluster.md`): where the pages are not served, the name must not lead. It says the name, the address and "who is there?" to the network, and nothing else (#528). |
| `pipeos-identity` | core, carry | The box's permanent id from its hardware. |
| `pipeos-firewall`, `pipeos-net` | core, carry | Every wired port asks for an address by itself. Only the local network gets in, only to services that are on, and IPv4 only. If the rules cannot be loaded the box stays off the network (#528). Outbound `chain output` drops all direct traffic from job UIDs (`10000..=59999`) and the assistant (`801`), permitting only loopback TCP to `pipeosd`'s per-run egress proxy (`127.0.0.1:38000-38099`) when allowed sites are configured (#571). |
| `pipeos-look` | core, new | Once a day, fetches the signed version list from GitHub. Installs nothing (#456). |
| `pipeos-clock` | core, new | Sets the clock from a public time server and keeps it right. `pipeosd` sets it when the Owner asks, and says when it cannot be right (#525). |
| `pipeos-vault` | core, carry and change | Sealed to the TPM, not to values read from the hardware (#439). |
| `pipeos-nas` | core, carry | The storage share; runs when the share is on. |
| `pipeos-workspace` | core, carry | Mounts the data volume. |
| `watchdog` | core, change | The machine's own timer. The start-up image starts it, and `pipeosd` holds it off only while it answers at its door, so a freeze ends in a restart within three minutes (#529). |
| `pipeos-selfcheck` | replaced | By the health check, which ends in a verdict within a time limit. |
| scheduler (today a cron tick) | core, rebuild | Runs jobs; records history. |
| notices, review | core, new | |
| `pipe-daemon` | built in, off | |
| `pipeos-terminals` | built in, off | |
| `sshd` | built in, off | The Owner turns it on behind the advanced switch. |
| `pipeos-hot` | core, rebuild | The in-memory working set stays because boxes still run from a stick. Rebuilt with #413 fixed. |
| `pipeos-assistant` | drop | The assistant chat is not in the core. |
| `pipebox-listener` | drop | An agent answering pipe messages is a lab tool. |
| `pipeos-stream` | add-on, later | |

## 3. Pages

| Today | Next |
|---|---|
| Overview | core |
| Schedule | core, as **Jobs** |
| — | core, new: **Review**, **Requests**, **Notices**, **What leaves this box** |
| Files, Secrets, Usage, Users, Updates | core |
| System | core: health, backup, restart |
| Setup | core, rebuilt as the first hour |
| Docs | core, as the owner manual |
| Cluster | core; shown only when there is more than one box (#429) |
| Services | folded into settings; the core has no list of services to toggle |
| Pipe | a section of settings |
| Assistant (chat) | dropped |
| Streaming, Network | add-ons, later |

## 4. Commands

Every command goes through the same rules as the dashboard (#386); none is a
second way to do a thing.

- **Core:** `status`, `health` (today `verify`), `schedule`, `usage`, `vault`
  and `secrets`, `backup`, `share` (today `nas`), `user`, `updates`, `cluster`.
- **Dropped, replaced by slots and whole versions:** `selfupdate`, `flash`,
  `sync-media`, `pkg`, `snapshot`, `rollback`, `known-good`, `baseline`,
  `save`, `diff`, `deploy-overlay`. A deploy of single files is not offered
  on any box (#378, decided 2026-12-12): a development box is updated like
  every other, from an image file with `pipeos update FILE`.
- **Dropped with their feature:** `card`, `work`, `lan`, `assistant`,
  `watchdog`, `firewall`, `unclaim`.

## 5. Today's code, file by file

On-box scripts (`overlay/usr/local/bin`, 8,807 lines):

| File | Lines | Fate |
|---|---|---|
| `pipeos` | 730 | rebuild as a thin front end to the same rules as the dashboard |
| `pipeos-selfcheck` | 1,203 | rebuild as the health check; about a third checks fleet matters and goes |
| `pipeos-flash`, `pipeos-selfupdate`, `pipeos-sync-media`, `pipeos-deploy-overlay`, `pipeos-save` | 2,182 | drop; replaced by slots, the installer and whole versions |
| `pipeos-schedule-run` | 298 | rebuild (job runner) |
| `pipeos-backup`, `pipeos-restore-work` | 382 | carry, re-scoped to #243 |
| `pipeos-user`, `pipeos-firewall`, `pipeos-tls-init` | 356 | carry |
| `pipebox-setup` | 201 | rebuild as the first hour |
| `pipebox-card` | 802 | drop; settings replace the card |
| `pipeos-work` | 176 | rebuild with the hot set (#413) |
| `pipebox-cohort-watch`, `pipebox-listener`, `pipebox-gh-notify`, `pipebox-claude-trust`, `pipeos-claude-attach` | 1,753 | drop; lab agent tools |
| `pipeos-assistant-run`, `pipeos-assistant-claude` | 126 | drop with the chat |
| `pipeos-stream-run` | 261 | add-on, later |
| `dev-push`, `extra-add`, `cargo` | 239 | drop; development on a box |
| `pipeos-term-run`, `pipeos-serial-getty`, `pipeos-reboot-firmware` | 74 | carry |

Timed jobs: `pipeos-gc`, `pipeos-worksweep`, `pipeos-checkout-refresh`,
`pipebox-report`, `pipebox-gh-notify` and `pipeos-autosave` are dropped. Log
rotation, the backup schedule and the working set's hourly write-out
(`pipeos-work-flush`) stay.

Web layer (`overlay/usr/local/share/pipeos/web`, 14,251 lines):

| File | Lines | Fate |
|---|---|---|
| `webd.py` | 5,665 | rebuild: server, sign-in, sessions, roles. Handlers are carried part by part. |
| `static/app.js`, `style.css`, `index.html`, `copy.js` | 3,597 | rebuild on the style guide (#423) |
| `cluster.py` | 1,319 | carry the mutual-TLS primitive; rebuild membership and what a box may ask another |
| `ledger.py` | 854 | carry (usage and caps) |
| `vault.py` | 679 | carry |
| `mdnsd.py`, `lanid.py` | 781 | carry and change for the name holder |
| `schedctl.py`, `schedtick.py`, `cronspec.py`, `jobspec.py` | 732 | carry (one set of job rules) |
| `updates.py` | 346 | rebuild |
| `nasctl.py` | 49 | carry |
| `lan.py` | 229 | add-on, later (network view) |

Each carried file is checked against the known defects of the frozen version
(#406 to #420) before it lands, and gets a test for any that touch it.

### Leftovers of removed features

`next` started empty and none of today's code is brought in as code, so a
leftover cannot arrive by itself. It can arrive when a part is rewritten from
today's code as its reference. These are the ones known in today's version,
each with what removes it:

| Leftover today | Removed by |
|---|---|
| `prompt()` and `alert()` dialogs in the page | the pages are rebuilt on the style guide (#423) |
| The card's `WOL=` and `BLINK=` fields, which outlived their services; `pipeos card set` taking a key it does not know | the card is dropped; settings replace it |
| Lab-only timed jobs that wake on every box (`pipeos-gc`, `pipeos-worksweep`, `pipeos-checkout-refresh`, `pipebox-report`) | dropped, in the list of timed jobs above |
| The same setting offered in two or three places | the Services page is folded into settings (section 3), and a command is never a second way to do a thing (section 4) |
| The health check's "went down" line about a service that is gone | the health check is rebuilt (#394) |
| The USB test VM never mounting the data volume | `scripts/check-start` starts the real image with its data volume mounted and written |
| The in-memory working set losing disk copies after a partial start | rebuilt with #413 fixed |

## 6. Packages

Today's image lists 71 packages. On 2026-12-10 the proposed rule was that a
package is in the image only if a core part calls it. **That rule is replaced
(2026-12-11).** It was written for a system that installs every package at
each start-up. With the system as one read-only image, a tool costs a little
space and nothing at start-up. There are now two lists.

**What the core depends on.** Small, and what the reliability promise covers:
the base system, `openssl`, `ca-certificates`, `chrony`, `nftables`,
`samba-server`, `samba-common-tools`, `e2fsprogs`, `sfdisk`, `partx`,
`util-linux-misc`, `smartmontools`, `nvme-cli`, `doas`, `tpm2-tools`, `pipe`,
and `openssh` (off). `ttyd` and `claude-code` come with the terminal and the
assistant. Which of these the Rust programs still call, and which they
replace, is settled part by part.

**The toolbox.** A named, published list of tools every box has, for people
in the terminal and for job scripts alike. Every release runs each tool once.
A tool is added by a pull request that adds it to this list and to that test.

| Group | Tools |
|---|---|
| Shell and text | `bash`, `jq`, `ripgrep`, `gawk`, `grep`, `sed`, `findutils`, `diffutils`, `coreutils`, `less`, `file`, `tree` |
| Working in a terminal | `vim`, `nano`, `tmux`, `htop`, `ncdu` |
| Finding and viewing | `fd`, `fzf`, `bat`, `pv`, `parallel` |
| Data and transfer | `python3`, `curl`, `rsync`, `sqlite`, `zip`, `unzip`, `zstd`, `openssl` |
| Version control | `git`, `github-cli` |

**Tool bundles.** More tools come as add-on bundles (section 8, item 6), each
switched on by itself by an Owner. The add-on mechanism is built in the first
release, and the system tools bundle ships with it as its first user; the
other bundles follow. Switching on network tools shows a plain sentence about
what they can see on the office network, and the bundle is listed on "what
leaves this box" while it is on. *The names and contents are proposed, not
settled:*

| Bundle | Tools |
|---|---|
| System tools | `strace`, `lsof`, `iotop`, `sysstat`, `pciutils`, `usbutils`, `dmidecode` |
| Network tools | `nmap`, `tcpdump`, `mtr`, `iperf3`, `iftop`, `bind-tools`, `ethtool` |
| Media tools | `ffmpeg`, `imagemagick`, `poppler`, `pandoc` |
| Data science tools | R; not RStudio, and not Julia |
| Build tools | a C compiler, `make`, the Rust toolchain |

Still open: the final names and contents of the bundles. Julia is out
(Sam, 2026-12-11): Alpine 3.24 packages R, in `community`, and does not
package Julia.

- **Go with streaming:** `chromium`, `chromium-swiftshader`, `ffmpeg`, `xvfb`, the
  fonts, `intel-media-driver`, `libva`, `libva-utils`, `mesa-vulkan-intel`.
- **Go:** `cmatrix`, `figlet`, `fortune`, `nethack`, `sl`; `netgaze` (network
  view add-on); `hermes-agent`.
- `dbus`, `libgcc` and `libstdc++` are in the image only if something above
  needs them.

## 7. Decided (2026-12-10)

Sam accepted these for now; any of them can be overturned in review.

1. **ssh.** `sshd` is in the image and off. The Owner turns it on behind the
   advanced switch.
2. **Where the system lives.** On a USB stick, as today. Both system slots
   (#374) and the data live on the stick; the internal drive is not used. The
   installer (#426) and the network install (#431) write to a stick in the
   machine.
3. **The in-memory working set** (`pipeos-hot`, `pipeos-work`) stays, because
   it exists to spare the stick. It is rebuilt with its known defect (#413)
   fixed and a test for it. Sam confirmed this the same day. Built in #520
   (`crates/pipeosd/src/working.rs`): the history of jobs, logs and usage
   figures, in at most 128 MB of memory, written to the stick each hour and
   before a restart. A file on the stick is removed only if this start read
   or wrote it.
4. **A support toolkit.** No diagnostic packages in the image. The health
   check's report is what an owner sends. (2026-12-11: the probing tools
   become add-on bundles, section 6.)
5. **Other assistants.** `hermes-agent` is gone. (`git` and `github-cli`,
   listed as going on this date, are back in the toolbox as of 2026-12-11.) The assistant choice is
   Claude, Antigravity or a compatible endpoint (#405).

## 8. Decided (2026-12-11)

Sam, by answering questions.

1. **Build order.** Updates first, then the core, then the
   first hour, then clustering. A single box is complete before
   clustering is built. Pilots (#159) may go out at that point, before
   clustering, on a release that passes the single-box release test (#381).
2. **Hardware.** The M920q is the only machine pipeOS is shipped on and
   tested on in the first release (#404). Anything else is best effort.
3. **The assistant is optional in fact** (#405). Script jobs, schedules,
   review and the share all work on a box with no assistant chosen. Setup
   does not ask for one.
4. **Security in the first release** (#361, #438, #439, #360, #359): secrets encrypted at
   rest, the assistant and jobs not running as root, signed releases, and
   cluster join trust.
5. **Secrets are sealed to the machine's TPM.**
   - The vault's key is sealed by the TPM and the sealed copy is kept on the
     stick. The box unlocks its secrets at start-up with nobody present. A
     stick taken out of the box cannot be opened, even by someone who has
     seen the machine's label. Today's key is derived from the MAC address
     and serial number, which a person can read off the machine.
   - The seal is not tied to how the machine started, so an update or a
     go-back never locks the vault. Tying it to Secure Boot is a later step,
     after signed releases (#360).
   - The recovery phrase stays, and is the way in on a replacement machine
     or after a TPM is cleared.
   - The firmware TPM (Intel PTT) is used, to be confirmed against what the
     boxes are set to.
   - Every secret #439 lists as kept in the clear moves into the vault.
   - **There is no second way of sealing.** On a box whose TPM is off or
     missing, setup stops and shows how to turn it on in the firmware
     settings. (This replaces the fallback proposed earlier the same day.)
   - Not verified: that the TPM is on in the four boxes, and that sealing
     works from a stick-started system. Both are on the M920q list in
     `docs/boot-and-update.md`, section 10.
6. **Add-ons** (#444), which shape what the core must leave room for:
   - An add-on is one signed, read-only bundle on the data volume, with its
     own data folder. No containers, and no system packages.
   - Add-ons are released in lockstep with the core: every core release
     comes with a matching build of every add-on, and an update swaps both.
   - An update keeps the previous add-on bundle until the next update, so a
     go-back needs no download.
   - An add-on runs as its own unprivileged user, writes only its own
     folder, and opens only the ports it declares. Anything more is a named
     permission the Owner sees before switching it on.
   - A bundle is downloaded when the Owner switches the add-on on, or
     installed from a bundle file on a box with no internet.
7. **Rust.** The whole core is written in Rust, with plain shell only in
   the start-up image and service scripts. Nothing of today's code is carried
   as code. Nothing moves out of the first release to pay for it.
   - Outside libraries: a short reviewed list, each with a reason, with their
     source kept in the repository and pinned, so a release builds with no
     network.
   - Two programs: a small privileged one (installing, slots, the vault,
     users) and a larger unprivileged one (the dashboard and jobs) that asks
     the first to act. This is how "not root" in item 4 is held.
   - Each job runs as a user of its own, numbered from 10000, in a folder no
     other job can open. The assistant has its own user as well. The saved
     state, the vault and the certificate key are in directories closed to
     all of them (`crates/pipeosd/src/jobs.rs`, `scripts/check-jobs`, #438).
   - What a job leaves in its `$RESULTS` folder is for people. When the job
     has ended and everything it started is stopped, `pipeosd` copies it to
     where no job can reach it, and there it waits. A Reviewer or an Owner
     approves it, which is written down with their name, and only then does
     a Viewer see it. The dashboard reads results and changes nothing
     (`crates/pipeosd/src/results.rs`, #389). One run leaves at most 50
     files and 20 MB; 20 runs of a job may wait, and one file a job writes
     is at most 64 MB. Nothing clears what was published yet, and nothing
     limits how much a job writes in all.
   - A job runs on days and at a time in a time zone, read from the
     system's own zone files (`crates/pipeosd/src/when.rs`, #386). A run
     that was missed because the box was off is made up once, when it is on
     again. Nothing runs by a clock that cannot be right.
   - The uncommitted script-jobs work for the frozen version is the worked
     example the Rust job rules are written from (#386).
8. **The toolbox** (section 6). The package rule proposed on 2026-12-10 is
   replaced by two lists. A job may be anything the toolbox runs.
9. **The terminal.** Off by default. An Owner turns it on for a named
   person, who gets their own unprivileged user in their own folder.
10. **Look and feel** (#423). The style guide is `docs/style.md`.
    - A new look, not today's: comfortable, easy to trust and very easy to
      use, with the feel of a good GNOME desktop application (Sam,
      2026-12-15, from three drawn screens; it replaces "quiet and solid").
      It is later applied to pipe messaging and the website.
    - The word is **box**.
    - Voice: terse status. When something goes wrong, the status, then the
      cause, then the one thing to do. "Backup failed 02:10. Drive not
      found. Plug it in and press Back up now."
    - The first screen is one verdict, then what needs the owner, then
      one-click buttons: approve waiting results, run a job now, back up now,
      and update or go back.
    - Pages are plain HTML, CSS and JavaScript with no build step and nothing
      fetched from outside the box.
11. **The add-on mechanism is built in the first release** (#444), with one
    bundle, system tools, to prove it. An Owner may switch on any bundle;
    network tools carries a warning.
12. **The rest of the security audit (#361) is in the first release, as
    rules for the rewrite**: terminals behind the sign-in, strict origin
    checks, less in network announcements, limits on requests from people
    not signed in, stricter web headers. They are requirements on the new
    server and its tests, not a separate piece of work.
13. **How it is built.**
    - No date. Progress is counted in milestones: a full update in a VM
      with real images (Milestone A), a single box complete, then the
      cluster.
    - Sam and Claude, one issue at a time, in the order of the dependencies
      recorded on the issues.
    - Today's boxes stay off until the next version. The frozen version gets
      no more work; its known defects (#406 to #420) are closed by the
      rewrite.
    - One M920q has its firmware settings and TPM checked now; the other
      three are checked when the first image exists (#404).

### Decided on 2026-12-15

Sam, by answering questions.

1. **One recovery code.** It restores an Owner's access (#391), opens the
   vault on a replacement machine (#439) and opens an encrypted backup
   (#243). Where this document says recovery phrase, it is this code. Each
   use is recorded and shown to every Owner. An Owner can make a new one,
   which ends the old; a backup made before that still opens with the code it
   was made under.
2. **What a power cut may lose** (#520): up to an hour of logs, usage figures
   and job history. Results, approvals and settings go straight to the
   stick, and so does when each job last started, so that a job is not run
   twice.
3. **Secrets are never shown again** once saved (#521).
4. **The Files page does everything**: look, download, upload, change and
   delete, for Owners and Reviewers. A Viewer sees and downloads published
   results only. What is deleted stays in a bin for 30 days, and is emptied
   early, oldest first, if space runs short (#521).
5. **Two spending limits**, one for each month and one for each day (#519).
6. **Capability-scoped egress & domain-bound secrets (#387, #397, #571).** Jobs have zero outbound network access by default, enforced by `firewall.nft` (`chain output`). An Owner may allow specific sites per job through `pipeosd`'s per-run egress proxy (`CONNECT` with private-IP SSRF filtering and TLS 1.3 `ServerHello` enforcement, plus `PIPEOS_GATEWAY` for injecting AES-256-GCM vault secrets bound to a single host via AAD without ever exposing raw secrets to the job). Reaching RFC1918 local-network addresses (`allow_lan`) or falling back to TLS 1.2 (`allow_tls12`) is off by default and requires explicit Owner approval recorded in `results/decisions`. Per-run egress summaries (`results/meta/`) are shown to Reviewers before approval and aggregated on `/leaving` ("What leaves this box").
7. **A new box sends two things**: is there a newer version, and what time
   is it (#397, #525).
8. **A failed backup changes the first screen at once** (#243, #394). Jobs
   keep running, and it does not decide whether an update is kept.
9. **Pilots wait for the whole single-box milestone** (#159), not for a
   smaller first version. Sam makes the sticks and brings them, there and to
   today's boxes (#384).
10. **Packages and sources are kept for every release** (#501;
    `docs/releases.md`).

## 9. Cryptography: post-quantum from the first release

Decided 2026-12-11 by Sam, except lines marked *proposed* or *to check*.

**The rule.** Everything pipeOS designs is hybrid post-quantum from the first
release: a classical algorithm and a post-quantum one together, so the result
is never weaker than the classical one alone. Classical-only is refused
between our own components. Where a part we do not control cannot comply, it
is in the list of exceptions below, with what it exposes and what would
remove it.

| Use | What is used |
|---|---|
| Release signatures: the image, the version list, add-on bundles (#360) | Two signatures, Ed25519 and ML-DSA-87. Both must verify. The image carries both public keys from the first build. |
| The link between boxes (#359) | Hybrid key exchange (P-384 with ML-KEM-1024). Each box proves who it is twice, with an Ed25519 key and an ML-DSA-87 key; both must check. A peer that offers classical only is refused. |
| Browser to dashboard | Hybrid key exchange (X25519 with ML-KEM-768), which current browsers use when the server offers it. The certificate is classical; see the exceptions. |
| The vault, saved state and backups (#439, #243) | Symmetric encryption with 256-bit keys, in an authenticated mode. A backup that must be encrypted to a public key uses a hybrid scheme. |

- **Strength.** The highest level (ML-KEM-1024, ML-DSA-87) wherever both
  ends are ours; the level browsers use (ML-KEM-768) where a browser is the
  other end.
- **Key exchange between boxes** is P-384 with ML-KEM-1024. Checked
  2026-12-11: the TLS library (rustls) supports that group with aws-lc from
  version 0.23.49. It is not in the library's default list, so the
  cryptography module turns it on for the link between boxes and offers
  nothing else there.
- **Every signed or sealed format carries an algorithm identifier** beside
  its format number, so an algorithm is replaced by an ordinary update.
- **One module.** All cryptography in both programs goes through one small
  module of the workspace, `crates/crypto` (#436); no other crate may name
  a cryptography library (`scripts/check-libraries`). Behind it is aws-lc,
  through `aws-lc-rs` and, for connections, the Rust TLS library. It is C code, and the one stated exception to "the whole core is
  Rust": no Rust implementation of ML-KEM and ML-DSA has had an independent
  review (RustCrypto's says so itself; libcrux verifies only parts of ML-DSA
  and had a flaw in signature checking in 2026, RUSTSEC-2026-0077). The
  choice is looked at again at each release. No Rust replacement is being
  built by us.
- **Release keys.** Both keys, Ed25519 and ML-DSA-87, are repository
  secrets on GitHub, and the release workflow signs with them on GitHub's
  hosted builders (Sam, 2026-12-11, #454; #380 said the same on 2026-12-07).
  The steps are in `docs/releases.md`. Both signatures are required on every
  release, for the post-quantum reason: a release stays genuine if either
  algorithm is broken. The keys are not held apart. Both sit in the same
  place, so anyone who can push a workflow to the repository, or change its
  secrets, can sign a release that every box accepts as genuine. What they
  cannot do is make a box install it: an update waits for the Owner (#376).
  Withdrawn the same day: the Ed25519 key on a separate device that it
  cannot be copied off, and the ML-DSA key as an encrypted file on the build
  machine. A hosted builder cannot reach either.

- **Two keys per box.** Each box holds an Ed25519 and an ML-DSA-87 key and
  proves both to the box at the other end. The ML-DSA-87 key makes the
  connection. The Ed25519 key then signs a value that only the two ends of
  that connection can work out, so a proof cannot be carried to another one.
  The member list records both (`docs/cluster.md` section 4). *Proposed
  2026-12-17 (#359):* these are plain public keys (RFC 7250), not
  certificates as decided on 2026-12-11. The two proofs are the same. A
  certificate would add dates, which a box with a wrong clock would refuse,
  and nothing would read what else it says.
- **ML-DSA certificates are a stable part of the TLS library.** Checked
  2026-12-11: on by default with aws-lc since rustls 0.23.44, for private
  certificate hierarchies, and ML-DSA-87 is among the signature schemes.
  Checked by running it, 2026-12-13: `crates/crypto` signs and verifies
  with ML-DSA-87 through aws-lc-rs 1.19 (a 2592-byte key, a 4627-byte
  signature), in its tests and on every box as one of the health checks.
  Run 2026-12-17: an ML-DSA-87 key in a TLS connection, in the tests of
  `crates/crypto/src/tls.rs`. The library is pinned at 0.23.49 or later (#436).

**Exceptions.** These are also shown on the box, on the "what leaves this
box" page (#397).

| Exception | Why | What it exposes | Removed when |
|---|---|---|---|
| The dashboard's certificate, as a browser sees it | Browsers accept no post-quantum certificates | A future forger could pass as a box to a browser. Recorded traffic stays safe, because the key exchange is hybrid. | Browsers accept them |
| Sign-in keys for ssh | No post-quantum signatures in common use | Future impersonation only; ssh's key exchange is already hybrid | OpenSSH ships them |
| Outside services: the assistant's provider, GitHub | Their servers choose | Whatever they do not protect | They change |

**The TPM is not an exception.** Checked 2026-12-11 against the TPM 2.0
reference implementation (`Object_spt.c` in `microsoft/ms-tpm-20-ref`): the
private part of a sealed object is encrypted with a symmetric key, and
protected by an HMAC key, both derived inside the chip from the parent key's
secret seed. The parent's RSA or elliptic-curve key takes no part, so
breaking that key does not open a sealed vault key. Two limits on that
statement: it is read from the reference code, not from the specification's
text or from Intel's firmware TPM itself; and the sealing code must not rely
on a session whose secrecy rests on the TPM's public key (#439).
