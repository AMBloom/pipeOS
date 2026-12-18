//! Encrypted domain-bound secrets vault (#439, #571).
//!
//! Secrets are encrypted at rest under `data/vault/master.key` using
//! AES-256-GCM (`crates/crypto::aead`), with each secret's name, bound host,
//! and header bound into the AEAD authenticated additional data. Job
//! processes never see raw secret values; only `pipeosd`'s egress gateway may
//! resolve a secret for its bound host.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::net::Ipv4Addr;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::sync::{Mutex, PoisonError};

use crypto::SecretBytes;
use crypto::aead::{self, KEY_LEN, NONCE_LEN};
use crypto::password::{hex, unhex};
use door::SecretInfo;
use serde::{Deserialize, Serialize};

use crate::state;

/// Maximum number of secrets kept in one box's vault.
const MOST_SECRETS: usize = 50;

/// Maximum length of one secret value, in bytes.
const LONGEST_SECRET: usize = 8 * 1024;

static ONE: Mutex<()> = Mutex::new(());

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredVault {
    format: u32,
    secrets: Vec<StoredSecret>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredSecret {
    name: String,
    host: String,
    header: String,
    bearer: bool,
    algorithm: String,
    nonce: String,
    sealed: String,
}

/// A decrypted secret ready for header injection into its bound upstream host.
pub struct ResolvedSecret {
    /// Target HTTP header name.
    pub header: String,
    /// Whether to prepend `Bearer `.
    pub bearer: bool,
    /// Decrypted secret bytes, wiped on drop.
    pub value: SecretBytes,
}

/// Validates and normalizes an allowed destination host pattern.
///
/// Rejects IP literals unless `allow_lan` is true and the IP is RFC1918,
/// rejects `.local` and single-label hostnames unless `allow_lan` is true,
/// and allows at most a single-label leading wildcard (`*.example.com`).
pub fn check_host(host: &str, allow_lan: bool) -> Result<String, String> {
    let host = host.trim().to_ascii_lowercase();
    if host.is_empty() || host.len() > 253 {
        return Err("each site needs a name of 1 to 253 characters".into());
    }
    if host.bytes().any(|b| b.is_ascii_control() || b.is_ascii_whitespace()) || host.contains([':', '/', '@', '?', '#'])
    {
        return Err(format!(
            "'{host}' is not a site name (leave off https://, ports and paths)"
        ));
    }
    if let Ok(ip) = host.parse::<Ipv4Addr>() {
        if !allow_lan {
            return Err(format!(
                "'{host}': use a site's name, or turn on Allow local network for an office address"
            ));
        }
        if !is_rfc1918(ip) {
            return Err(format!(
                "'{host}': only local-network addresses (10/8, 172.16/12, 192.168/16) are allowed by IP"
            ));
        }
        return Ok(host);
    }
    let (wildcard, rest) = match host.strip_prefix("*.") {
        Some(rest) => (true, rest),
        None => (false, host.as_str()),
    };
    if rest.contains('*') {
        return Err(format!("'{host}': '*' may appear only at the beginning as '*.'"));
    }
    let labels: Vec<&str> = rest.split('.').collect();
    if labels.iter().any(|label| !is_dns_label(label)) {
        return Err(format!("'{host}' is not a valid site name"));
    }
    if wildcard && labels.len() < 2 {
        return Err(format!(
            "'{host}': a wildcard must name at least two parts, such as '*.example.com'"
        ));
    }
    let is_local = rest == "localhost"
        || rest.ends_with(".localhost")
        || rest == "local"
        || rest.ends_with(".local")
        || labels.len() == 1;
    if rest == "localhost" || rest.ends_with(".localhost") || rest == "box.invalid" {
        return Err(format!("'{host}' cannot be allowed"));
    }
    if is_local && !allow_lan {
        return Err(format!(
            "'{host}' is a local-network name: turn on Allow local network first"
        ));
    }
    if !is_local && labels.last().is_some_and(|tld| tld.bytes().all(|b| b.is_ascii_digit())) {
        return Err(format!("'{host}' is not a valid site name"));
    }
    Ok(host)
}

/// Whether `host` requires `allow_lan` to be enabled on a job.
#[must_use]
pub fn host_requires_lan(host: &str) -> bool {
    let host = host.trim().to_ascii_lowercase();
    if host.parse::<Ipv4Addr>().is_ok() {
        return true;
    }
    let rest = host.strip_prefix("*.").unwrap_or(&host);
    rest == "local" || rest.ends_with(".local") || !rest.contains('.')
}

/// Whether `ip` is an RFC1918 private IPv4 address.
#[must_use]
pub fn is_rfc1918(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    o[0] == 10 || (o[0] == 172 && (16..=31).contains(&o[1])) || (o[0] == 192 && o[1] == 168)
}

/// Whether `target_host` satisfies the allowlist `pattern`.
#[must_use]
pub fn host_matches(pattern: &str, target_host: &str) -> bool {
    let pattern = pattern.to_ascii_lowercase();
    let target = target_host.to_ascii_lowercase();
    if pattern == target {
        return true;
    }
    if let Some(suffix) = pattern.strip_prefix('*') {
        // suffix starts with '.'
        if let Some(prefix) = target.strip_suffix(suffix) {
            return !prefix.is_empty() && !prefix.contains('.');
        }
    }
    false
}

fn is_dns_label(label: &str) -> bool {
    (1..=63).contains(&label.len())
        && label
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !label.starts_with('-')
        && !label.ends_with('-')
}

/// Validates an HTTP header name for secret injection.
pub fn check_header(header: &str) -> Result<String, String> {
    let header = header.trim();
    if !(1..=64).contains(&header.len()) {
        return Err("a header name must be 1 to 64 characters".into());
    }
    if !header
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(format!("'{header}' is not a valid HTTP header name"));
    }
    let lower = header.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "host" | "content-length" | "transfer-encoding" | "connection" | "proxy-authorization" | "proxy-connection"
    ) || lower.starts_with("x-pipeos-")
    {
        return Err(format!("the header '{header}' cannot be used for a secret"));
    }
    Ok(header.to_string())
}

