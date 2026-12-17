//! The certificates a browser is shown (`docs/cluster.md` section 8).
//!
//! Each name has an authority of its own, which can sign for that name (and
//! names under it, which is the least a certificate can say) and for no other
//! name or address: a device told to trust it trusts it for nothing else. They
//! are classical (ECDSA with P-256), because browsers accept no other kind.

use aws_lc_rs::encoding::AsDer;
use aws_lc_rs::rand::{self, SystemRandom};
use aws_lc_rs::signature::{
    ECDSA_P256_SHA256_ASN1, ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair, UnparsedPublicKey,
};

use crate::{Failed, sha256};

const DAY: u64 = 24 * 60 * 60;

/// How long an authority lasts: ten years.
const AUTHORITY_DAYS: u64 = 3650;

/// How long a certificate lasts. Apple's devices take none that is longer
/// than 825 days; it is made again long before.
const CERTIFICATE_DAYS: u64 = 800;

/// A certificate and its secret key, both PEM text.
#[derive(Clone)]
pub struct Made {
    /// The certificate.
    pub certificate: String,
    /// Its key: a secret.
    pub key: String,
}

impl std::fmt::Debug for Made {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Made")
    }
}

/// Makes the authority for `name`. `now` is in seconds since 1970.
///
/// # Errors
///
/// When the library does not do its part.
pub fn authority(name: &str, now: u64) -> Result<Made, Failed> {
    let (key, secret) = new_key()?;
    let who = authority_name(name);
    let extensions = authority_extensions(&key, name)?;
    let der = certificate(&key, &who, &key, &who, (now, AUTHORITY_DAYS), &extensions)?;
    Ok(Made {
        certificate: pem("CERTIFICATE", &der),
        key: pem("PRIVATE KEY", &secret),
    })
}

fn authority_name(name: &str) -> String {
    format!("pipeOS authority for {name}")
}

/// Whether `made` is an authority for `name` just as [`authority`] makes
/// them, and nothing else: one certificate that belongs to the key and can
/// sign for that name alone. It is asked of one that another box made, before
/// anybody is asked to trust it.
#[must_use]
pub fn is_authority(made: &Made, name: &str) -> bool {
    is_made_as_here(made, name).unwrap_or(false)
}

fn is_made_as_here(made: &Made, name: &str) -> Option<bool> {
    use rustls::pki_types::CertificateDer;
    use rustls::pki_types::pem::PemObject;
    if made.certificate.len() > LONGEST || made.key.len() > LONGEST {
        return Some(false);
    }
    let der = CertificateDer::from_pem_slice(made.certificate.as_bytes()).ok()?;
    let secret = unpem(&made.key)?;
    if pem("CERTIFICATE", &der) != made.certificate || pem("PRIVATE KEY", &secret) != made.key {
        return Some(false);
    }
    let key = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &secret).ok()?;
    // everything in it follows from the name and the key but three things: the
    // number, when it begins, and the signature. So it is written again with
    // those, and has to come out the same
    let who = authority_name(name);
    let serial = der.get(15..31)?;
    let begins = 31 + algorithm().len() + named(&who).len() + 2;
    let begins = moment_of(der.get(begins..begins + 15)?)?;
    let days = (begins + DAY, AUTHORITY_DAYS);
    let signed = to_be_signed(serial, &key, &who, &who, days, &authority_extensions(&key, name).ok()?).ok()?;
    let rest = der.get(4..)?.strip_prefix(signed.as_slice())?;
    let signature = rest.strip_prefix(algorithm().as_slice())?.get(3..)?;
    let public = UnparsedPublicKey::new(&ECDSA_P256_SHA256_ASN1, key.public_key().as_ref());
    Some(public.verify(&signed, signature).is_ok() && whole(&signed, signature) == *der)
}

