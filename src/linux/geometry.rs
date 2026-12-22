//! Pure screen geometry for the X11 backend (no connection needed, so it can be tested).

use x11rb::protocol::xproto::Rectangle;

/// `right` and `bottom` are exclusive.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    fn intersect(self, o: Rect) -> Option<Rect> {
        let r = Rect {
            left: self.left.max(o.left),
            top: self.top.max(o.top),
            right: self.right.min(o.right),
            bottom: self.bottom.min(o.bottom),
        };
        (r.left < r.right && r.top < r.bottom).then_some(r)
    }

    /// Squared distance from the point to the rectangle (0 inside).
    fn distance(self, x: i32, y: i32) -> i64 {
        let dx = (self.left - x).max(x - (self.right - 1)).max(0) as i64;
        let dy = (self.top - y).max(y - (self.bottom - 1)).max(0) as i64;
        dx * dx + dy * dy
    }
}

/// The monitor containing the point, or else the closest one.
pub fn nearest(monitors: &[Rect], x: i32, y: i32) -> Option<Rect> {
    monitors.iter().copied().min_by_key(|m| m.distance(x, y))
}

/// The part of `monitor` not covered by panels.
///
/// `workarea` is `_NET_WORKAREA`, a single rectangle for the whole X screen. `struts` are the
/// `_NET_WM_STRUT_PARTIAL` values of panel windows, measured from the edges of the X screen
/// (`screen_w` x `screen_h`), in the property's own order.
pub fn work_area(monitor: Rect, workarea: Option<Rect>, struts: &[[u32; 12]], screen_w: i32, screen_h: i32) -> Rect {
    let mut r = workarea.and_then(|w| monitor.intersect(w)).unwrap_or(monitor);
    for s in struts {
        let [left, right, top, bottom, ly0, ly1, ry0, ry1, tx0, tx1, bx0, bx1] = s.map(|v| v as i32);
        // does the panel's span (inclusive end) overlap this monitor on the other axis?
        let in_x = |a: i32, b: i32| a < monitor.right && b >= monitor.left;
        let in_y = |a: i32, b: i32| a < monitor.bottom && b >= monitor.top;
        // apply a strut only if it cuts into this monitor without swallowing it
        if bottom > 0 && in_x(bx0, bx1) && screen_h - bottom > monitor.top {
            r.bottom = r.bottom.min(screen_h - bottom);
        }
        if top > 0 && in_x(tx0, tx1) && top < monitor.bottom {
            r.top = r.top.max(top);
        }
        if left > 0 && in_y(ly0, ly1) && left < monitor.right {
            r.left = r.left.max(left);
        }
        if right > 0 && in_y(ry0, ry1) && screen_w - right > monitor.left {
            r.right = r.right.min(screen_w - right);
        }
    }
    r
}

/// Rectangles covering every pixel whose alpha is at least `min_alpha`: one per horizontal run,
/// with identical runs on consecutive rows merged.
pub fn opaque_rects(pixels: &[u32], w: usize, min_alpha: u32) -> Vec<Rectangle> {
    let mut done: Vec<Rectangle> = Vec::new();
    let mut open: Vec<Rectangle> = Vec::new(); // runs that reach the previous row
    for (y, row) in pixels.chunks(w.max(1)).enumerate() {
        let mut next = Vec::new();
        let mut x = 0;
        while x < row.len() {
            if row[x] >> 24 < min_alpha {
                x += 1;
                continue;
            }
            let start = x;
            while x < row.len() && row[x] >> 24 >= min_alpha {
                x += 1;
            }
            let (rx, width) = (start as i16, (x - start) as u16);
            match open.iter().position(|r| r.x == rx && r.width == width) {
                Some(i) => {
                    let mut r = open.swap_remove(i);
                    r.height += 1;
                    next.push(r);
                }
                None => next.push(Rectangle { x: rx, y: y as i16, width, height: 1 }),
            }
        }
        done.append(&mut open);
        open = next;
    }
    done.append(&mut open);
    done
}

/// `Xft.dpi` from the X resource database, as a scale factor.
pub fn scale_from_resources(resources: &str) -> Option<f32> {
    let dpi: f32 = resources.lines().find_map(|l| l.strip_prefix("Xft.dpi:"))?.trim().parse().ok()?;
    (dpi > 0.0).then(|| (dpi / 96.0).clamp(0.5, 4.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    const LEFT: Rect = Rect { left: 0, top: 0, right: 1920, bottom: 1080 };
    const RIGHT: Rect = Rect { left: 1920, top: 0, right: 3200, bottom: 720 };

    #[test]
    fn picks_the_nearest_monitor() {
        assert_eq!(nearest(&[LEFT, RIGHT], 10, 10), Some(LEFT));
        assert_eq!(nearest(&[LEFT, RIGHT], 2500, 900), Some(RIGHT));
        assert_eq!(nearest(&[], 0, 0), None);
    }

    #[test]
    fn a_panel_only_shrinks_its_own_monitor() {
        // 40 px bottom panel on the shorter right-hand monitor: screen is 1080 high
        let strut = [0, 0, 0, 400, 0, 0, 0, 0, 0, 0, 1920, 3199];
        assert_eq!(work_area(LEFT, None, &[strut], 3200, 1080), LEFT);
        assert_eq!(work_area(RIGHT, None, &[strut], 3200, 1080).bottom, 680);
    }

    #[test]
    fn workarea_applies_without_struts() {
        let area = Rect { left: 0, top: 32, right: 3200, bottom: 1080 };
        assert_eq!(work_area(LEFT, Some(area), &[], 3200, 1080).top, 32);
    }

    #[test]
    fn rects_follow_the_opaque_pixels() {
        const O: u32 = 0xFF00_0000;
        let px = [0, O, O, 0, /**/ 0, O, O, 0, /**/ O, 0, 0, O];
        let mut got: Vec<_> = opaque_rects(&px, 4, 1).iter().map(|r| (r.x, r.y, r.width, r.height)).collect();
        got.sort();
        assert_eq!(got, [(0, 2, 1, 1), (1, 0, 2, 2), (3, 2, 1, 1)]);
    }

    #[test]
    fn reads_xft_dpi() {
        assert_eq!(scale_from_resources("Xcursor.size:\t24\nXft.dpi:\t192\n"), Some(2.0));
        assert_eq!(scale_from_resources("nothing"), None);
    }
}
