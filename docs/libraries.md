# Outside libraries

Every library the core is built from that we did not write. The rule
(`docs/core.md` section 8, issue #436): a short reviewed list, each with a
reason, its source kept in `vendor/` and pinned by `Cargo.lock`, so a build
needs no network.

`scripts/check-libraries` fails if a library is in `Cargo.lock` or `vendor/`
and not in this table, or in this table and not used. Adding a row is a pull
request, and the reason is what gets reviewed.

| Library | Used by | Runs on the box | Why it is allowed |
|---|---|---|---|
| `libc` | `pipeosd`, `pipeos` | yes | To ask the kernel which user opened a connection to the door. The standard library's own call for this is not yet stable. One `unsafe` block, in `crates/pipeosd/src/caller.rs`. And to choose the network card an answer about the box's name goes out on, which the standard library cannot do: one more, in `crates/pipeos/src/announce.rs`. |
| `serde` | `door` | yes | Turns the door's requests and answers into text and back, refusing any field or request that is not on the list. The most widely used library for this in Rust. |
| `serde_core` | `serde` | yes | Part of `serde`, split out by its authors. |
| `serde_derive` | `serde` | no, build only | Writes the conversion code for `serde` at build time. |
| `serde_json` | `door` | yes | The JSON format for `serde`, by the same authors. |
| `itoa` | `serde_json` | yes | Writes whole numbers as text. Required by `serde_json`. |
| `zmij` | `serde_json` | yes | Writes decimal numbers as text. Required by `serde_json`. |
| `memchr` | `serde_json` | yes | Finds a byte in a buffer. Required by `serde_json`. |
| `proc-macro2` | `serde_derive` | no, build only | Required by `serde_derive`. |
| `quote` | `serde_derive` | no, build only | Required by `serde_derive`. |
| `syn` | `serde_derive` | no, build only | Reads Rust source for `serde_derive`. |
| `unicode-ident` | `proc-macro2` | no, build only | Required by `proc-macro2`. |
| `aws-lc-rs` | `crypto` | yes | The cryptography library: signatures (Ed25519, ML-DSA-87) and digests, as a Rust interface to aws-lc. Chosen on #446: no Rust implementation of ML-DSA has had an independent review. Only `crates/crypto` may name it. |
| `aws-lc-sys` | `aws-lc-rs` | yes | aws-lc itself: C and assembly, with the Rust declarations of its functions. **The one C exception** to a core written in Rust (`docs/core.md` section 9). Compiled by the compiler `image/tools.lock` names, not the build machine's. |
| `rustls` | `crypto` | yes | Encrypted connections (TLS 1.3): the dashboard's to a browser, and one box's to another (#359, #361). Written in Rust, so what reads a stranger's bytes first is not C. aws-lc does its cryptography. Only `crates/crypto` may name it. |
| `rustls-webpki` | `rustls` | yes | Reads public keys and checks the signatures made with them in a connection. Required by `rustls`, by the same authors. |
| `rustls-pki-types` | `rustls` | yes | The types for keys and certificates that the two above share, and the reading of PEM files. Required by `rustls`, by the same authors. |
| `untrusted` | `rustls-webpki` | yes | Reads bytes from a stranger without ever going past their end. Required by `rustls-webpki`. |
| `subtle` | `rustls` | yes | Compares secrets in a time that does not depend on what they are. Required by `rustls`. |
| `once_cell` | `rustls` | yes | Works a value out once and keeps it. Required by `rustls`. |
| `zeroize` | `aws-lc-rs` | yes | Wipes a secret from memory when it is no longer needed. Required by `aws-lc-rs`. |
| `cc` | `aws-lc-sys` | no, build only | Runs the C compiler on aws-lc's source. It is told which compiler: the locked one. |
| `cmake` | `aws-lc-sys` | no, build only | Required by `aws-lc-sys`, for its other way of building. Never run: the build sets `AWS_LC_SYS_CMAKE_BUILDER=0`. |
| `dunce` | `aws-lc-sys` | no, build only | Tidies a path on Windows. Required by `aws-lc-sys`; does nothing on Linux. |
| `fs_extra` | `aws-lc-sys` | no, build only | Copies directories. Required by `aws-lc-sys`, for its cmake way of building. |
| `pkg-config` | `aws-lc-sys` | no, build only | Finds a copy of aws-lc installed on the build machine. Required by `aws-lc-sys`; never asked, so the vendored source is what is built. |
| `jobserver` | `cc` | no, build only | Keeps `cc` to the number of compilers at once that cargo allows. |
| `shlex` | `cc` | no, build only | Splits compiler options given as one line of text. Required by `cc`. |
| `find-msvc-tools` | `cc` | no, build only | Finds Microsoft's compiler on Windows. Required by `cc`; does nothing on Linux. |
| `getrandom` | `jobserver` | no, never built | Named by `jobserver` for Windows only. Cargo wants its source present all the same. |
| `cfg-if` | `getrandom` | no, never built | Required by `getrandom`. |
| `r-efi` | `getrandom` | no, never built | Named by `getrandom` for UEFI programs only. |

`libc` is now also required by `cc` and `jobserver`, at build time.

**Not here, on purpose: `ring`,** a second cryptography library that
`rustls-webpki` can use in place of aws-lc. Cargo would want its source, and
that of 14 packages for Windows, though none would be built.
`crates/no-ring` is an empty package in its place, and a build that asked
for `ring` would fail.

## The one module

Every cryptography library is named by `crates/crypto` and by no other part
of the workspace, so all cryptography goes through that one module
(`docs/core.md` section 9, #446). `scripts/check-libraries` holds the list
of them and fails when another crate names one.