fn aad_for(name: &str, host: &str, header: &str, bearer: bool) -> Vec<u8> {
    format!("{name}\0{host}\0{header}\0{bearer}").into_bytes()
}

fn vault_dir(data: &Path) -> std::path::PathBuf {
    data.join("vault")
}

fn load_or_create_key(vault: &Path) -> Result<[u8; KEY_LEN], String> {
    fs::create_dir_all(vault).map_err(|e| format!("the vault cannot be opened: {e}"))?;
    fs::set_permissions(vault, fs::Permissions::from_mode(0o700))
        .map_err(|e| format!("the vault cannot be closed to others: {e}"))?;
    let path = vault.join("master.key");
    if path.exists() {
        let text = fs::read_to_string(&path).map_err(|e| format!("the vault key cannot be read: {e}"))?;
        let bytes = unhex(text.trim()).ok_or_else(|| "the vault key is damaged".to_string())?;
        return bytes
            .try_into()
            .map_err(|_| "the vault key is the wrong length".to_string());
    }
    let key = aead::new_key().map_err(|e| e.to_string())?;
    write_secret_file(vault, "master.key", &format!("{}\n", hex(&key)))
        .map_err(|e| format!("the vault key could not be saved: {e}"))?;
    Ok(key)
}

fn read_vault(vault: &Path) -> Result<StoredVault, String> {
    let path = vault.join("secrets.json");
    match fs::read(&path) {
        Ok(bytes) => {
            let parsed: StoredVault =
                serde_json::from_slice(&bytes).map_err(|e| format!("the saved secrets are damaged: {e}"))?;
            if parsed.format != 1 {
                return Err(format!("the saved secrets use unknown format {}", parsed.format));
            }
            Ok(parsed)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(StoredVault {
            format: 1,
            secrets: Vec::new(),
        }),
        Err(e) => Err(format!("the saved secrets cannot be read: {e}")),
    }
}

fn write_secret_file(dir: &Path, name: &str, text: &str) -> io::Result<()> {
    let beside = dir.join(format!("{name}.new"));
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&beside)?;
    file.set_permissions(fs::Permissions::from_mode(0o600))?;
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    fs::rename(&beside, dir.join(name))?;
    File::open(dir)?.sync_all()
}

