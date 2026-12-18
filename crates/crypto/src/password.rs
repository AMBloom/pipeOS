//! Passwords, kept so that they can be checked and not read.
//!
//! What is kept is worked out from the password by a function that is slow on
//! purpose (PBKDF2 with HMAC-SHA-512): a person waits a moment once, and
//! someone who stole what is kept waits it for every guess. What is kept says
//! which function made it and how many rounds, so both can be raised later.

use std::num::NonZeroU32;

use aws_lc_rs::{pbkdf2, rand};

use crate::Failed;

const KIND: &str = "pbkdf2-sha512";

/// Nearly three times what OWASP asked for this function in 2025 (210,000).
#[cfg(not(test))]
const ROUNDS: u32 = 600_000;
#[cfg(test)]
const ROUNDS: u32 = 1_000;

/// More rounds than this in a kept password is damage, not a setting.
const MOST_ROUNDS: u32 = 100_000_000;

/// What to keep of a password.
///
/// # Errors
///
/// When the system gives no random numbers.
pub fn keep(password: &str) -> Result<String, Failed> {
    let mut salt = [0; 16];
    rand::fill(&mut salt).map_err(|_| Failed("get random numbers"))?;
    let rounds = NonZeroU32::new(ROUNDS).ok_or(Failed("work out a password"))?;
    let mut made = [0; 64];
    pbkdf2::derive(
        pbkdf2::PBKDF2_HMAC_SHA512,
        rounds,
        &salt,
        password.as_bytes(),
        &mut made,
    );
    Ok(format!("{KIND}${ROUNDS}${}${}", hex(&salt), hex(&made)))
}

/// The parts of what is kept: the rounds, the salt, and what was made.
fn parts(kept: &str, most_rounds: u32) -> Option<(NonZeroU32, Vec<u8>, Vec<u8>)> {
    let parts: Vec<&str> = kept.split('$').collect();
    let [KIND, rounds, salt, made] = parts[..] else {
        return None;
    };
    let rounds = rounds.parse().ok().filter(|rounds| *rounds <= most_rounds);
    Some((rounds.and_then(NonZeroU32::new)?, unhex(salt)?, unhex(made)?))
}

/// Whether this is something that [`keep`] could have written on a box of
/// about this version: asked of what another box sends. More rounds than a
/// box uses would make each sign-in as slow as the sender likes.
#[must_use]
pub fn is_kept(kept: &str) -> bool {
    parts(kept, ROUNDS.saturating_mul(4)).is_some_and(|(_, salt, made)| salt.len() == 16 && made.len() == 64)
}

/// Whether this is the password that `kept` was made from. Something that
/// [`keep`] did not write is nobody's password.
#[must_use]
pub fn matches(kept: &str, password: &str) -> bool {
    let Some((rounds, salt, made)) = parts(kept, MOST_ROUNDS) else {
        return false;
    };
    made.len() == 64 && pbkdf2::verify(pbkdf2::PBKDF2_HMAC_SHA512, rounds, &salt, password.as_bytes(), &made).is_ok()
}

/// Bytes as hexadecimal text.
#[must_use]
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Hexadecimal text as bytes; `None` if it is anything else.
#[must_use]
pub fn unhex(text: &str) -> Option<Vec<u8>> {
    let pairs = text.as_bytes().chunks(2).map(|pair| {
        let (high, low) = (char::from(*pair.first()?), char::from(*pair.get(1)?));
        u8::try_from(high.to_digit(16)? * 16 + low.to_digit(16)?).ok()
    });
    pairs.collect()
}

/// A random number below `limit`, every one as likely as the next.
///
/// # Errors
///
/// When the system gives no random numbers, or `limit` is 0.
pub fn below(limit: u32) -> Result<u32, Failed> {
    let failed = Failed("get random numbers");
    // the numbers past the last whole run of `limit` would favour the low ones
    let usable = (u32::MAX - u32::MAX.checked_rem(limit).ok_or(failed)?).max(1);
    loop {
        let mut bytes = [0; 4];
        rand::fill(&mut bytes).map_err(|_| failed)?;
        let number = u32::from_ne_bytes(bytes);
        if number < usable {
            return Ok(number % limit);
        }
    }
}

/// Random bytes that nobody can guess, as hexadecimal text: what a browser
/// shows to say that it is still signed in.
///
/// # Errors
///
/// When the system gives no random numbers.
pub fn token() -> Result<String, Failed> {
    let mut bytes = [0; 32];
    rand::fill(&mut bytes).map_err(|_| Failed("get random numbers"))?;
    Ok(hex(&bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_password_itself_matches_and_nothing_kept_is_alike() {
        let (one, two) = (
            keep("four ordinary words").unwrap(),
            keep("four ordinary words").unwrap(),
        );
        assert_ne!(one, two);
        assert!(matches(&one, "four ordinary words") && matches(&two, "four ordinary words"));
        assert!(!matches(&one, "four ordinary word"));
        assert!(!one.contains("ordinary"));
    }

    #[test]
    fn what_keep_did_not_write_is_nobodys_password() {
        let good = keep("secret").unwrap();
        let cut = &good[..good.len() - 2];
        let more = good.replace("$1000$", "$4000000000$");
        for kept in [
            "",
            "$$$",
            "secret",
            "plain$1$00$00",
            "pbkdf2-sha512$0$00$00",
            "pbkdf2-sha512$1000$$",
            cut,
            &more,
        ] {
            assert!(!matches(kept, "secret") && !matches(kept, ""), "{kept}");
        }
    }

    #[test]
    fn numbers_are_below_their_limit_and_all_turn_up() {
        let mut seen = [false; 7];
        for _ in 0..1000 {
            seen[below(7).unwrap() as usize] = true;
        }
        assert_eq!(seen, [true; 7]);
        assert!(below(0).is_err());
        assert_eq!(below(1).unwrap(), 0);
    }
}
