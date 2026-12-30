//! Geometry of the floating compose window: moving and resizing it by its
//! edges without ever losing it outside the browser window. All in CSS pixels.

/// Small enough to sit beside the list, large enough to keep Send in view.
pub const MIN_W: f64 = 400.0;
pub const MIN_H: f64 = 460.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

/// Like `clamp`, but the lower bound wins (instead of a panic) when the
/// browser window is too small for both.
fn between(v: f64, lo: f64, hi: f64) -> f64 {
    v.min(hi).max(lo)
}

impl Frame {
    /// Moved by (dx, dy), kept whole inside the browser window.
    pub fn moved(self, dx: f64, dy: f64, view: (f64, f64)) -> Frame {
        Frame { x: between(self.x + dx, 0.0, view.0 - self.w), y: between(self.y + dy, 0.0, view.1 - self.h), ..self }
    }

    /// Resized by dragging `edge` ("n", "se", …) by (dx, dy). The opposite
    /// edge stays where it is.
    pub fn resized(self, edge: &str, dx: f64, dy: f64, view: (f64, f64)) -> Frame {
        let (mut left, mut top, mut right, mut bottom) = (self.x, self.y, self.x + self.w, self.y + self.h);
        if edge.contains('w') {
            left = between((left + dx).min(right - MIN_W), 0.0, f64::MAX);
        }
        if edge.contains('e') {
            right = between(right + dx, left + MIN_W, view.0);
        }
        if edge.contains('n') {
            top = between((top + dy).min(bottom - MIN_H), 0.0, f64::MAX);
        }
        if edge.contains('s') {
            bottom = between(bottom + dy, top + MIN_H, view.1);
        }
        Frame { x: left, y: top, w: right - left, h: bottom - top }
    }

    /// The frame as it fits a browser window that may have become smaller.
    pub fn fitted(self, view: (f64, f64)) -> Frame {
        Frame { w: self.w.min(view.0), h: self.h.min(view.1), ..self }.moved(0.0, 0.0, view)
    }

    /// For saving as a preference: "x,y,w,h".
    pub fn to_pref(self) -> String {
        format!("{},{},{},{}", self.x.round(), self.y.round(), self.w.round(), self.h.round())
    }

    pub fn from_pref(s: &str) -> Option<Frame> {
        let v: Vec<f64> = s.split(',').map(|p| p.parse().ok().filter(|n: &f64| n.is_finite())).collect::<Option<_>>()?;
        match v[..] {
            [x, y, w, h] => Some(Frame { x, y, w: w.max(MIN_W), h: h.max(MIN_H) }),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VIEW: (f64, f64) = (1200.0, 800.0);
    const F: Frame = Frame { x: 100.0, y: 100.0, w: 600.0, h: 500.0 };

    #[test]
    fn moves_but_stays_inside() {
        assert_eq!(F.moved(50.0, -20.0, VIEW), Frame { x: 150.0, y: 80.0, ..F });
        assert_eq!(F.moved(-500.0, 5000.0, VIEW), Frame { x: 0.0, y: 300.0, ..F });
    }

    #[test]
    fn resizes_from_each_side() {
        assert_eq!(F.resized("se", 40.0, 60.0, VIEW), Frame { w: 640.0, h: 560.0, ..F });
        assert_eq!(F.resized("nw", -40.0, 30.0, VIEW), Frame { x: 60.0, y: 130.0, w: 640.0, h: 470.0 });
        assert_eq!(F.resized("n", 40.0, 0.0, VIEW), F);
    }

    #[test]
    fn resizing_stops_at_the_smallest_size_and_the_borders() {
        // The opposite edge must not be pushed along.
        assert_eq!(F.resized("w", 5000.0, 0.0, VIEW), Frame { x: 700.0 - MIN_W, w: MIN_W, ..F });
        assert_eq!(F.resized("s", 0.0, -5000.0, VIEW), Frame { h: MIN_H, ..F });
        assert_eq!(F.resized("nw", -5000.0, -5000.0, VIEW), Frame { x: 0.0, y: 0.0, w: 700.0, h: 600.0 });
        assert_eq!(F.resized("se", 5000.0, 5000.0, VIEW), Frame { w: 1100.0, h: 700.0, ..F });
    }

    #[test]
    fn fits_a_smaller_browser_window() {
        assert_eq!(F.fitted((650.0, 550.0)), Frame { x: 50.0, y: 50.0, ..F });
        assert_eq!(F.fitted((500.0, 300.0)), Frame { x: 0.0, y: 0.0, w: 500.0, h: 300.0 });
        assert_eq!(F.fitted(VIEW), F);
    }

    #[test]
    fn preference_round_trip() {
        assert_eq!(Frame::from_pref(&F.to_pref()), Some(F));
        for bad in ["", "1,2,3", "1,2,3,x", "1,2,NaN,4", "1,2,3,4,5"] {
            assert_eq!(Frame::from_pref(bad), None, "{bad}");
        }
    }
}