/// Saves or replaces a domain-bound secret in the vault.
pub fn set(data: &Path, name: &str, host: &str, header: &str, bearer: bool, value: &str) -> Result<(), String> {
    if !state::is_a_box_name(name) {
        return Err("a secret's name is 1 to 63 of a to z, 0 to 9 and -, and does not begin or end with -".into());
    }
    if value.is_empty() || value.len() > LONGEST_SECRET {
        return Err(format!("a secret must be 1 to {LONGEST_SECRET} bytes"));
    }
    if value.contains(['\r', '\n', '\0']) {
        return Err("a secret cannot contain line breaks or null bytes".into());
    }
    let host = check_host(host, true)?;
    let header = check_header(header)?;
    let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
    let vault = vault_dir(data);
    let key = load_or_create_key(&vault)?;
    let mut stored = read_vault(&vault)?;
    if !stored.secrets.iter().any(|s| s.name == name) && stored.secrets.len() >= MOST_SECRETS {
        return Err(format!("a box keeps at most {MOST_SECRETS} secrets"));
    }
    let aad = aad_for(name, &host, &header, bearer);
    let (nonce, sealed) = aead::seal(&key, &aad, value.as_bytes()).map_err(|e| e.to_string())?;
    let entry = StoredSecret {
        name: name.into(),
        host,
        header,
        bearer,
        algorithm: aead::ALGORITHM.into(),
        nonce: hex(&nonce),
        sealed: hex(&sealed),
    };
    if let Some(existing) = stored.secrets.iter_mut().find(|s| s.name == name) {
        *existing = entry;
    } else {
        stored.secrets.push(entry);
        stored.secrets.sort_by(|a, b| a.name.cmp(&b.name));
    }
    let json = serde_json::to_string_pretty(&stored).map_err(|e| e.to_string())?;
    write_secret_file(&vault, "secrets.json", &(json + "\n"))
        .map_err(|e| format!("the secret {name} could not be saved: {e}"))
}

/// Removes a secret from the vault.
pub fn remove(data: &Path, name: &str) -> Result<(), String> {
    if !state::is_a_box_name(name) {
        return Err("that is not a secret name".into());
    }
    let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
    let vault = vault_dir(data);
    let mut stored = read_vault(&vault)?;
    let before = stored.secrets.len();
    stored.secrets.retain(|s| s.name != name);
    if stored.secrets.len() == before {
        return Err(format!("there is no secret {name}"));
    }
    let json = serde_json::to_string_pretty(&stored).map_err(|e| e.to_string())?;
    write_secret_file(&vault, "secrets.json", &(json + "\n"))
        .map_err(|e| format!("the secret {name} could not be removed: {e}"))
}

/// Lists all saved secrets without revealing their values.
pub fn list(data: &Path) -> Result<Vec<SecretInfo>, String> {
    let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
    let vault = vault_dir(data);
    if !vault.join("secrets.json").exists() {
        return Ok(Vec::new());
    }
    let stored = read_vault(&vault)?;
    Ok(stored
        .secrets
        .into_iter()
        .map(|s| SecretInfo {
            name: s.name,
            host: s.host,
            header: s.header,
            bearer: s.bearer,
        })
        .collect())
}

