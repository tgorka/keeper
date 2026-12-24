//! keeper's look in the companion window (CO/AD-9, E01-REQ-14): the window's
//! document-start script, `src/companion-theme/init.js`, with keeper's theme
//! (`src/companion-theme/keeper-theme.json`, generated from `src/index.css`'s
//! tokens by its test) and the window's origin in its two placeholders.
//!
//! The same script folds the client's list of threads the first time.
//!
//! The script acts on that origin alone and writes only the page's own
//! storage: nothing reaches the companion server's home, and no other client
//! of it changes.

/// The script, as `src/companion-theme/` holds it.
const SCRIPT: &str = include_str!("../../../../../src/companion-theme/init.js");

/// keeper's theme, as `src/companion-theme/theme.test.ts` keeps it.
const THEME: &str = include_str!("../../../../../src/companion-theme/keeper-theme.json");

const ORIGIN_SLOT: &str = "__KEEPER_ORIGIN__";
const THEME_SLOT: &str = "__KEEPER_THEME__";

/// The document-start script of a window on `origin`: both placeholders hold
/// JSON, so neither the origin nor the theme can end the string they are in.
pub(crate) fn init_script(origin: &str) -> String {
    // A string always serializes; the theme is JSON by its test, and a theme
    // that were not would leave the page as the server draws it (`null`).
    let origin = serde_json::to_string(origin).unwrap_or_else(|_| "null".to_owned());
    let theme = serde_json::from_str::<serde_json::Value>(THEME)
        .map_or_else(|_| "null".to_owned(), |theme| theme.to_string());
    SCRIPT
        .replacen(ORIGIN_SLOT, &origin, 1)
        .replacen(THEME_SLOT, &theme, 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Both placeholders are filled, once each, with JSON; an origin cannot
    /// break out of its string.
    #[test]
    fn the_script_holds_the_origin_and_the_theme_as_json() {
        assert_eq!(SCRIPT.matches(ORIGIN_SLOT).count(), 1);
        assert_eq!(SCRIPT.matches(THEME_SLOT).count(), 1);
        let script = init_script("http://127.0.0.1:3773");
        assert!(!script.contains(ORIGIN_SLOT) && !script.contains(THEME_SLOT));
        assert!(script.contains(r#"const origin = "http://127.0.0.1:3773";"#));
        assert!(script.contains(r#"const theme = {"#));
        assert!(script.contains(r#""id":"keeper""#));

        let hostile = init_script("x\";alert(1);//\u{2028}");
        assert!(hostile.contains(r#"const origin = "x\";alert(1);//"#));
        assert!(!hostile.contains(r#"const origin = "x";"#));
    }

    /// The theme the script carries is a theme: an object with both
    /// appearances and no `css`.
    #[test]
    fn the_theme_is_keepers_with_both_appearances() {
        let theme: serde_json::Value = serde_json::from_str(THEME).expect("JSON");
        assert_eq!(theme["id"], "keeper");
        assert_eq!(theme["appearance"], "dark");
        assert!(theme["colors"].is_object() && theme["variants"]["light"].is_object());
        assert!(theme.get("css").is_none());
    }
}
