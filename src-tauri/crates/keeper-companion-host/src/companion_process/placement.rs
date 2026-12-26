//! Where the view inside keeper's window lies (AA/AD-5): keeper's page says a
//! rectangle in its own pixels, and this is it in the window's, never beyond
//! the page.
//!
//! Pure, so a table proves it.

/// A rectangle of keeper's page, in CSS pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// `rect` on a page `size` large in the window's pixels, `scale` of which are
/// one of the page's: its corner and its size. `None` where nothing of it is
/// on the page.
pub(crate) fn within(rect: Rect, scale: f64, size: (i32, i32)) -> Option<(i32, i32, i32, i32)> {
    let all = [rect.x, rect.y, rect.width, rect.height, scale];
    if all.iter().any(|one| !one.is_finite()) || rect.width <= 0.0 || rect.height <= 0.0 {
        return None;
    }
    // Edges, not sizes: two rectangles that meet on the page meet here.
    let edge = |at: f64, most: i32| (at * scale).round().clamp(0.0, f64::from(most.max(0))) as i32;
    let (left, top) = (edge(rect.x, size.0), edge(rect.y, size.1));
    let right = edge(rect.x + rect.width, size.0);
    let bottom = edge(rect.y + rect.height, size.1);
    (right > left && bottom > top).then(|| (left, top, right - left, bottom - top))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(x: f64, y: f64, width: f64, height: f64) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn the_view_lies_where_the_page_says_and_never_beyond_it() {
        let page = (1416, 910);
        for (rect, scale, lies) in [
            (
                at(256.0, 44.0, 1160.0, 866.0),
                1.0,
                Some((256, 44, 1160, 866)),
            ),
            // 120 to the inch: the page counts fewer pixels than the window.
            (
                at(200.0, 40.0, 400.0, 300.0),
                1.25,
                Some((250, 50, 500, 375)),
            ),
            (at(0.4, 0.6, 99.8, 10.0), 1.0, Some((0, 1, 100, 10))),
            // Over an edge: what is on the page.
            (
                at(1300.0, 800.0, 500.0, 500.0),
                1.0,
                Some((1300, 800, 116, 110)),
            ),
            (at(-50.0, -10.0, 100.0, 100.0), 1.0, Some((0, 0, 50, 90))),
            (at(f64::MIN, 0.0, f64::MAX, 10.0), 1.0, None),
            (at(0.0, 0.0, 1e300, 1e300), 1.0, Some((0, 0, 1416, 910))),
            // Nowhere on it, or nothing.
            (at(1416.0, 0.0, 10.0, 10.0), 1.0, None),
            (at(-20.0, 0.0, 10.0, 10.0), 1.0, None),
            (at(10.0, 10.0, 0.0, 10.0), 1.0, None),
            (at(10.0, 10.0, 10.0, -5.0), 1.0, None),
            (at(f64::NAN, 0.0, 10.0, 10.0), 1.0, None),
            (at(0.0, 0.0, f64::INFINITY, 10.0), 1.0, None),
            (at(0.0, 0.0, 10.0, 10.0), f64::NAN, None),
            (at(0.0, 0.0, 10.0, 10.0), 0.0, None),
        ] {
            assert_eq!(within(rect, scale, page), lies, "{rect:?} {scale}");
        }
        assert_eq!(within(at(0.0, 0.0, 10.0, 10.0), 1.0, (0, 0)), None);
        assert_eq!(within(at(0.0, 0.0, 10.0, 10.0), 1.0, (-1, 5)), None);
    }

    /// What lies beside the view on the page stands beside it in the window,
    /// at any scale: no gap and no overlap.
    #[test]
    fn two_rectangles_that_meet_still_meet() {
        for scale in [1.0, 1.0417, 1.1, 1.25, 1.5, 1.75] {
            for x in [255.0, 256.3, 301.5] {
                let bar = within(at(0.0, 0.0, x, 500.0), scale, (3000, 2000)).expect("a bar");
                let view = within(at(x, 0.0, 700.0, 500.0), scale, (3000, 2000)).expect("a view");
                assert_eq!(bar.0 + bar.2, view.0, "{scale} {x}");
            }
        }
    }
}