/// Decrypts `name` only if it is bound to `target_host`.
pub fn resolve_for_host(data: &Path, name: &str, target_host: &str) -> Result<ResolvedSecret, String> {
    let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
    let vault = vault_dir(data);
    let key = load_or_create_key(&vault)?;
    let stored = read_vault(&vault)?;
    let entry = stored
        .secrets
        .into_iter()
        .find(|s| s.name == name)
        .ok_or_else(|| format!("there is no secret {name}"))?;
    if !host_matches(&entry.host, target_host) {
        return Err(format!(
            "the secret {name} is bound to {}, not {target_host}",
            entry.host
        ));
    }
    if entry.algorithm != aead::ALGORITHM {
        return Err(format!("unsupported secret algorithm {}", entry.algorithm));
    }
    let nonce: [u8; NONCE_LEN] = unhex(&entry.nonce)
        .and_then(|b| b.try_into().ok())
        .ok_or_else(|| format!("the secret {name} has a damaged nonce"))?;
    let sealed = unhex(&entry.sealed).ok_or_else(|| format!("the secret {name} is damaged"))?;
    let aad = aad_for(&entry.name, &entry.host, &entry.header, entry.bearer);
    let value =
        aead::open(&key, &nonce, &aad, &sealed).map_err(|_| format!("the secret {name} could not be opened"))?;
    Ok(ResolvedSecret {
        header: entry.header,
        bearer: entry.bearer,
        value,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn tempdir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("pipeosd-vault-{}-{label}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn host_validation_enforces_lan_and_wildcard_rules() {
        assert_eq!(check_host("API.Anthropic.com", false).unwrap(), "api.anthropic.com");
        assert_eq!(check_host("*.googleapis.com", false).unwrap(), "*.googleapis.com");
        assert!(check_host("https://api.anthropic.com", false).is_err());
        assert!(check_host("api.anthropic.com:443", false).is_err());
        assert!(check_host("*", false).is_err());
        assert!(check_host("*.com", false).is_err());
        assert!(check_host("192.168.1.10", false).is_err());
        assert!(check_host("nas.local", false).is_err());
        assert_eq!(check_host("192.168.1.10", true).unwrap(), "192.168.1.10");
        assert_eq!(check_host("nas.local", true).unwrap(), "nas.local");
        assert!(check_host("127.0.0.1", true).is_err());
        assert!(check_host("8.8.8.8", true).is_err());
        assert!(check_host("localhost", true).is_err());

        assert!(host_matches("*.stripe.com", "api.stripe.com"));
        assert!(!host_matches("*.stripe.com", "a.b.stripe.com"));
        assert!(!host_matches("*.stripe.com", "stripe.com"));
    }

    #[test]
    fn secrets_are_sealed_with_bound_host_and_tampering_is_detected() {
        let dir = tempdir("bound");
        set(
            &dir,
            "anthropic-key",
            "api.anthropic.com",
            "x-api-key",
            false,
            "sk-ant-secret",
        )
        .unwrap();
        let listed = list(&dir).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].name, "anthropic-key");
        assert_eq!(listed[0].host, "api.anthropic.com");
        let raw = fs::read_to_string(dir.join("vault/secrets.json")).unwrap();
        assert!(!raw.contains("sk-ant-secret"));

        let ok = resolve_for_host(&dir, "anthropic-key", "api.anthropic.com").unwrap();
        assert_eq!(ok.header, "x-api-key");
        assert!(!ok.bearer);
        assert_eq!(ok.value.as_bytes(), b"sk-ant-secret");

        assert!(resolve_for_host(&dir, "anthropic-key", "api.stripe.com").is_err());

        // Tampering with the host in secrets.json breaks AEAD authentication
        let tampered = raw.replace("api.anthropic.com", "evil.example");
        fs::write(dir.join("vault/secrets.json"), tampered).unwrap();
        assert!(resolve_for_host(&dir, "anthropic-key", "evil.example").is_err());

        fs::remove_dir_all(dir).unwrap();
    }
}
