//! The second factor: an authenticator app's codes (RFC 6238 over RFC 4226), HMAC-SHA-1, six
//! digits, 30-second steps. The step before and the step after the current one are taken (a
//! phone's clock drifts), and a step at or before the last one taken is refused, so a code
//! works once.

use ring::hmac;

/// Seconds in a step.
pub const STEP: i64 = 30;
/// The key's length: 160 bits, as RFC 4226 recommends.
pub const KEY_LEN: usize = 20;

/// The code of one step (RFC 4226, section 5.3): six digits.
pub fn code_at(key: &[u8], step: u64) -> u32 {
    let tag = hmac::sign(
        &hmac::Key::new(hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, key),
        &step.to_be_bytes(),
    );
    let mac = tag.as_ref();
    let offset = (mac[mac.len() - 1] & 0x0f) as usize;
    let binary = (u32::from(mac[offset]) & 0x7f) << 24
        | u32::from(mac[offset + 1]) << 16
        | u32::from(mac[offset + 2]) << 8
        | u32::from(mac[offset + 3]);
    binary % 1_000_000
}

/// The step a time falls in.
pub fn step_of(unix_seconds: i64) -> i64 {
    unix_seconds.div_euclid(STEP)
}

/// The step `typed` is the code of, when it is one of the step before, the current step or the
/// step after, and later than `last` (the last step taken). Six digits, spaces allowed.
pub fn accept(key: &[u8], typed: &str, unix_seconds: i64, last: Option<i64>) -> Option<i64> {
    let digits: String = typed.chars().filter(|c| !c.is_whitespace()).collect();
    if digits.len() != 6 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let wanted: u32 = digits.parse().ok()?;
    let now = step_of(unix_seconds);
    // Every candidate is computed, so the time taken says nothing about which one matched.
    let mut found = None;
    for step in [now - 1, now, now + 1] {
        let Ok(counter) = u64::try_from(step) else {
            continue;
        };
        let matches = code_at(key, counter) == wanted;
        if matches && last.is_none_or(|l| step > l) && found.is_none() {
            found = Some(step);
        }
    }
    found
}

/// The link an authenticator app reads: `otpauth://totp/<label>?secret=...`.
pub fn link(key_base32: &str, account: &str) -> String {
    let label = format!("Singularr:{account}");
    let encode = |s: &str| -> String {
        s.bytes()
            .map(|b| match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                    (b as char).to_string()
                }
                _ => format!("%{b:02X}"),
            })
            .collect()
    };
    format!(
        "otpauth://totp/{}?secret={key_base32}&issuer=Singularr&algorithm=SHA1&digits=6&period=30",
        encode(&label)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RFC 6238, appendix B, SHA-1 (the last six of its eight digits).
    #[test]
    fn the_codes_are_rfc_6238() {
        let key = b"12345678901234567890";
        for (time, eight) in [
            (59, 94287082),
            (1111111109, 7081804),
            (1111111111, 14050471),
            (1234567890, 89005924),
            (2000000000, 69279037),
            (20000000000, 65353130),
        ] {
            assert_eq!(
                code_at(key, step_of(time) as u64),
                eight % 1_000_000,
                "at {time}"
            );
        }
    }

    #[test]
    fn the_current_step_is_taken_once_and_a_replay_is_refused() {
        let key = b"12345678901234567890";
        let now = 1_111_111_111;
        let code = format!("{:06}", code_at(key, step_of(now) as u64));
        let step = accept(key, &code, now, None).expect("the current code");
        assert_eq!(step, step_of(now));
        // The same code again: its step is the last one taken.
        assert_eq!(accept(key, &code, now, Some(step)), None);
        assert_eq!(accept(key, &code, now + 5, Some(step)), None);
        // A step either side is taken; two steps away is not.
        let before = format!("{:06}", code_at(key, (step_of(now) - 1) as u64));
        assert_eq!(accept(key, &before, now, None), Some(step_of(now) - 1));
        assert_eq!(accept(key, &before, now + 2 * STEP, None), None);
        // Not six digits.
        assert_eq!(accept(key, "12345", now, None), None);
        assert_eq!(accept(key, "abcdef", now, None), None);
        assert_eq!(
            accept(key, &format!("{} {}", &code[..3], &code[3..]), now, None),
            Some(step)
        );
    }

    #[test]
    fn the_link_names_the_account_and_the_key() {
        let l = link("GEZDGNBV", "owner@example.com");
        assert_eq!(
            l,
            "otpauth://totp/Singularr%3Aowner%40example.com?secret=GEZDGNBV&issuer=Singularr&algorithm=SHA1&digits=6&period=30"
        );
    }
}
