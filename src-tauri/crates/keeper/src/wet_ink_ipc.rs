//! The wet stroke's native layer, as the page asks for it (Keeperbook, story
//! 4.2; KB/AD-7, KB/AD-16): one command, [`wet_ink`], on every target.
//!
//! **No decisions live here.** The page owns the ink. On Android a surface in
//! front of it (`ink_android`, `WetInkLayer.kt`) draws the stroke while the pen
//! is down, and the page says how that stroke looks and when its own is on the
//! screen. Everywhere else the layer is off, and the page draws the wet stroke
//! itself.
//!
//! The layer can go and come back by itself: Android takes the surface away
//! behind another app. So its state is answered to every step and told on
//! [`STATE_EVENT`] at each change, with a number that rises: the two travel
//! different ways, and the higher number is the newer word.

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

/// Told to the page each time the layer can draw from now on, or no longer.
/// Must match `WET_INK_STATE_EVENT` in `src/lib/ipc/client.ts`.
#[cfg_attr(
    not(target_os = "android"),
    allow(dead_code, reason = "only Android has the layer")
)]
pub const STATE_EVENT: &str = "wet-ink://state";

/// How the layer stands.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct WetInkStateVm {
    /// Whether a stroke that begins now would show on the layer.
    pub on: bool,
    /// Rises with every change: of two states the higher is the newer.
    pub seq: u32,
}

/// What the page asks of the layer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase")]
#[ts(export)]
pub enum WetInkStepVm {
    /// A page opened: put the layer up. It stays off where there is none.
    Start,
    Look {
        look: WetInkLookVm,
    },
    /// The page's oldest finished stroke is on its canvas.
    Dried,
    /// The page shows something else in place of the stroke under the pen.
    Hide,
    /// The page closed.
    Release,
}

/// Asks the native layer for `step` and answers how it stands then.
#[tauri::command]
pub async fn wet_ink(step: WetInkStepVm) -> WetInkStateVm {
    #[cfg(target_os = "android")]
    {
        crate::ink_android::step(step).await
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = step;
        WetInkStateVm::default()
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
            ("hide", WetInkStepVm::Hide),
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
        assert!(!wet_ink(WetInkStepVm::Start).await.on);
    }

    /// The front listens for the event the shell sends.
    #[test]
    fn the_page_listens_for_the_state() {
        let client = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../src/lib/ipc/client.ts"),
        )
        .expect("client.ts");
        assert!(client.contains(&format!("WET_INK_STATE_EVENT = \"{STATE_EVENT}\"")));
    }
}
