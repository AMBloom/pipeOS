# pipeOS W27

pipeOS is a small office server that runs from a USB stick. The site,
<https://pipe.online/pipeos>, says what it does and how to get it.

This branch (`next`) is where the next version of pipeOS is built. It is named
W27, for the Winter 2027 release. It started
empty on 2026-12-10. Parts of the current version are brought in one at a time,
each reviewed as new code, when the issue that needs them is worked.

The current version lives on `main` and is frozen. Boxes in use today run it and
update from that branch's releases.

## Rules for this branch

- **Nothing here may reach a box running the current version.** Do not merge
  `next` into `main`. Do not publish a GitHub release marked "latest" from this
  branch: current boxes install whatever "latest" is. Test builds are CI
  artifacts or pre-releases.
- Changes arrive by pull request into `next`, one issue at a time.
- Each issue's "Done when" lines are written as tests under `scripts/` and run
  by CI on every pull request.

## Where things are

- `docs/` holds the designs. Start with `docs/core.md` (what is in the core)
  and `docs/cluster.md` (what a cluster is).
- `crates/` holds the code, one Rust workspace. `pipeos` is the unprivileged
  program and the command people type. `pipeosd` is the small privileged one.
  `door` is the fixed list of things the first may ask of the second.
  `cluster` is the rules that several boxes keep together by.
  `crypto` is all the cryptography, and the only crate that may name a
  cryptography library.
- `vendor/` holds the source of every outside library, and
  `docs/libraries.md` says why each is allowed. A build fetches no library.
- `scripts/check-*` are the tests CI runs; `sh scripts/ci.sh` runs the ones
  a change can reach, and `sh scripts/ci.sh --all` every one.
- `scripts/try-cluster` starts four boxes in virtual machines and takes them
  from switched off to a measurement they do together. With `--look` it opens
  Firefox on their network instead, to go through it by hand.
- The work is tracked in this repository's issues: start with the ones
  labelled `epic`, which list the rest.

## Licence

Apache-2.0 for now, as on `main`. The next version is intended to be released
under AGPL-3.0 once the legal questions in issue #421 are answered; the change
will be a single commit to `LICENSE` and `NOTICE`.
