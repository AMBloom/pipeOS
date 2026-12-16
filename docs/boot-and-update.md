# Boot and update

Status: **draft for review** (issues #372, #373, #374, #379, #426; it also
fixes what #375, #377 and #378 build on). Nothing here is built and nothing
here has been run. Lines marked *proposed* are mine; everything else is
decided, with the issue it is recorded on. Section 10 lists what has to be
tried in a VM or measured on an M920q before the build work starts.

## 1. In one paragraph

A box runs from a USB stick. The stick holds a small start-up partition, two
system slots and the data volume. Each slot holds one complete version of
pipeOS as a single signed file. An update writes the slot that is not running,
tells the boot loader to try it once, and restarts. If the new version comes
up and passes the health check, it becomes the version the box starts from. If
it does not, the next restart is into the old version, which was never
touched. The box's settings and data live on the data volume, outside both
slots, and carry a version number so that an older system knows what it can
read.

## 2. What is decided

- The system and the data stay on a USB stick; the internal drive is not used
  (#374, #426).
- Two system slots, and an update never writes the slot the box started from
  (#374).
- A slot holds the released, signed file, unchanged. The same file is what the
  installer writes and what a box serves to install another machine (#374,
  #426, #431).
- A small try-once mechanism on GRUB, after RAUC's design, not an adopted
  update tool (#373).
- Updates are whole versions, offered and never applied without the Owner
  (#376, #378). That is the only way a box's system changes: there is no
  package upgrade, no setting for one, and the image names no package
  repository (`scripts/check-image`). A package added by hand on a running
  box is in memory and is gone at the next restart. Going back is a button (#377) and also happens unattended when
  the new version is not healthy (#375).
- Today's boxes move on new sticks; no stick is converted in place (#384).
- A release is offered to every box at once. The protection is that updates
  ask first and that a release can be withdrawn from the signed version list
  (#382).
- The M920q is the only machine the promises in this document are measured
  on (#404).

## 3. The stick

GPT, four partitions (`scripts/make-stick` makes it):

| # | Name | Format | Size | Holds | Written when |
|---|---|---|---|---|---|
| 1 | `PIPEOS-BOOT` | FAT32 | 64 MB | GRUB, its menu, its saved settings | install; one small write per update and per go-back |
| 2 | `PIPEOS-A` | none (the image itself) | 3 GB | system slot A | install, and when A is the idle slot of an update |
| 3 | `PIPEOS-B` | none (the image itself) | 3 GB | system slot B | when B is the idle slot of an update |
| 4 | `PIPEOS-DATA` | ext4 | the rest | data, saved state, backups' working copies | all the time |

- **The data partition has a name today's sticks do not carry** (Sam,
  2026-12-11, #455). `PIPEOS-DATA` is the proposed name, to match the other
  three. A stick of the frozen version has a partition named `PIPEWORK`, and
  during the move both sticks are in one machine (#384).
- **The running system finds its slot and its data volume by the ID of the
  disk it started from, never by a name** (#455). A second stick is not the
  system's own, whatever its partitions are called. **The ID is the unique
  ID of partition 1** (its GPT PARTUUID), which the kernel reports for each
  partition without any tool. The boot loader passes it as `pipeos.disk=`
  with `pipeos.slot=a` or `b`, and the start-up image takes partition 2 or 3
  of the disk that partition 1 is on (`docs/releases.md`, "The start-up
  image"; tried in a VM with a second stick carrying the same names,
  2026-12-11). GRUB reads that ID with `probe --part-uuid` from the
  partition it was itself loaded from (`image/grub/grub.cfg`).
- **The data volume is mounted at `/data`**, by the system's own service
  (`docs/releases.md`, "What the system starts"), from partition 4 of that
  same disk.
- **A slot is 3 GB** (Sam, 2026-12-11). The first real image is 255 MB, with
  no firmware and none of our services in it yet, so there is room for it to
  grow about twelve times. The size is fixed when a stick is made.
- Shipped boxes use a 32 GB stick. On
  such a stick this layout leaves about 25 GB for data, where today's leaves
  about 27 GB.
- **Why a slot is a partition and not a file.** If both versions were files on
  one FAT partition, an interrupted write of the new one could damage the
  partition's tables and take the old one with it. With one partition each,
  writing slot B cannot touch a byte of slot A, and the FAT partition is
  written only a few bytes at a time.
- The data volume is created by the installer, not on first boot as today.
  Today's first-boot carving is where the stick's partition table has been
  damaged before.

## 4. What is in a slot

The released file is a read-only compressed filesystem image
(squashfs) of the complete installed system: kernel, start-up image, kernel
modules, every package, and pipeOS's own code. A detached signature is
released beside it (#360). The installer writes the file's bytes to the slot
partition and the signature after it. Nothing is unpacked, so what is in the
slot is the released file, byte for byte.

At start-up the box mounts that image read-only and puts a layer in memory on
top of it for everything written while running. This is still "running from
memory": pulling the power loses nothing but what was in memory, exactly as
today.

This replaces how today's version starts, and it is the largest change in
this document:

| | Today | Next |
|---|---|---|
| The system at start-up | Alpine's packages are installed into memory from a repository on the stick, then a saved-state archive is unpacked over them | One image, built once by CI, mounted read-only |
| pipeOS's own code | Inside the saved-state archive (`/usr/local`), so it is "settings" | Inside the image, so it is "system" |
| What a version is | The packages, plus whatever the archive holds on that box | One file with one checksum, the same on every box |
| Live package upgrades | Possible, and used | None (#378): the image names no package repository, and the system is read-only |
| Kernel modules | A separate file (`modloop`) | Inside the image |

What it buys: the version a box runs is exactly the version that was tested;
start-up no longer depends on installing packages; and a slot is one file that
can be checked, copied and served.

What it costs: the release build has to produce the image (#380 becomes
"build a root filesystem", not "build a repository and an archive"), and the
start-up image needs to mount it. Alpine's own start-up image has an option
for a read-only root with a memory layer on top (`overlaytmpfs`); whether it
does all that is needed here is on the list in section 10.

## 5. Starting, and trying a new version once

GRUB lives on the first partition. It reads the kernel and the start-up image
straight out of the slot's image, so the first partition never holds a copy of
either.

GRUB keeps two saved settings (in its environment file, a fixed 1 KB file):

- `good`: the slot the box starts from, `a` or `b`.
- `try`: empty, or the slot to start once.

At each start:

1. If `try` is set, GRUB empties it, saves, and starts that slot.
2. Otherwise it starts the `good` slot.
3. If the saved settings cannot be read, it starts slot A, and offers slot B
   as a second menu entry.

The same two values are also kept on the data volume, written safely (new
file, then rename). **That copy is the authority.** GRUB's file is not safe
against a power cut during a write (#373), so every start-up compares the two.

### The copy on the data volume, and the repair

The copy is one file, `/data/system/slots`, with a format number. It holds:

- `good` and `try`, as in GRUB's file;
- with `try`: the version being tried, whether this is an update or a
  going back, and `handed-over`, set once GRUB's file has been written;
- `previous`: the version this box ran before the one it is on, and the slot
  it is in. It is written when a version that was tried passes its health
  check, and taken away before an update writes the first byte to that
  slot. It is what going back goes back to.

It is **not part of the saved state**: it is not copied before an update and
never put back after a failed one. Putting it back would undo the record of
what was tried.

Every write is in the same order: **the data volume first, then GRUB's
file.** So after a power cut the copy is never behind GRUB's file.

At each start, before the saved state is touched, `pipeosd` reads the slot
it is running from (`pipeos.slot=`), the copy, and GRUB's file, and does the
first of these that fits:

| The box is running | The copy says | What happened | What it does |
|---|---|---|---|
| `good` | no `try` | An ordinary start | If GRUB's file is damaged, or disagrees, it is rewritten from the copy. Nothing else |
| the `try` slot | `try` set | The new version started | The health check runs. Pass: `good` becomes this slot and `try` is cleared, in the copy and then in GRUB's file. Fail: the reason is recorded and the box restarts; GRUB has already cleared its `try` |
| `good` | `try` set, handed over | The new version was started and did not last: a panic, a hang, a failed check, a power cut | `try` is cleared. The saved state is put back (section 7). What was tried, and that it did not stay up, is recorded for the Owner |
| `good` | `try` set, not handed over | The power went between the two writes; nothing was tried | `try` is cleared and the update is recorded as interrupted. It is not resumed: the Owner asks again |
| neither `good` nor `try` | anything | GRUB's file was damaged and GRUB fell back to slot A | GRUB's file is rewritten from the copy and the box restarts into `good`. The saved state is not touched from the wrong slot |

- **With no copy to read** (#495): the data volume is not mounted, or
  cannot be written. A version in that state cannot know whether it is being
  tried, and can give no verdict. It reads GRUB's file alone: if that says
  the box starts from the other slot, GRUB started this one to try it and
  has already cleared its `try`, so the box restarts and GRUB starts the
  other. The old version then finds the third line of the table. If GRUB's
  file cannot be read either, or names this slot, the box stays up and its
  health check fails.
- **One repair, not a loop.** The copy counts a repair that was followed by
  another start from the wrong slot. After one, the box stays up where it
  is, and the health check fails and says GRUB's file cannot be written.
- **If the copy itself cannot be read** (it is renamed into place, so this
  means a damaged volume, or a new stick): `good` is taken from GRUB's file
  if that can be read, otherwise it is the running slot; the copy is written
  again, and the health check says so.
- A power cut between the pass and the write of GRUB's file leaves the copy
  saying the new slot is `good` and GRUB starting the old one. That is the
  last row: one repair, one restart, and the box is on the new version.
- *Hardware only:* whether an M920q's firmware lets GRUB save its file at
  all is the first hardware try (`docs/hardware-tries.md`). If it does not,
  GRUB cannot clear `try`, and this section changes (section 10).

### The version list (#382, #456)

A release is withdrawn by taking it off the signed version list. An older
copy of the list is still validly signed and still names that release, so
the list itself says how new it is.

- The list carries **a number that only goes up** and **a date after which
  it is stale**. Both are covered by both signatures (#360).
- **A box refuses a list with a lower number than one it has accepted**,
  however well it is signed. The highest number accepted is kept in the
  saved state, and neither going back (#377) nor restoring saved state lets
  it go down.
- **A list is stale 90 days after it is signed** (Sam, 2026-12-11). A stale
  list is not used to offer an update, and the Updates page and the health
  check say the list is out of date.
- So the list is signed again at least every 90 days, even when there is no
  release. A scheduled workflow does it on the 1st of each month: the same
  versions, the next number, new dates. A failed run shows as a failed run
  (Sam, 2026-12-12).
- **A box whose clock cannot be trusted uses a floor** (Sam, 2026-12-12). It
  never takes the date to be earlier than its running image's build date, or
  than the signing date of the newest list it has accepted, and a list is
  judged stale against that. A clock that is ahead makes a list stale early,
  which is the safe side.
- **A box whose clock is behind refuses a list signed on a day it has not
  reached** (Sam, 2026-12-15; `docs/releases.md`). So a slow clock must be
  noticed and easy to put right: the box sets its clock from a public time
  server (#525: a wrong clock is reported beside the health verdict and not
  in it, or a flat battery would reject every update), and the Updates page says when the clock is the reason and
  lets an Owner set it from their own device (#376).

### An update, step by step

1. The Owner presses the button (#376). The box checks that the version is on
   the signed version list and not withdrawn (#382), and that the list is
   one it accepts (above).
2. The image is downloaded straight onto the idle slot, never held in memory.
3. The slot is read back and checked against the signature (#360). A failure
   stops here; the idle slot is marked empty and the box carries on as it was.
   (Built for an update from a file, which is also checked before the first
   byte is written: `docs/releases.md`, "The signature file".)
4. A copy of the saved state is taken (section 7).
5. `try` is set to the idle slot, on the data volume first and then in GRUB's
   file, and the copy is marked handed over. The box restarts.
6. The new version starts, upgrades the saved state if it needs to, and runs
   the health check (#394), which must end in pass or fail within a set time.
7. **Pass:** `good` becomes the new slot. The update is done.
8. **Fail, a hang, a kernel panic or a power cut before step 7:** the box
   restarts, `try` is already empty, and GRUB starts the old slot. The old
   version puts back the saved state from step 4, records which version was
   tried and why it was rejected, and tells the Owner (#375).

A power cut at any step leaves the box able to start the version it was
running: until step 7 the `good` slot is the old one and nothing has written
to it.

| The cut falls | The next start | Shown by |
|---|---|---|
| while the slot is written | An ordinary start of the old version. Nothing was tried, and the next update writes over the part of an image | `scripts/check-start`, in a virtual machine |
| after the copy says `try`, before GRUB's file does | The update is dropped and recorded as interrupted | `scripts/check-update` |
| while GRUB's file is written | GRUB cannot read it and starts slot A; `pipeosd` rewrites it from the copy, and restarts if slot A is not `good` | `scripts/check-start` (GRUB), `scripts/check-update` (the repair) |
| while the new version starts | The old version starts, and records that the new one did not stay up | `scripts/check-update` |
| after the pass, before GRUB's file says so | One repair, one restart, and the box is on the new version | `scripts/check-update` |

In a virtual machine a power cut is the machine stopped at once: what the
system had not yet sent to the stick is gone. What a real stick leaves
behind when it loses power in the middle of a write is on the hardware list
(section 10).

### What makes step 8 happen

Getting back needs a restart, and three things provide one:

- The kernel restarts the box on a panic.
- The hardware watchdog is started by the start-up image before it looks for
  the disk, and waits three minutes. From then on only `pipeosd` holds it
  off, every few seconds, and only while it answers at its own door (#529). A
  wrong health verdict is not what stops it: that has its own restart.
- The health check has a deadline; missing it is a fail.

One try per update. A version that fails once is not tried again
until the Owner asks.

### Going back by button (#377)

The same switch made on purpose: `try` is set to the other slot, and the
saved-state rule in section 7 decides what is kept. The other slot stays as it
is until the next update overwrites it, so the Owner can go back at any time
before then.

- **Only to a version this box ran and kept.** The other slot can also hold
  nothing, a version that was tried and rejected, or part of an image whose
  write was cut off. None of those is "the previous version", so the box
  goes back only to what the copy calls `previous`, and only while the slot
  still says it holds that version. Otherwise it refuses and says why.
- **It asks first.** `pipeos go-back` says which version the box would
  restart into and names each part of the saved state that would be as it
  was before the update (section 7), and changes nothing.
  `pipeos go-back --yes` does it. The dashboard's button shows the same and
  asks the same.
- Going back is tried once, as an update is: the earlier version stays if
  it passes its health check, and then the version left behind is the one
  to go back to.

## 6. System and saved state

The line: **if it is the same on every box running a version, it is system
and lives in the slot. If it differs from box to box, it is saved state and
lives on the data volume.**

| System (in the slot) | Saved state (data volume, `state/`) | Data (data volume) |
|---|---|---|
| Kernel, packages, pipeOS's code, page files, defaults | The box's name and identity, certificates, accounts and roles, the member list, which services are on, schedules and job definitions, the sealed vault, share settings, network and firewall choices | Files on the share, job results and history, logs, backups in progress |

- Saved state is a fixed list of named parts, each one file or folder with a
  known format. It is not "whatever changed under `/etc`", which is how
  today's archive ended up holding the product's code, agent sign-ins and, on
  one box, session transcripts.
- At start-up one service reads the saved state and writes the running
  system's settings from it. Nothing else may write a setting without going
  through that service, so "saved" has one meaning. This replaces today's
  save command, which can report success having saved nothing (#419).
- A change is saved when it is made. There is no separate "save" step for an
  Owner to forget.
- Saved state moves from the FAT partition, where today's archive lives, to
  the data volume, which can rename a file safely.
- The in-memory working set stays (see `docs/core.md`): logs and other
  constantly rewritten files are kept in memory and written out hourly, to
  spare the stick. Saved state is not part of it; it is written at once.

## 7. Settings versions (#379)

- Each part of the saved state carries a format number. The system knows, for
  each part, which numbers it can read and which it writes.
- **Upgrading.** Before a new version first touches the saved state, the
  whole of it is copied to `state/before-<version>/`. The new version then
  upgrades the parts whose format changed. The copy is kept until the next
  update replaces it.
- **Going back, when the Owner asks** (#377). The old version looks at each
  part. If it can read the part's format, it keeps the part as it is, with
  every change made since. If it cannot, it takes that part from the copy
  made before the upgrade, and the changes made to that part since are lost.
  Before the Owner confirms, the page names each part that would be taken
  from the copy, in plain words: "schedules changed since the update will be
  lost".
- **Back by itself, after a rejected update** (#375, step 8 in section 5).
  The old version puts back the whole copy: every part is as it was before
  the update, and a part that was not there then is taken away. Nothing the
  rejected version wrote is trusted, and what was changed while it was being
  tried is lost; the notice names those parts. The old version knows which
  rule applies from how it was started: a version gone back to on purpose is
  itself being tried, and one that is back because the update did not last
  is not.
- Neither rule may lower the highest version-list number the box has
  accepted (section 5, #456). When that number is built it is kept where
  the copy of the slot words is, outside what is copied and put back.
- **The rule for whoever changes a format:** add, do not alter. A new field
  that an old version ignores does not need a new format number, and then
  going back loses nothing. A new number is for a change an old version would
  misread.
- Data is not versioned this way. A release that changes how data is stored
  has to say so in its notes, and going back across it is refused or warned
  about, per release.

## 8. The installer (#426)

One program, inside every image, so a running box always has the installer
for its own version.

What it does, however it was started:

1. Lists the sticks it could write to, and refuses to go on until one is
   named and confirmed. It never offers an internal drive, and never the stick
   the box is running from.
2. Checks the image against the release key before writing anything.
3. Writes the partition table, the first partition with GRUB, the image into
   slot A, an empty slot B, and an empty data volume.
4. Reads slot A back and checks it again.
5. Sets `good` to `a` and leaves `try` empty.

Built for a running box (`crates/pipeosd/src/installer.rs`; `pipeos sticks`
and `pipeos make-stick`). Three things about how:

- A stick is named by what the kernel calls it and a number that is new each
  time one is plugged in (`sda-17`), so a stick put in another's place is not
  the one that was confirmed. Only USB sticks of 8 GB or more are listed.
- Every image carries the first partition ready made, so the box needs no
  tool for GRUB or FAT. The image itself is copied from the running slot,
  after both its signatures have been checked.
- The partition table is written last. A stick cut off half way has none,
  starts nothing, and is made again.

Three ways to start it:

- **From a bootable installer**, to make the first stick: the release
  includes `pipeos-installer-VERSION.img`, about 300 MB, that anyone can
  write to a stick with an ordinary tool. Started in the machine, it
  installs onto a second stick. No Linux workstation is needed.
  It is the same signed image, on a stick with the first partition and a
  slot a, and no slot b or data volume. Its menu starts the runlevel
  `installer` (`softlevel=installer`), which has no network and asks on the
  screen which stick to make (`crates/pipeos/src/install.rs`).
- **From a running box**: put a blank stick in a spare port and choose "make
  a stick" on the dashboard. In the first release; it is how a spare or a
  replacement stick is made on site.
- **Over the network** (#431): the new machine starts the same image from a
  member, runs the same installer against the blank stick in it, and fetches
  the image from that member. Phase 4.

The installed stick is identical whichever way it was made, and the release
test (#381) checks that by comparing them.

## 9. What running from a stick costs

Stated plainly, because the decision was made knowing some of it and not all:

- **Wear.** Flash sticks tolerate far fewer writes than a drive. A slot is
  rewritten only on an update, a few times a year. The data volume is written
  constantly, which is what the in-memory working set limits. The health
  check should report a stick that has started returning errors (#394).
- **A stick pulled or knocked while running.** The system carries on from
  memory but cannot save anything. The health check has to say so loudly, and
  the box must not report a save or a job result as stored.
- **Speed.** Reading the image from a stick at start-up, and writing a 3 GB
  slot during an update, are slow on USB 2 sticks. The update page needs an
  honest progress display.
- **Size.** The stick is the limit on data. A box that needs more uses the
  share on other storage or the backup drive (#243, #393).
- **One stick is one point of failure.** Both slots are on it. Two slots
  protect against a bad version, not against a dead stick; the protection
  against that is the backup (#243) and a spare stick made from the box.
- **Anyone holding the stick can change it.** Nothing checks the image at
  start-up, because Secure Boot is off, as today. The signature protects the
  download and the install, not a stick someone has taken away and edited.

## 10. Not yet known

Tried in a VM on 2026-12-10 (QEMU with UEFI firmware, Debian's GRUB 2.12,
Alpine 3.24 kernels, a toy system in each slot; the disk attached once as a
plain disk and once as a USB stick):

- [x] GRUB reads the kernel and start-up image out of a squashfs image
      written straight to a partition. It works with xz, gzip and lzo
      compression. **It does not work with zstd or lz4**: GRUB reports an
      unknown filesystem. The image is built with xz.
- [x] Alpine's own start-up image mounts the slot read-only with a memory
      layer on top (`overlaytmpfs=yes`). Two limits were found:
      it cannot find the slot by partition ID, only by device name; and the
      start-up image Alpine publishes for network boot has no USB disk
      driver. The release build therefore makes its own start-up image, with
      the disk driver in it and a small change to find the slot by ID.
      Finding it by device name is not good enough: with two sticks in a
      machine the names are not fixed.
- [x] GRUB reads and saves its settings file on the FAT partition under
      UEFI, on a plain disk and on a USB disk.
- [x] Try once, healthy: the new slot starts, marks itself good, and is the
      slot started from then on.
- [x] Try once, broken on purpose (the system panics): the box restarts by
      itself into the old slot.
- [x] Settings file filled with garbage: GRUB starts slot A.

Tried in a VM on 2026-12-11 with the real image and our own start-up image
(`scripts/check-start`; QEMU loads the kernel, there is no GRUB in it yet):

- [x] A machine starts from a USB stick, from either slot, finding the slot
      by the ID of the disk and never by a name. With a second stick
      attached that carries the same partition names, it starts its own and
      the second is not written.
- [x] Told an ID no disk has, it says so and restarts.
- [x] How large the real image is: 255 MB, from 200 packages and with no
      firmware (#404). The slot size (section 3) is still to be set from it.

Tried the same day with the whole stick (`scripts/make-stick`: Alpine's
GRUB 2.14 as a locked build tool, QEMU with UEFI firmware, the stick
attached by USB):

- [x] GRUB passes the ID of the disk it was loaded from and the slot, and
      the system starts from them. With a second stick attached, the same.
- [x] Try once with the real image: the slot to try is started once, and
      switched on again the box starts the good slot.
- [x] Try once with a version made to fail (its init cannot run, the kernel
      panics): the box restarts by itself into the old slot. The kernel is
      started with `panic=10`.
- [x] Told to try a slot with nothing in it: GRUB says so and restarts into
      the good slot.
- [x] Settings file filled with noise: GRUB starts slot a.

Still to be tried in a VM:

- [ ] How much memory the running system takes compared with today's.
- [ ] The second copy of the settings on the data volume, and the repair
      when the two disagree.
- [x] A hang, as opposed to a panic: the watchdog restarts the box, and a
      version that hangs while it is tried is followed by the old one
      (`scripts/check-start`, #529).
- [ ] The whole of an update, steps 1 to 8, with real images (Milestone A).

To be measured on an M920q (#404; needs Sam's hands; the steps are in
`docs/hardware-tries.md`):

- [ ] That the firmware lets GRUB write to the stick at all.
- [ ] Which watchdog it has, and that a hang restarts it.
- [ ] That a hang before the watchdog starts ends in a restart.
- [ ] That a kernel panic restarts the box.
- [ ] What a power cut leaves behind during a slot write and during a write
      of GRUB's settings.
- [ ] How long start-up and an update take from the sticks actually used, and
      the sizes of those sticks.
- [ ] That the TPM is switched on in each box, and whether it is set to the
      discrete chip or to Intel PTT ("Security Chip" in the firmware
      settings).
- [ ] That a stick-started system can seal a key to the TPM and unseal it
      after a restart, and what happens to the seal when the stick moves to
      another M920q (`docs/core.md`, section 8).
- [ ] The firmware settings to record on each box while it is open: Secure
      Boot on or off, "after power loss" set to power on, whether a "boot
      once" choice exists, and the firmware version.

If the firmware will not let GRUB write to the stick, the fallback is the
firmware's own "start this once" setting, which lives in the machine rather
than on the stick. It is safe against power cuts but does not travel with the
stick.

## 11. From today's code

| Today | Fate |
|---|---|
| `scripts/50-build-image.sh` (one FAT partition from an Alpine ISO's files) | rebuild: the image build and the installer replace it |
| `scripts/40-build-apkovl.sh`, `lbu`, `lbu.list`, `lbu-canonical.sh` | drop: there is no saved-state archive |
| `overlay/etc/local.d/grow.sh` (carves the data volume on first boot) | drop: the installer creates it |
| `pipeos-flash` (overwrites the only boot partition in place) | drop: replaced by the slot write. Its checks on what it may write to are the reference for the installer's |
| `pipeos-selfupdate` (hourly, fetches `releases/latest`) | drop: replaced by the ask-first update and the version list (#376, #382) |
| `scripts/70-flash.sh`, `fleet/flash-box.sh` | drop: the bootable installer replaces them |
| `watchdog` init script | replaced by `image/startup/init` and `crates/pipeosd/src/watchdog.rs` (#529) |
| `pipeos-selfcheck` (always reports success, no time limit) | rebuild as the health verdict (#394) |
| `scripts/60-run-vm.sh`, `61-run-vm-usb.sh` | carry, for the VM tests |

Known defects this design removes rather than fixes: an install that fails
after the write may leave saves unprotected (#415), "rolled back" logged when nothing
was (#406), a box reinstalling daily (#414), a save that saved nothing (#419).
Each still gets a test in the new code, per the plan's rule 5.

## 12. Decided (2026-12-10)

Sam, by answering questions on this draft.

1. **The system is one image** (section 4). Each slot holds one read-only
   image of the whole installed system, built by CI. Installing packages at
   start-up is dropped.
2. **The first stick is made with a bootable installer** (section 8), not a
   workstation script.
3. **"Make a stick" from the dashboard** is in the first release.
4. **One try per update** (section 5).
5. **Shipped sticks are 32 GB.**
6. The in-memory working set stays, rebuilt with #413 fixed (confirmed; see
   `docs/core.md`).

## 13. Decided (2026-12-11)

Sam, by answering questions.

1. **A release is offered to every box at once** (#382). There is one
   version list. Not chosen: listing a release for the lab's boxes first, and
   offering it to a growing share of boxes over days. Testing before
   publishing is #381 and #427.
2. **A box moves to the next version by importing from its old stick**
   (#384). The box starts from the new stick with the old one also plugged
   in (changed the same day: see item 9). The installer reads the old stick
   read-only, converts the saved state and copies the data. The old stick
   is never written, so it is the way back. Not chosen: a backup and
   restore, and converting at the lab before the visit.
3. **Every box gets its own new stick** (#384). At a site with several
   boxes, none is installed over the network during the move.
4. **Add-ons update with the system** (#444, `docs/core.md` section 8). An
   update swaps the add-on bundles with the slot and keeps the previous
   bundles until the next update, so a go-back restores both without a
   download. *Still to design:* where the two sets of bundles sit on the data
   volume and how step 8 of an update puts the old set back.
5. **Updates are built first** of the four parts of the first release.
6. **The M920q is the only supported machine** in the first release (#404).
7. **The installer and the slot switch are Rust**, part of the small
   privileged program (`docs/core.md` section 8). The VM trial in section 10
   used shell and is reference only.
8. **Tool bundles are add-ons** and follow item 4: they update with the
   system and the previous set is kept for a go-back.
9. **During the move the old stick goes in only when the new system asks
   for it** (#455). The box is started from the new stick alone, which
   replaces "with the old one also plugged in" in item 2. With the old stick
   in, the new system still uses only its own partitions (section 3), and
   the old stick is only read.
