# Releases

How a release is numbered and what it is built from (issue #380). Signing is
#360, the installer is #426, and the list of versions a box reads is #382.

## Version numbers

- A release is numbered by the year and month it is made: `2027.03`. A fix to
  it adds a third number, from 1: `2027.03.1`.
- Each version has one spelling. `2027.3`, `2027.03.0` and `2027.03.01` are
  not version numbers.
- Versions are compared as numbers, never as text and never by commit:
  `2027.03.10` is later than `2027.03.2`. The one implementation is
  `crates/release`, used by both programs. A box is up to date when no listed
  version compares greater than the one it runs.
- A release may also have a name for people. The first is **W27**. The name
  is shown beside the number and is never compared.
- A build that is not a release has no number and calls itself `unreleased`.
  The `version` in `Cargo.toml` stays at `0.0.0`; nothing reads it.

## What a release is built from

- A release is made from a tag, `v2027.03`, and the tag is where the version
  number comes from.
- The tag must be on a commit that is on the release branch, `next`.
- `scripts/build-release TAG OUT` exports the tagged commit into an empty
  directory and builds there, with no network and only `vendor/` for
  libraries. An uncommitted change, an untracked file, or something left by
  an earlier build cannot be in the result, because none of them is in the
  export.
- The programs are told the version as they are built, and the build fails
  if either does not then report it.
- `scripts/check-release` tries all of this on a scratch repository.

## Alpine packages

- `image/packages` is the list people choose. `image/packages.lock` is every
  package that list resolves to (200 today), each with its SHA-256 and the
  address it is fetched from. Both are in the tagged commit. `image/tools`
  and `image/tools.lock` are the same for what the build and its trials run
  on the build machine (`mksquashfs`, `sfdisk`, GRUB, `mkfs.vfat`, `mtools`,
  `mke2fs`, and the C compiler: `gcc`, `binutils` and Alpine's C headers).
- `scripts/lock-packages` writes the lock. It reads Alpine's index, checks
  the index and then every package against Alpine's public keys in
  `image/keys`, and takes each checksum. A person runs it; the change to the
  lock is reviewed with the change to the list.
- A build downloads what the lock names and nothing else
  (`scripts/fetch-packages`). A package whose checksum differs is deleted
  and the build stops before anything is built.
- The package tool used to resolve the list is itself pinned by checksum, in
  `image/apk-tools`.
- Packages are not kept in the repository. The cost: Alpine removes a
  version from its mirrors when it publishes a newer one, so an old lock can
  stop downloading. The fix is to run `scripts/lock-packages` and review what
  changed.
- Firmware: the kernel package would bring all 112 of Alpine's firmware
  packages. The list takes none until the start-up image is tried on an
  M920q (#404).

## The system image

- The image is `pipeos-<version>.squashfs`: the locked packages installed
  into an empty root, the two programs, and a file with the version
  (`/etc/pipeos-release`). 221 MB today, from 200 packages.
- Packages are installed with their real owners and modes, which needs
  root. `scripts/build-release` runs that one step
  (`scripts/assemble-image`) as root in a user namespace when `newuidmap` is
  installed, and through `sudo` otherwise. It reads no network.
- It is packed with xz, because GRUB cannot read zstd or lz4
  (`docs/boot-and-update.md` section 10), by a `mksquashfs` that is itself a
  locked Alpine package (`image/tools.lock`), not the build machine's.
- The one library of the programs that is C, aws-lc (`docs/core.md`
  section 9), is compiled by a `gcc` that is a locked Alpine package too,
  with Alpine's C library and headers, set out by `scripts/c-compiler`. The
  build machine's compiler is not used for anything that reaches a box, and
  a build for a box stops if it is not given the locked one. The library is
  built by its own steps (`AWS_LC_SYS_CMAKE_BUILDER=0`), never by a `cmake`
  the machine happens to have.
- **Building the same tag twice gives the same file, byte for byte.** Every
  file carries the tagged commit's time, the programs do not record where
  they were built (the C library's build strips the place from its own
  files), and two files that differ between runs are left out: the
  package tool's log, and Alpine's own start-up image. Ours is written by
  our own archive writer (`pipeos-cpio`, in `crates/release`), which sorts
  the entries and gives each the same owner and time.
- Every file in the image is accounted for: it belongs to a locked package,
  or is one of ours, or is a link, or is on the short list in
  `image/generated` of files that package scripts write.
- `scripts/check-image` builds the real image and checks all of this. The
  packages are kept in `~/.cache/pipeos/packages` between runs, and on
  GitHub in the workflow's cache; each use compares the checksum again.

## The start-up image

The image holds what a box runs first, `boot/initramfs-pipeos`, beside the
kernel. Alpine's own is left out: it cannot find a slot by an ID and has no
USB disk driver (`docs/boot-and-update.md` section 10).

- It is three things: the first program, `image/startup/init`, which is
  shell; the image's own busybox, with its loader, to run it; and the
  drivers `image/startup/modules` names, with the ones they need: USB,
  squashfs, the memory layer, and the disks a virtual machine has. 2.5 MB.
  It is not compressed, because the image around it is.
- The boot loader passes two words on the kernel command line:
  `pipeos.disk=`, the unique ID of partition 1 of the disk it started from
  (the partition's GPT PARTUUID), and `pipeos.slot=a` or `b`.
- The first program loads the drivers, waits up to 30 seconds for a
  partition with that ID to appear, and takes partition 2 (slot a) or 3
  (slot b) **of the same disk**. It never looks at a partition's name or
  label, so a second stick with the same names is not used (#455).
- It mounts the slot read-only, puts a memory layer of at most 512 MB over
  it (the working set has its own 128 MB, #520), prints one
  line (`pipeos-startup: disk <ID> slot a (/dev/sda2) version 2027.03`), and
  hands over to the system's `/sbin/init`.
- If anything fails it says why in one line, waits five seconds and
  restarts the machine. A restart is what sends a box that was trying a new
  slot back to the old one (#375).
- `scripts/try-in-vm IMAGE LOG` starts an image this way in QEMU: a disk
  with the four partitions, attached as a USB stick, the kernel and start-up
  image taken out of the image and loaded by QEMU, which passes the command
  line. This is the quick way to try a start-up image alone.
- `scripts/check-start` starts the image the run built, with a second stick
  attached that carries the same partition names and a system claiming
  another version (the box starts its own, and the second stick's checksum
  is unchanged), and told the ID of a disk that is not there (it says so
  and restarts).

## What the system starts

The system's `/sbin/init` is Alpine's, and it runs OpenRC. Alpine's packages
bring many services and start none of them.

- `image/services` is the list of what starts: a runlevel and a service's
  name on each line. The build makes the links, and `scripts/check-image`
  fails if the image starts anything else.
- `image/system/` holds the system's own files, each where it lies in the
  image. Today that is one service.
- Devices first: `devfs` and `mdev`.
- **`pipeos-data` mounts the data volume at `/data`**: partition 4 of the
  disk whose partition 1 has the ID in `pipeos.disk=`, the same way the
  start-up image found the slot. It never looks at a name or a label (#455).
  It prints one line (`pipeos-data: disk <ID> partition 4 (/dev/sda4)
  mounted at /data`), or `pipeos-data: not mounted:` and why.
- **`pipeosd` is started** for the one user it answers, `pipeos`, whom the
  build makes: number 800 on every box, no password, no shell. Root asking
  through the door is refused like anyone else.
- `scripts/check-start` starts the image and asks, inside it, which device
  is mounted at `/data` and which disk that device is on.

## From a tag to a signed file

Decided on 2026-12-11 (#454), built for #360:
`.github/workflows/release-next.yml`.

1. A tag, `v2027.03`, is pushed on a commit that is on `next`.
2. The release workflow starts from that tag on one of GitHub's hosted
   builders. Nothing else starts it.
3. It runs `scripts/build-release` on the tag, which gives the system image.
4. It signs the image twice: once with the Ed25519 release key and once with
   the ML-DSA-87 release key. Both keys are repository secrets, and only
   this step is given them (`scripts/sign-release`).
5. It checks both signatures against the public keys the image carries, and
   stops if either fails.
6. It publishes the image and its two signatures as a pre-release that is
   never marked latest (`scripts/check-release-channel`).

- The version list (#456) and add-on bundles (#444) will be signed the same
  way. The format of a signature, with its algorithm identifier,
  is in "The signature file" below.
- Who can therefore ship: anyone who can push a workflow to the repository
  or change its secrets can sign a release. Access to the repository is as
  sensitive as the keys (`docs/core.md` section 9).
- A box installs nothing for which either signature fails (#360), and
  nothing its Owner has not asked for (#376).

## The release keys

Built for #360. The keys were made once, on 2026-12-15, on Sam's machine.

- There are two, one Ed25519 and one ML-DSA-87. Each is a secret of 32
  bytes, from which the whole key is worked out, and a public key.
- **The public keys are files in the image**,
  `/etc/pipeos/release-keys/ed25519` and `/etc/pipeos/release-keys/ml-dsa-87`,
  in hexadecimal. In the repository they are under `image/system`, so they
  are in the tagged commit like every other file of the image, and
  `scripts/assemble-image` makes no image without both.
- `scripts/make-release-keys` makes them: the public keys into the
  repository, the secrets into a directory outside it, to be put into the
  repository's secrets as `PIPEOS_RELEASE_KEY_ED25519` and
  `PIPEOS_RELEASE_KEY_ML_DSA_87`. It refuses when the repository already
  has keys: a box trusts the keys its image carries and no others, so new
  ones in their place would lock it out of every later release (#506).
- `pipeos-sign`, built with the release and not put in the image, signs a
  file with the two secrets (`sign`) and checks one against a directory of
  public keys by a box's own rules (`check`). Those are steps 4 and 5
  above.
- **A trial build carries other keys**, `image/trial-keys`, whose secrets
  are in the repository so that a check can sign what it gives a trial box.
  `scripts/build-trial` puts them in place of the real ones. A release
  cannot carry them by mistake: step 5 checks the real signature against
  the keys in the image, and stops.

## The signature file

Set here for #360. One format for everything that is signed: the image, the
version list (#382) and add-on bundles.

A signed file `F` has a signature file `F.sig` beside it: one line of JSON.

```
{"format":1,"purpose":"image","size":231078912,"sha512":"…",
 "signatures":[{"algorithm":"ed25519","key":"…","signature":"…"},
               {"algorithm":"ml-dsa-87","key":"…","signature":"…"}]}
```

- `format` is this format's number, 1.
- `purpose` says what kind of file was signed: `image`, `version-list`,
  `add-on` or `installer`. A signature made for one kind does not pass for another.
- `size` and `sha512` are the signed file's length in bytes and its SHA-512,
  in hexadecimal. The length is what lets a slot hold the image with its
  signature file straight after it (`docs/boot-and-update.md` section 4):
  the reader knows where one ends.
- Each entry of `signatures` names its `algorithm`, the `key` it was made
  with (the first 16 hexadecimal digits of the SHA-256 of the public key),
  and the `signature`, in hexadecimal.

**This is the one signed format.** The image, the version list and an
add-on bundle are each signed by a signature file beside them and carry no
signature of their own, so "every signed format carries an algorithm
identifier beside its format number" (#360, #446) is this file's `format`
and each entry's `algorithm`. An entry that does not name its algorithm is
refused, as is a file that does not give its format.

**What is signed** is not the file but these four lines of text, each ending
in a newline, with the values from the signature file:

```
pipeos signature 1
image
231078912
<sha512>
```

Both algorithms sign the same lines. Signing the lines and not the file
means a 220 MB image is read once, and that the purpose and the length are
covered by both signatures.

**A box accepts a signature file only if all of this holds**, and otherwise
installs nothing and says which line failed:

1. `format` is a number it knows, and `purpose` is the one it expects.
2. There are exactly two signatures, one `ed25519` and one `ml-dsa-87`.
   A third, a missing one, or an algorithm it does not know is a refusal:
   a file cannot offer a weaker choice.
3. The file's length and SHA-512 are the ones written.
4. **Both** signatures verify, each against a public key the running image
   carries for that algorithm.

- `key` is a hint for people and for telling which key to try when a key
  is being replaced. It is never what makes a signature trusted.
- A new algorithm is a new `algorithm` name and, with it, a new `format`
  number, shipped by an ordinary update: the old version checks the update
  that brings the new rule (`docs/core.md` section 9).
- Hexadecimal, so that reading the file needs no library of its own. An
  ML-DSA-87 signature is 4627 bytes; the file is about 10 kB.

## The stick

`scripts/make-stick IMAGE STICK` makes a whole stick as a file: the four
partitions of `docs/boot-and-update.md` section 3, GRUB on the first, and
the image in a slot, and an empty ext4 data volume on the fourth. It needs
no root, and uses only tools the build locked
(`sfdisk`, `mkfs.vfat`, `mtools`, GRUB, `mke2fs`).

- GRUB is one file, `EFI/BOOT/BOOTX64.EFI`, made by `grub-mkimage` with the
  parts it needs to read the stick, a slot and its settings. Its menu is
  `image/grub/grub.cfg`; its settings file is `EFI/pipeos/grubenv`.
- The settings file holds two words. `good` is the slot that last started
  and was found healthy. `try` is a slot to start once. GRUB starts `try`
  if it is set, and clears it before starting, so the next start is from
  `good` whatever happens. A file it cannot read means slot a.
- GRUB reads the kernel and start-up image out of the slot, and passes
  `pipeos.disk=` (from `probe --part-uuid` on its own partition),
  `pipeos.slot=` and `panic=10`, so a kernel panic restarts the box.
- If the slot cannot be started GRUB says so, waits five seconds and
  restarts.
- `scripts/try-in-vm --stick STICK LOG` starts such a stick under UEFI
  firmware, as a box does. `scripts/check-start` does so for: a settings file
  of noise; a box updated from a file, which is on the new slot after; and
  a box updated to a version made to panic, which ends on the old slot by
  itself.
- The stick is not a release file. The bootable installer is (#426):
  `scripts/sign-release` makes `pipeos-installer-VERSION.img` from the signed
  image, with `make-stick --installer`, and signs it with the purpose
  `installer`. No box takes that one; the signature and the SHA-256 in the
  release's notes are for whoever downloads it. The same image and signature
  file give the same installer.

## The version list

Which releases a box may be offered (`docs/boot-and-update.md` section 5,
#382, #456). One JSON object, read by `crates/release/src/list.rs`:

```
{"format":1,"number":12,"signed":"2027-03-02","stale-after":"2027-05-31",
 "versions":[{"version":"2027.03","size":231078912,"sha512":"…"}]}
```

- `number` only goes up. A box refuses a list with a lower number than one
  it has accepted; the same number again is the same list.
- `signed` and `stale-after` are days (UTC). The list is good through
  `stale-after` and not the day after. A list signed on a day the box's
  clock says has not come is refused too: that clock is behind, and by it
  no list could be judged stale.
- `versions` names each release once, oldest first, with its image's
  length and SHA-512. A version that is not there has been withdrawn. A
  list with none is a list.
- An unknown format number or field, a day that does not exist, or a
  version that is not one, and the whole list is not read.

Whether the list is genuine is the signature's business, checked first.

A box keeps the newest list it has accepted, with its number, beside the
saved state and not in it (`crates/pipeosd/src/offers.rs`): going back to an
earlier version does not take it back. `pipeos updates LIST` gives the box a
list, and `pipeos updates` says whether there is a newer version.

**Where it is.** On the branch `version-list`, as the files `version-list` and
`version-list.sig`. Each list is a commit, so every one there has been can be
seen. A box fetches the two files once a day (`pipeos look --daily`, with the
image's `curl`) and installs nothing.

**How it is made.** `.github/workflows/version-list.yml` signs the next one
with `scripts/next-version-list`: on the 1st of each month with the same
versions, or by hand with one added or withdrawn. A release is not offered to
any box until it is added. GitHub starts such workflows only from the default
branch, which is `next`.

## What is kept for each release

Decided by Sam on 2026-12-15 (#501); not built yet.

- **The locked Alpine packages**, so that an old tag still builds after
  Alpine has removed them. `scripts/fetch-packages` falls back to our copies.
- **The sources of the packages in the image**, because whoever hands out a
  GPL program has to be able to supply its source for years after.

Both are files on the release itself, which is a pre-release on GitHub. A
release that lacks the source of a package in its image is not published.

## At each release

Looked at by a person before a release is published, with the outcome
written in the release's notes (#381):

- The choice of cryptography library: whether a Rust implementation of
  ML-KEM and ML-DSA has had an independent review since (`docs/core.md`
  section 9).
- The owner manual, read against the product, so that it describes nothing
  that is gone (#422).

## Not yet

- Marking a slot good: that is the running system's, after its health check
  (#375, #437). Today nothing changes `good`.
- That an M920q starts from this stick, and that its firmware lets GRUB
  save its settings (#404).
- Firmware for the M920q (#404).
- The release workflow on GitHub's builders. When it exists it publishes a
  pre-release that is never marked latest (`CLAUDE.md`,
  `scripts/check-release-channel`).
- The release workflow's signing (#360, #454), as "From a tag to a signed
  file" above describes it. What a box does with a signature is built:
  `pipeos update FILE` takes `FILE.sig` beside the image, refuses the image
  by the four rules above before it writes anything, writes the signature
  file into the slot straight after the image, and reads both back from
  the stick and checks them again (`scripts/check-update`).
- The installer as a release file (#426).
