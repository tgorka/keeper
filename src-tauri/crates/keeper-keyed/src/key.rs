//! The key as SQLCipher takes it.

use zeroize::Zeroizing;

/// The one key of all databases, wiped when the last holder lets go of it. It
/// can be neither printed nor compared.
pub struct Key(Zeroizing<String>);

/// The text is no raw key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("this is not a database key in SQLCipher's raw form")]
pub struct NotAKey;

impl Key {
    /// `x'`, 64 lower-case hexadecimal digits, `'`: what keeper-vault's
    /// `DatabaseKey::raw` gives, and an open vault alone has one. Anything else
    /// SQLCipher would take for a passphrase and stretch into another key.
    pub fn raw(text: Zeroizing<String>) -> Result<Self, NotAKey> {
        let digits = text
            .strip_prefix("x'")
            .and_then(|rest| rest.strip_suffix('\''));
        match digits {
            Some(digits)
                if digits.len() == 64
                    && digits
                        .bytes()
                        .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')) =>
            {
                Ok(Self(text))
            }
            _ => Err(NotAKey),
        }
    }

    pub(crate) fn text(&self) -> &str {
        &self.0
    }

    /// Crate-private copy for scoped migration permits; still zeroized on drop.
    pub(crate) fn duplicate(&self) -> Self {
        Self(self.0.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_raw_form_is_a_key() {
        let raw = |text: String| Key::raw(Zeroizing::new(text)).map(drop);
        assert_eq!(raw(format!("x'{}'", "0a".repeat(32))), Ok(()));
        for not in [
            String::new(),
            "a passphrase".to_owned(),
            "0a".repeat(32),
            format!("x'{}'", "0A".repeat(32)),
            format!("x'{}'", "0a".repeat(31)),
            // SQLCipher's form with a salt.
            format!("x'{}'", "0a".repeat(48)),
            format!("x'{}'", "0g".repeat(32)),
        ] {
            assert_eq!(raw(not), Err(NotAKey));
        }
    }
}
