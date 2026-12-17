//! Makes release keys, signs a release file, and checks one: the release's
//! side of `release::signature` (`docs/releases.md`, "The signature file").
//! Used by the release build and the checks, not installed on a box.
//!
//! `pipeos-sign keys DIRECTORY`: makes a new pair of keys, one for each
//! algorithm, in a new DIRECTORY: the public keys in files named as the
//! algorithms are, and each secret in `<algorithm>.seed`. All hexadecimal.
//!
//! `pipeos-sign sign PURPOSE FILE`: writes `FILE.sig`. The two secrets are
//! read from the environment, `PIPEOS_RELEASE_KEY_ED25519` and
//! `PIPEOS_RELEASE_KEY_ML_DSA_87`, as `keys` wrote them: never from the
//! command line, which other users of the machine can read.
//!
//! `pipeos-sign check PURPOSE FILE KEYS`: whether `FILE.sig` makes FILE one
//! that both public keys in the directory KEYS signed, by the rules a box
//! applies.
//!
//! `pipeos-sign next-list OUT [add VERSION IMAGE | withdraw VERSION] [from
//! LIST]`: writes the version list that follows LIST, or the first one.
//! Used by `scripts/next-version-list`, which checks and signs.
//!
//! PURPOSE is `image`, `version-list`, `add-on` or `installer`.

use std::fs::{self, File};
use std::io::Write as _;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use crypto::{Algorithm, SigningKey};
use release::Version;
use release::list::{Entry, VersionList};
use release::signature::{self, Keys, Purpose, SignatureFile};

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
    let done = match arguments.as_slice() {
        ["keys", directory] => keys(Path::new(directory)),
        ["sign", purpose, file] => purpose_named(purpose).and_then(|purpose| sign(purpose, Path::new(file))),
        ["check", purpose, file, keys] => {
            purpose_named(purpose).and_then(|purpose| check(purpose, Path::new(file), Path::new(keys)))
        }
        ["next-list", out, change @ .., "from", list] => next_list(Path::new(out), change, Some(Path::new(list))),
        ["next-list", out, change @ ..] => next_list(Path::new(out), change, None),
        _ => {
            eprintln!(
                "usage: pipeos-sign keys DIRECTORY | sign PURPOSE FILE | check PURPOSE FILE KEYS | next-list OUT [add VERSION IMAGE | withdraw VERSION] [from LIST]"
            );
            return ExitCode::from(2);
        }
    };
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("pipeos-sign: {why}");
            ExitCode::FAILURE
        }
    }
}

fn next_list(out: &Path, change: &[&str], from: Option<&Path>) -> Result<(), String> {
    let previous = match from {
        Some(from) => {
            let bytes = fs::read(from).map_err(|e| format!("{}: {e}", from.display()))?;
            Some(VersionList::parse(&bytes).map_err(|e| e.to_string())?)
        }
        None => None,
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| e.to_string())?;
    let mut list = VersionList::following(previous.as_ref(), now.as_secs());
    let version = |text: &str| text.parse::<Version>().map_err(|e| e.to_string());
    match change {
        [] => {}
        ["add", name, image] => {
            let (size, sha512) = measured(Path::new(image))?;
            list.add(Entry {
                version: version(name)?,
                size,
                sha512: signature::hex(&sha512),
            })?;
        }
        ["withdraw", name] => list.withdraw(version(name)?)?,
        _ => return Err("the change is add VERSION IMAGE, or withdraw VERSION".into()),
    }
    fs::write(out, list.write()?).map_err(|e| format!("{}: {e}", out.display()))
}

fn purpose_named(name: &str) -> Result<Purpose, String> {
    [Purpose::Image, Purpose::VersionList, Purpose::AddOn, Purpose::Installer]
        .into_iter()
        .find(|purpose| purpose.name() == name)
        .ok_or_else(|| format!("'{name}' is not a purpose (image, version-list, add-on or installer)"))
}

/// The name of the signature file beside `file`.
fn beside(file: &Path) -> PathBuf {
    let mut name = file.as_os_str().to_owned();
    name.push(".sig");
    name.into()
}

fn measured(file: &Path) -> Result<(u64, [u8; 64]), String> {
    File::open(file)
        .and_then(signature::measure)
        .map_err(|e| format!("{}: {e}", file.display()))
}

fn keys(directory: &Path) -> Result<(), String> {
    // a new directory only: a key written over is a key lost
    fs::create_dir(directory).map_err(|e| format!("{}: {e}", directory.display()))?;
    for algorithm in Algorithm::BOTH {
        let seed = SigningKey::new_seed().map_err(|e| e.to_string())?;
        let key = SigningKey::from_seed(algorithm, &seed).map_err(|e| e.to_string())?;
        let write = |name: String, mode: u32, bytes: &[u8]| {
            let path = directory.join(name);
            fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(mode)
                .open(&path)
                .and_then(|mut file| writeln!(file, "{}", signature::hex(bytes)))
                .map_err(|e| format!("{}: {e}", path.display()))
        };
        write(format!("{algorithm}.seed"), 0o600, &seed)?;
        write(algorithm.name().into(), 0o644, &key.public_key())?;
    }
    Ok(())
}

fn sign(purpose: Purpose, file: &Path) -> Result<(), String> {
    let key = |algorithm: Algorithm, variable: &str| {
        let seed = std::env::var(variable).map_err(|_| format!("{variable} is not set"))?;
        let seed = signature::from_hex(seed.trim())
            .and_then(|seed| <[u8; crypto::SEED_LEN]>::try_from(seed).ok())
            .ok_or_else(|| format!("{variable} is not a seed: 64 hexadecimal digits"))?;
        SigningKey::from_seed(algorithm, &seed).map_err(|e| e.to_string())
    };
    let keys = [
        key(Algorithm::Ed25519, "PIPEOS_RELEASE_KEY_ED25519")?,
        key(Algorithm::MlDsa87, "PIPEOS_RELEASE_KEY_ML_DSA_87")?,
    ];
    let (size, sha512) = measured(file)?;
    let line = signature::write(purpose, size, &sha512, &keys)?;
    let to = beside(file);
    fs::write(&to, line).map_err(|e| format!("{}: {e}", to.display()))
}

fn check(purpose: Purpose, file: &Path, keys: &Path) -> Result<(), String> {
    let keys = Keys::read(keys).map_err(|e| e.to_string())?;
    let from = beside(file);
    let bytes = fs::read(&from).map_err(|e| format!("{}: {e}", from.display()))?;
    let read = SignatureFile::parse(&bytes, purpose).map_err(|e| format!("{}: {e}", from.display()))?;
    let (size, sha512) = measured(file)?;
    read.check(&keys, size, &sha512)
        .map_err(|e| format!("{}: {e}", file.display()))
}