fn authority_extensions(key: &EcdsaKeyPair, name: &str) -> Result<Vec<Vec<u8>>, Failed> {
    let itself = sequence(&[&public(key)?]);
    Ok(vec![
        // it signs certificates, and none of those signs another
        extension(
            &[0x55, 0x1d, 0x13],
            true,
            &sequence(&[&[0x01, 0x01, 0xff], &[0x02, 0x01, 0x00]]),
        ),
        extension(&[0x55, 0x1d, 0x0f], true, &[0x03, 0x02, 0x01, 0x06]),
        // only for this name, and for no IPv4 or IPv6 address at all
        extension(
            &[0x55, 0x1d, 0x1e],
            true,
            &sequence(&[
                &tagged(0xa0, &sequence(&[&tagged(0x82, name.as_bytes())])),
                &tagged(
                    0xa1,
                    &[
                        sequence(&[&tagged(0x87, &[0; 8])]),
                        sequence(&[&tagged(0x87, &[0; 32])]),
                    ]
                    .concat(),
                ),
            ]),
        ),
        // and only for servers
        for_servers(),
        extension(&[0x55, 0x1d, 0x0e], false, &tagged(0x04, &sha256(&itself)[..20])),
    ])
}

/// Makes a certificate for `name`, signed by `authority`, which is the one
/// made for that name.
///
/// # Errors
///
/// When the authority's key cannot be read, or the library does not do its
/// part.
pub fn signed_by(authority: &Made, name: &str, now: u64) -> Result<Made, Failed> {
    let signer = unpem(&authority.key).ok_or(Failed("read the authority's key"))?;
    let signer = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &signer)
        .map_err(|_| Failed("read the authority's key"))?;
    let (key, secret) = new_key()?;
    let extensions = [
        extension(&[0x55, 0x1d, 0x11], false, &sequence(&[&tagged(0x82, name.as_bytes())])),
        extension(&[0x55, 0x1d, 0x13], true, &sequence(&[])),
        extension(&[0x55, 0x1d, 0x0f], true, &[0x03, 0x02, 0x07, 0x80]),
        for_servers(),
        extension(
            &[0x55, 0x1d, 0x23],
            false,
            &sequence(&[&tagged(0x80, &sha256(&sequence(&[&public(&signer)?]))[..20])]),
        ),
    ];
    let der = certificate(
        &key,
        name,
        &signer,
        &authority_name(name),
        (now, CERTIFICATE_DAYS),
        &extensions,
    )?;
    Ok(Made {
        certificate: pem("CERTIFICATE", &der),
        key: pem("PRIVATE KEY", &secret),
    })
}

/// The extension that says a certificate is for servers.
fn for_servers() -> Vec<u8> {
    let server = tagged(0x06, &[0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x01]);
    extension(&[0x55, 0x1d, 0x25], false, &sequence(&[&server]))
}

fn new_key() -> Result<(EcdsaKeyPair, Vec<u8>), Failed> {
    let failed = Failed("make a key");
    let secret =
        EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &SystemRandom::new()).map_err(|_| failed)?;
    let key = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, secret.as_ref()).map_err(|_| failed)?;
    Ok((key, secret.as_ref().to_vec()))
}

fn public(key: &EcdsaKeyPair) -> Result<Vec<u8>, Failed> {
    let der = key.public_key().as_der().map_err(|_| Failed("write a public key"))?;
    Ok(der.as_ref().to_vec())
}

/// An X.509 certificate (RFC 5280), version 3.
fn certificate(
    key: &EcdsaKeyPair,
    subject: &str,
    signer: &EcdsaKeyPair,
    issuer: &str,
    (from, days): (u64, u64),
    extensions: &[Vec<u8>],
) -> Result<Vec<u8>, Failed> {
    let mut serial = [0; 16];
    rand::fill(&mut serial).map_err(|_| Failed("get random numbers"))?;
    // a positive number with no empty byte in front
    serial[0] = serial[0] & 0x7f | 0x40;
    let signed = to_be_signed(&serial, key, subject, issuer, (from, days), extensions)?;
    let signature = signer.sign(&SystemRandom::new(), &signed).map_err(|_| Failed("sign"))?;
    Ok(whole(&signed, signature.as_ref()))
}

