//! Why an opening is refused, in keeper's words.

/// The reasons. Each reaches the caller as SQLite's `SQLITE_AUTH`, which no
/// store of keeper's takes for damage.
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
}

const ALL: [Why; 5] = [
    Why::Untold,
    Why::Locked,
    Why::EmptyFile,
    Why::CoreMissing,
    Why::PlainFile,
];

impl Why {
    pub const fn sentence(self) -> &'static str {
        match self {
            Self::Untold => "keeper has not said yet how this device's data is protected",
            Self::Locked => "keeper's data on this device is locked",
            Self::EmptyFile => "a database of keeper's is empty, and it was not made just now",
            Self::CoreMissing => "a database that keeper cannot do without is missing",
            Self::PlainFile => "a database is not protected, while keeper's data on this device is",
        }
    }
}

impl std::fmt::Display for Why {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.sentence())
    }
}

/// A reason and the store it is about, named as [`crate::device::said`] does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Refused {
    pub why: Why,
    pub store: Option<String>,
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.store {
            Some(store) => write!(f, "{}: {store}", self.why),
            None => write!(f, "{}", self.why),
        }
    }
}

/// The reason in `error`, where it is one of this crate's. SQLite puts words of
/// its own before keeper's, so a program that shows one to a person asks here.
pub fn refusal(error: &rusqlite::Error) -> Option<Why> {
    match error {
        rusqlite::Error::SqliteFailure(code, Some(said))
            if code.extended_code == rusqlite::ffi::SQLITE_AUTH =>
        {
            ALL.into_iter().find(|why| said.contains(why.sentence()))
        }
        _ => None,
    }
}
