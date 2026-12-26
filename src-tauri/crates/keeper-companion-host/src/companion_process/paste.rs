//! Pictures the person pastes into the page (WebKitGTK only).
//!
//! WebKitGTK tells a page of a pasted picture with neither a type nor a file
//! (measured on 2.52.6 under X11), so keeper reads it and hands it over as a
//! file (`paste.js`). Only on the person's own paste into the page, only when
//! the clipboard holds a PNG and no text, and no more than T3 Code takes.
//!
//! Pure, so a table proves it; the view reads the clipboard.

/// The body of the function that hands the picture over, in
/// [`crate::companion_process::clicks::WORLD`].
pub(crate) const SCRIPT: &str = include_str!("paste.js");

/// The one kind of picture that is taken: what every screenshot tool offers.
pub(crate) const PNG: &str = "image/png";

/// The most a picture may weigh: what the companion server takes.
pub(crate) const MOST: usize = 10 * 1024 * 1024;

pub(crate) const TOO_BIG_TITLE: &str = "The picture was not pasted";
pub(crate) const TOO_BIG_TEXT: &str = "It is larger than 10 MB. Save it smaller and attach it.";

/// Whether a clipboard that offers `kinds` holds a picture and no text. A
/// browser offers a copied picture's markup beside it, which is no text.
pub(crate) fn only_a_picture<'a>(kinds: impl IntoIterator<Item = &'a str>) -> bool {
    let mut picture = false;
    for kind in kinds {
        let text = matches!(kind, "UTF8_STRING" | "STRING" | "TEXT" | "COMPOUND_TEXT")
            || kind.starts_with("text/plain");
        // Copied files come as addresses, which the page is given already.
        if text || kind == "text/uri-list" {
            return false;
        }
        picture |= kind == PNG;
    }
    picture
}

/// What becomes of the picture's bytes.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Picture {
    Taken,
    TooBig,
    /// It is no PNG, whatever its owner said.
    None,
}

pub(crate) fn picture(bytes: &[u8]) -> Picture {
    if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Picture::None
    } else if bytes.len() > MOST {
        Picture::TooBig
    } else {
        Picture::Taken
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_clipboard_with_a_picture_and_no_text_is_read() {
        for (kinds, read) in [
            (&["TARGETS", "image/png"][..], true),
            (&["image/png", "image/bmp", "text/html"], true),
            (&["image/png", "UTF8_STRING"], false),
            (&["text/plain;charset=utf-8", "image/png"], false),
            (&["image/png", "text/uri-list"], false),
            (&["image/jpeg"], false),
            (&["text/html"], false),
            (&[], false),
        ] {
            assert_eq!(only_a_picture(kinds.iter().copied()), read, "{kinds:?}");
        }
    }

    #[test]
    fn only_a_png_of_a_bounded_size_is_taken() {
        let png = |size: usize| {
            let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
            bytes.resize(size, 0);
            bytes
        };
        assert_eq!(picture(&png(MOST)), Picture::Taken);
        assert_eq!(picture(&png(MOST + 1)), Picture::TooBig);
        for none in [&b""[..], b"\xff\xd8\xff\xe0", b"<svg/>"] {
            assert_eq!(picture(none), Picture::None);
        }
    }
}