/// ecdsa-with-SHA256
fn algorithm() -> Vec<u8> {
    sequence(&[&tagged(0x06, &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02])])
}

/// A certificate, of what is signed and the signature.
fn whole(signed: &[u8], signature: &[u8]) -> Vec<u8> {
    sequence(&[signed, &algorithm(), &tagged(0x03, &[&[0], signature].concat())])
}

/// The part of a certificate that is signed.
fn to_be_signed(
    serial: &[u8],
    key: &EcdsaKeyPair,
    subject: &str,
    issuer: &str,
    (from, days): (u64, u64),
    extensions: &[Vec<u8>],
) -> Result<Vec<u8>, Failed> {
    let extensions: Vec<&[u8]> = extensions.iter().map(Vec::as_slice).collect();
    // from a day before, for a device whose clock is a little behind
    let from = from.saturating_sub(DAY);
    Ok(sequence(&[
        &tagged(0xa0, &[0x02, 0x01, 0x02]),
        &tagged(0x02, serial),
        &algorithm(),
        &named(issuer),
        &sequence(&[&time(from), &time(from + days * DAY)]),
        &named(subject),
        &public(key)?,
        &tagged(0xa3, &sequence(&extensions)),
    ]))
}

/// One value in DER: what it is, how long, and the value.
fn tagged(tag: u8, value: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    let length = value.len().to_be_bytes();
    match value.len() {
        0..=127 => out.push(length[7]),
        128..=255 => out.extend([0x81, length[7]]),
        // a certificate is far shorter than the 65,535 bytes this can say
        _ => out.extend([0x82, length[6], length[7]]),
    }
    out.extend(value);
    out
}

fn sequence(values: &[&[u8]]) -> Vec<u8> {
    tagged(0x30, &values.concat())
}

/// A name with one part, the common name.
fn named(name: &str) -> Vec<u8> {
    let part = sequence(&[&tagged(0x06, &[0x55, 0x04, 0x03]), &tagged(0x0c, name.as_bytes())]);
    sequence(&[&tagged(0x31, &part)])
}

fn extension(id: &[u8], critical: bool, value: &[u8]) -> Vec<u8> {
    let critical: &[u8] = if critical { &[0x01, 0x01, 0xff] } else { &[] };
    sequence(&[&tagged(0x06, id), critical, &tagged(0x04, value)])
}

/// A moment, as a certificate writes it: two digits of the year until 2049,
/// and four from then on.
fn time(seconds: u64) -> Vec<u8> {
    let (year, month, day) = date(seconds / DAY);
    let (hour, minute, second) = (seconds / 3600 % 24, seconds / 60 % 60, seconds % 60);
    let rest = format!("{month:02}{day:02}{hour:02}{minute:02}{second:02}Z");
    if year < 2050 {
        tagged(0x17, format!("{:02}{rest}", year % 100).as_bytes())
    } else {
        tagged(0x18, format!("{year:04}{rest}").as_bytes())
    }
}

/// The moment that [`time`] wrote so, until 2049.
fn moment_of(written: &[u8]) -> Option<u64> {
    let year = std::str::from_utf8(written.get(2..4)?).ok()?.parse::<u64>().ok()?;
    let (mut low, mut high) = (0, 80 * 366 * DAY);
    // as text they are in the order of time, once the century is the same
    (year < 50).then_some(())?;
    low += 30 * 365 * DAY;
    while low < high {
        let middle = low.midpoint(high);
        if time(middle).as_slice() < written {
            low = middle + 1
        } else {
            high = middle
        }
    }
    (time(low) == written).then_some(low)
}

