//! The wet stroke's native layer, as the page asks for it (Keeperbook, story
//! 4.2; KB/AD-7, KB/AD-16): one command, [`wet_ink`], on every target.
//!
//! **No decisions live here.** The page owns the ink. On Android a surface in
//! front of it (`ink_android`, `WetInkLayer.kt`) draws the stroke while the pen
//! is down, and the page says how that stroke looks and when its own is on the
//! screen. Everywhere else the answer is `false`, and the page draws the wet
//! stroke itself.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// A rectangle of the window, in CSS pixels.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct WetInkRectVm {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// What the pen draws with.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct WetInkPenVm {
    /// `#rrggbb`.
    pub color: String,
    /// In CSS pixels, at a pressure factor of 1.
    pub width: f64,
    /// Below 1 all marks of one look lie in one flat layer.
    pub opacity: f64,
    /// Whether pressure changes the width; `false` for the highlighter.
    pub pressed: bool,
}

/// How the next strokes look and where they may show.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct WetInkLookVm {
    /// `None`: the layer draws nothing (eraser, lasso, text, hand).
    pub pen: Option<WetInkPenVm>,
    pub area: WetInkRectVm,
    /// Bars and menus: no stroke begins there and none shows there.
    pub holes: Vec<WetInkRectVm>,
    /// The page's `devicePixelRatio`.
    pub ratio: f64,
}

/// What the page asks of the layer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase")]
#[ts(export)]
pub enum WetInkStepVm {
    /// A page opened: put the layer up. `false` where there is none.
    Start,
    Look {
        look: WetInkLookVm,
    },
    /// The page's oldest finished stroke is on its canvas.
    Dried,
    /// The page closed.
    Release,
}

/// Whether the native layer draws the wet stroke here, after `step`.
#[tauri::command]
pub async fn wet_ink(step: WetInkStepVm) -> bool {
    #[cfg(target_os = "android")]
    {
        crate::ink_android::step(step).await
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = step;
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The words `native-wet-ink.ts` sends are the ones read here.
    #[test]
    fn the_pages_steps_are_read() {
        let look = json!({ "kind": "look", "look": {
            "pen": { "color": "black", "width": 2.4, "opacity": 1, "pressed": true },
            "area": { "x": 0, "y": 52, "width": 1280, "height": 748 },
            "holes": [{ "x": 12, "y": 64, "width": 52, "height": 520.5 }],
            "ratio": 2,
        }});
        let step: WetInkStepVm = serde_json::from_value(look).expect("look");
        let WetInkStepVm::Look { look } = step else {
            panic!("not a look: {step:?}");
        };
        assert_eq!(
            look.pen.map(|pen| (pen.width, pen.pressed)),
            Some((2.4, true))
        );
        assert_eq!(look.holes[0].height, 520.5);
        for (kind, step) in [
            ("start", WetInkStepVm::Start),
            ("dried", WetInkStepVm::Dried),
            ("release", WetInkStepVm::Release),
        ] {
            assert_eq!(
                serde_json::from_value::<WetInkStepVm>(json!({ "kind": kind })).expect(kind),
                step
            );
        }
    }

    /// Off Android there is no layer, so the page draws the wet stroke.
    #[tokio::test]
    async fn no_layer_off_android() {
        assert!(!wet_ink(WetInkStepVm::Start).await);
    }
}
