//! The name of the text from outside that a connection's runner puts beside a
//! file while both were changed: `<stem>.outside.<ext>` (D-95). The runner makes
//! the name, keeper reads it. Nothing here says that a file of such a name is
//! one: a person may have called their own so.

/// What the name of every such text holds.
pub const MARK: &str = ".outside";

/// The name of the text from outside beside a file called `name`. The last `.`
/// begins the ending, except at the very front: `.env` has none.
#[must_use]
pub fn beside(name: &str) -> String {
    match name.rfind('.') {
        Some(at) if at > 0 => format!("{}{MARK}{}", &name[..at], &name[at..]),
        _ => format!("{name}{MARK}"),
    }
}

/// The name of the file that a text called `name` would stand beside; `None`
/// where [`beside`] gives no file that name.
#[must_use]
pub fn original(name: &str) -> Option<String> {
    let before_ending = name.rfind('.').and_then(|at| {
        let stem = name[..at].strip_suffix(MARK)?;
        Some(format!("{stem}{}", &name[at..]))
    });
    let at_the_end = name.strip_suffix(MARK).map(str::to_owned);
    [before_ending, at_the_end]
        .into_iter()
        .flatten()
        .find(|original| !original.is_empty() && beside(original) == name)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The names a runner makes, as its own tests have them.
    #[test]
    fn a_name_leads_to_its_text_and_back() {
        for (name, text) in [
            ("Plan.md", "Plan.outside.md"),
            ("Talk 1.2.pptx", "Talk 1.2.outside.pptx"),
            ("LICENSE", "LICENSE.outside"),
            (".env", ".env.outside"),
            ("Ada Lovelace.md", "Ada Lovelace.outside.md"),
            ("żółw.tar.gz", "żółw.tar.outside.gz"),
            ("x.outside", "x.outside.outside"),
        ] {
            assert_eq!(beside(name), text);
            assert_eq!(original(text).as_deref(), Some(name));
        }
    }

    #[test]
    fn any_other_name_is_no_such_text() {
        for name in [
            "Plan.md",
            "outside.md",
            ".outside",
            ".outside.md",
            "Plan.outsider.md",
            "Plan-outside.md",
            "Plan.outside.old.md",
            "",
        ] {
            assert_eq!(original(name), None, "{name:?}");
        }
    }
}