/// The date that many days after 1970-01-01.
fn date(days: u64) -> (u64, u64, u64) {
    // counted in years that begin in March, so a leap day is a year's last
    let days = days + 719_468;
    let (era, day) = (days / 146_097, days % 146_097);
    let year = (day - day / 1460 + day / 36_524 - day / 146_096) / 365;
    let day = day - (365 * year + year / 4 - year / 100);
    let month = (5 * day + 2) / 153;
    let (day, month) = (
        day - (153 * month + 2) / 5 + 1,
        if month < 10 { month + 3 } else { month - 9 },
    );
    (era * 400 + year + u64::from(month <= 2), month, day)
}

/// Neither text of an authority is longer.
const LONGEST: usize = 4096;

const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn pem(kind: &str, der: &[u8]) -> String {
    let mut text = String::new();
    for three in der.chunks(3) {
        let at = |index: usize| u32::from(three.get(index).copied().unwrap_or(0));
        let bits = at(0) << 16 | at(1) << 8 | at(2);
        for (place, shift) in [18, 12, 6, 0].into_iter().enumerate() {
            let digit = DIGITS[(bits >> shift & 63) as usize];
            text.push(if place <= three.len() { char::from(digit) } else { '=' });
        }
        if text.len() % 65 == 64 {
            text.push('\n');
        }
    }
    format!("-----BEGIN {kind}-----\n{}\n-----END {kind}-----\n", text.trim_end())
}

fn unpem(text: &str) -> Option<Vec<u8>> {
    use rustls::pki_types::PrivateKeyDer;
    use rustls::pki_types::pem::PemObject;
    Some(
        PrivateKeyDer::from_pem_slice(text.as_bytes())
            .ok()?
            .secret_der()
            .to_vec(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustls::pki_types::pem::PemObject;
    use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
    use rustls::{RootCertStore, client::WebPkiServerVerifier, client::danger::ServerCertVerifier};
    use std::sync::Arc;
    use std::time::Duration;

    const NOW: u64 = 1_797_500_000;

    #[test]
    fn a_device_that_trusts_the_authority_trusts_it_for_its_one_name() {
        let authority = authority("pipeos.local", NOW).unwrap();
        let der = |made: &Made| CertificateDer::from_pem_slice(made.certificate.as_bytes()).unwrap();
        let mut roots = RootCertStore::empty();
        roots.add(der(&authority)).unwrap();
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let verifier = WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider)
            .build()
            .unwrap();
        let trusts = |name: &'static str, at: u64| {
            let made = signed_by(&authority, name, NOW).unwrap();
            let name = ServerName::try_from(name).unwrap();
            let at = UnixTime::since_unix_epoch(Duration::from_secs(at));
            verifier.verify_server_cert(&der(&made), &[], &name, &[], at).is_ok()
        };
        assert!(trusts("pipeos.local", NOW));
        assert!(!trusts("bank.example", NOW), "the authority is held to its name");
        assert!(!trusts("pipeos.local", NOW + 900 * DAY), "it runs out");
    }

    #[test]
    fn dates_are_the_calendars() {
        for (days, want) in [
            (0, (1970, 1, 1)),
            (11_016, (2000, 2, 29)),
            (20_804, (2026, 12, 17)),
            (29_220, (2050, 1, 1)),
        ] {
            assert_eq!(date(days), want);
        }
    }

    #[test]
    fn only_an_authority_made_as_here_is_one() {
        let name = "pipeos.local";
        let now = 1_797_500_000;
        let good = authority(name, now).unwrap();
        assert!(is_authority(&good, name));
        let with = |certificate: &str, key: &str| {
            let made = Made {
                certificate: certificate.into(),
                key: key.into(),
            };
            is_authority(&made, name)
        };
        let wider = authority("local", now).unwrap();
        assert!(!with(&wider.certificate, &wider.key), "for more than the name");
        assert!(!with(&good.certificate, &wider.key), "another's key");
        let leaf = signed_by(&good, name, now).unwrap();
        assert!(!with(&leaf.certificate, &leaf.key), "not an authority");
        assert!(!with(&format!("{0}{0}", good.certificate), &good.key), "two");
        assert!(!with("-----BEGIN CERTIFICATE-----", &good.key));
    }
}
