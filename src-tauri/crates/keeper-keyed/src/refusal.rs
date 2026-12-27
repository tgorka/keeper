//! Why an opening is refused.

use std::ffi::c_int;

use rusqlite::ffi::SQLITE_AUTH;

/// The reasons. SQLite carries each to the caller as an extended code of
/// `SQLITE_AUTH`, which no store of keeper's takes for damage. SQLite's own
/// words for it are "authorization denied"; keeper's are [`Why::sentence`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    /// The program opened a database before it said how the data stands.
    Untold,
    /// There is no key.
    Locked,
    /// 0 bytes, and it was there before. The bytes are gone, or a process was
    /// killed as it made the file: what can be made anew may be, on a person's
    /// word.
    EmptyFile,
    /// A core database is not there.
    CoreMissing,
    /// A plain database among closed ones.
    PlainFile,
    /// The address brings a key of its own, which SQLCipher would take in place
    /// of keeper's.
    KeyInAddress,
}

const ALL: [Why; 6] = [
    Why::Untold,
    Why::Locked,
    Why::EmptyFile,
    Why::CoreMissing,
    Why::PlainFile,
    Why::KeyInAddress,
];

impl Why {
    pub const fn sentence(self) -> &'static str {
        match self {
            Self::Untold => "keeper has not said yet how this device's data is protected",
            Self::Locked => "keeper's data on this device is locked",
            Self::EmptyFile => "a database of keeper's is empty, and it was not made just now",
            Self::CoreMissing => "a database that keeper cannot do without is missing",
            Self::PlainFile => "a database is not protected, while keeper's data on this device is",
            Self::KeyInAddress => "a database of keeper's was opened with a key of somebody else's",
        }
    }

    /// SQLite's code for it. SQLite itself has one extended code of
    /// `SQLITE_AUTH`, number 1; keeper's begin at 75, 0x4b, for a K.
    pub(crate) const fn code(self) -> c_int {
        let number = match self {
            Self::Untold => 75,
            Self::Locked => 76,
            Self::EmptyFile => 77,
            Self::CoreMissing => 78,
            Self::PlainFile => 79,
            Self::KeyInAddress => 80,
        };
        SQLITE_AUTH | number << 8
    }
}

impl std::fmt::Display for Why {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.sentence())
    }
}

/// The reason in `error`, where it is one of this crate's.
pub fn refusal(error: &rusqlite::Error) -> Option<Why> {
    let code = error.sqlite_error()?.extended_code;
    ALL.into_iter().find(|why| why.code() == code)
}
