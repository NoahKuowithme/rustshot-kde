//! Coordinate conversion core: logical (compositor) space <-> physical pixels.
//!
//! KWin reports window/output geometry in logical pixels. With fractional
//! scaling (e.g. 1.1 on one monitor, 1.3 on another) a logical rectangle
//! maps to a different number of physical pixels per monitor, and outputs
//! may sit at non-zero (even negative) logical offsets. All conversions the
//! overlay needs live here so they can be unit-tested without a desktop.

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PointF {
    pub x: f32,
    pub y: f32,
}

impl PointF {
    pub fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RectF {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl RectF {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    /// Rectangle spanned by two opposite corners, in any drag direction.
    pub fn from_corners(a: PointF, b: PointF) -> Self {
        Self {
            x: a.x.min(b.x),
            y: a.y.min(b.y),
            w: (a.x - b.x).abs(),
            h: (a.y - b.y).abs(),
        }
    }

    pub fn right(&self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }

    pub fn contains(&self, p: PointF) -> bool {
        p.x >= self.x && p.x <= self.right() && p.y >= self.y && p.y <= self.bottom()
    }

    /// Intersect with `bounds`; returns None when nothing overlaps.
    pub fn clamped_to(&self, bounds: RectF) -> Option<RectF> {
        let x = self.x.max(bounds.x);
        let y = self.y.max(bounds.y);
        let right = self.right().min(bounds.right());
        let bottom = self.bottom().min(bounds.bottom());
        if right <= x || bottom <= y {
            None
        } else {
            Some(RectF::new(x, y, right - x, bottom - y))
        }
    }

    /// Convert to an integer pixel rectangle: floor the origin, ceil the
    /// far edge, so the pixel rect always covers the float rect.
    pub fn to_pixel_rect(self) -> PixelRect {
        let x = self.x.floor() as i32;
        let y = self.y.floor() as i32;
        let right = self.right().ceil() as i32;
        let bottom = self.bottom().ceil() as i32;
        PixelRect {
            x,
            y,
            w: (right - x).max(0) as u32,
            h: (bottom - y).max(0) as u32,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PixelRect {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}

impl PixelRect {
    /// Clamp into an image of `img_w` x `img_h`; None when fully outside.
    pub fn clamped_to_image(&self, img_w: u32, img_h: u32) -> Option<PixelRect> {
        let x = self.x.max(0);
        let y = self.y.max(0);
        let right = (self.x + self.w as i32).min(img_w as i32);
        let bottom = (self.y + self.h as i32).min(img_h as i32);
        if right <= x || bottom <= y {
            None
        } else {
            Some(PixelRect {
                x,
                y,
                w: (right - x) as u32,
                h: (bottom - y) as u32,
            })
        }
    }
}

/// The eight selection resize handles (corners + edge midpoints).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Handle {
    TopLeft,
    Top,
    TopRight,
    Right,
    BottomRight,
    Bottom,
    BottomLeft,
    Left,
}

pub const ALL_HANDLES: [Handle; 8] = [
    Handle::TopLeft,
    Handle::Top,
    Handle::TopRight,
    Handle::Right,
    Handle::BottomRight,
    Handle::Bottom,
    Handle::BottomLeft,
    Handle::Left,
];

impl Handle {
    /// Center of this handle on `rect` (same coordinate space as `rect`).
    pub fn position(self, rect: RectF) -> PointF {
        let cx = rect.x + rect.w / 2.0;
        let cy = rect.y + rect.h / 2.0;
        match self {
            Handle::TopLeft => PointF::new(rect.x, rect.y),
            Handle::Top => PointF::new(cx, rect.y),
            Handle::TopRight => PointF::new(rect.right(), rect.y),
            Handle::Right => PointF::new(rect.right(), cy),
            Handle::BottomRight => PointF::new(rect.right(), rect.bottom()),
            Handle::Bottom => PointF::new(cx, rect.bottom()),
            Handle::BottomLeft => PointF::new(rect.x, rect.bottom()),
            Handle::Left => PointF::new(rect.x, cy),
        }
    }
}

/// Which handle (if any) is within `radius` of `p` on `rect`.
pub fn hit_handle(rect: RectF, p: PointF, radius: f32) -> Option<Handle> {
    ALL_HANDLES.into_iter().find(|h| {
        let c = h.position(rect);
        (p.x - c.x).abs() <= radius && (p.y - c.y).abs() <= radius
    })
}

/// Move `rect` by (dx, dy), clamped so it stays fully inside `bounds`.
pub fn move_rect_clamped(rect: RectF, dx: f32, dy: f32, bounds: RectF) -> RectF {
    let max_x = (bounds.right() - rect.w).max(bounds.x);
    let max_y = (bounds.bottom() - rect.h).max(bounds.y);
    RectF::new(
        (rect.x + dx).clamp(bounds.x, max_x),
        (rect.y + dy).clamp(bounds.y, max_y),
        rect.w,
        rect.h,
    )
}

/// Resize `rect` by dragging `handle` to point `to`, keeping the opposite
/// edge/corner fixed, enforcing a minimum size, and clamping to `bounds`.
/// Dragging a handle past the opposite edge stops at the minimum size
/// instead of flipping the rectangle.
pub fn resize_rect(rect: RectF, handle: Handle, to: PointF, bounds: RectF, min_size: f32) -> RectF {
    let mut left = rect.x;
    let mut top = rect.y;
    let mut right = rect.right();
    let mut bottom = rect.bottom();
    match handle {
        Handle::TopLeft => {
            left = to.x;
            top = to.y;
        }
        Handle::Top => top = to.y,
        Handle::TopRight => {
            right = to.x;
            top = to.y;
        }
        Handle::Right => right = to.x,
        Handle::BottomRight => {
            right = to.x;
            bottom = to.y;
        }
        Handle::Bottom => bottom = to.y,
        Handle::BottomLeft => {
            left = to.x;
            bottom = to.y;
        }
        Handle::Left => left = to.x,
    }
    // Clamp moving edges into bounds first, then enforce minimum size by
    // pulling the moving edge back (never moving the fixed edge).
    left = left.clamp(bounds.x, bounds.right());
    right = right.clamp(bounds.x, bounds.right());
    top = top.clamp(bounds.y, bounds.bottom());
    bottom = bottom.clamp(bounds.y, bounds.bottom());
    if right - left < min_size {
        match handle {
            Handle::Left | Handle::TopLeft | Handle::BottomLeft => left = right - min_size,
            _ => right = left + min_size,
        }
    }
    if bottom - top < min_size {
        match handle {
            Handle::Top | Handle::TopLeft | Handle::TopRight => top = bottom - min_size,
            _ => bottom = top + min_size,
        }
    }
    RectF::new(left, top, right - left, bottom - top)
}

/// Top-left position for the action bar attached to a selection: below the
/// selection when it fits, above it otherwise, horizontally clamped to the
/// screen. All values in display coordinates.
pub fn action_bar_pos(selection: RectF, bar_w: f32, bar_h: f32, screen: RectF, gap: f32) -> PointF {
    let below_y = selection.bottom() + gap;
    let y = if below_y + bar_h <= screen.bottom() {
        below_y
    } else {
        (selection.y - gap - bar_h).max(screen.y)
    };
    let max_x = (screen.right() - bar_w).max(screen.x);
    let x = selection.x.clamp(screen.x, max_x);
    PointF::new(x, y)
}

/// One output in logical coordinates plus its fractional scale factor.
/// Exercised by unit tests now; the overlay's multi-monitor path will use
/// it once per-output capture lands, hence the dead-code allowance.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Monitor {
    pub logical: RectF,
    pub scale: f32,
}

#[allow(dead_code)]
impl Monitor {
    pub fn physical_size(&self) -> (u32, u32) {
        (
            (self.logical.w * self.scale).round() as u32,
            (self.logical.h * self.scale).round() as u32,
        )
    }

    /// Logical point (virtual-desktop space) -> physical pixel inside this
    /// monitor's captured image.
    pub fn logical_to_physical(&self, p: PointF) -> PointF {
        PointF::new(
            (p.x - self.logical.x) * self.scale,
            (p.y - self.logical.y) * self.scale,
        )
    }

    /// Physical pixel inside this monitor's image -> logical point.
    pub fn physical_to_logical(&self, p: PointF) -> PointF {
        PointF::new(
            p.x / self.scale + self.logical.x,
            p.y / self.scale + self.logical.y,
        )
    }

    /// Logical selection rect -> pixel rect inside this monitor's image.
    pub fn logical_rect_to_pixels(&self, r: RectF) -> Option<PixelRect> {
        let clipped = r.clamped_to(self.logical)?;
        let tl = self.logical_to_physical(PointF::new(clipped.x, clipped.y));
        let br = self.logical_to_physical(PointF::new(clipped.right(), clipped.bottom()));
        RectF::from_corners(tl, br)
            .to_pixel_rect()
            .clamped_to_image(self.physical_size().0, self.physical_size().1)
    }
}

/// Largest rect with the image's aspect ratio that fits inside `avail`,
/// centered. Used to letterbox the frozen frame in the overlay canvas.
pub fn fit_rect(img_w: u32, img_h: u32, avail: RectF) -> RectF {
    if img_w == 0 || img_h == 0 || avail.w <= 0.0 || avail.h <= 0.0 {
        return RectF::new(avail.x, avail.y, 0.0, 0.0);
    }
    let scale = (avail.w / img_w as f32).min(avail.h / img_h as f32);
    let w = img_w as f32 * scale;
    let h = img_h as f32 * scale;
    RectF::new(
        avail.x + (avail.w - w) / 2.0,
        avail.y + (avail.h - h) / 2.0,
        w,
        h,
    )
}

/// Display (window) point -> image pixel point, given the rect the image
/// is drawn into. Returns None outside the drawn image.
pub fn display_to_image(p: PointF, drawn: RectF, img_w: u32, img_h: u32) -> Option<PointF> {
    if drawn.w <= 0.0 || drawn.h <= 0.0 || !drawn.contains(p) {
        return None;
    }
    Some(PointF::new(
        (p.x - drawn.x) / drawn.w * img_w as f32,
        (p.y - drawn.y) / drawn.h * img_h as f32,
    ))
}

/// Image pixel point -> display (window) point.
pub fn image_to_display(p: PointF, drawn: RectF, img_w: u32, img_h: u32) -> PointF {
    PointF::new(
        drawn.x + p.x / img_w.max(1) as f32 * drawn.w,
        drawn.y + p.y / img_h.max(1) as f32 * drawn.h,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dual_monitors() -> (Monitor, Monitor) {
        // Left: 2560x1440 panel at scale 1.3, logical origin (0,0).
        // Right: 2560x1440 panel at scale 1.1, placed right of the left one
        // in logical space, slightly higher (non-zero, negative y offset).
        let left = Monitor {
            logical: RectF::new(0.0, 0.0, 2560.0 / 1.3, 1440.0 / 1.3),
            scale: 1.3,
        };
        let right = Monitor {
            logical: RectF::new(2560.0 / 1.3, -120.0, 2560.0 / 1.1, 1440.0 / 1.1),
            scale: 1.1,
        };
        (left, right)
    }

    #[test]
    fn physical_size_uses_scale() {
        let (left, right) = dual_monitors();
        assert_eq!(left.physical_size(), (2560, 1440));
        assert_eq!(right.physical_size(), (2560, 1440));
    }

    #[test]
    fn logical_physical_roundtrip_both_scales() {
        let (left, right) = dual_monitors();
        for mon in [left, right] {
            let logical = PointF::new(mon.logical.x + 100.0, mon.logical.y + 50.0);
            let phys = mon.logical_to_physical(logical);
            let back = mon.physical_to_logical(phys);
            assert!((back.x - logical.x).abs() < 0.01);
            assert!((back.y - logical.y).abs() < 0.01);
        }
    }

    #[test]
    fn offset_monitor_origin_maps_to_zero() {
        let (_, right) = dual_monitors();
        let phys = right.logical_to_physical(PointF::new(right.logical.x, right.logical.y));
        assert_eq!(phys, PointF::new(0.0, 0.0));
    }

    #[test]
    fn same_logical_selection_more_pixels_at_higher_scale() {
        let (left, right) = dual_monitors();
        let sel_left = RectF::new(100.0, 100.0, 200.0, 100.0);
        let sel_right = RectF::new(
            right.logical.x + 100.0,
            right.logical.y + 100.0,
            200.0,
            100.0,
        );
        let pl = left.logical_rect_to_pixels(sel_left).unwrap();
        let pr = right.logical_rect_to_pixels(sel_right).unwrap();
        assert_eq!((pl.w, pl.h), (260, 130));
        // Right monitor's logical origin is fractional, so the covering
        // pixel rect may be one pixel wider than 200 * 1.1.
        assert!((220..=221).contains(&pr.w));
        assert_eq!(pr.h, 110);
        assert!(pl.w > pr.w);
    }

    #[test]
    fn selection_clipped_at_monitor_edge() {
        let (left, _) = dual_monitors();
        // Selection hanging off the left/top edges.
        let sel = RectF::new(-50.0, -20.0, 150.0, 120.0);
        let px = left.logical_rect_to_pixels(sel).unwrap();
        assert_eq!(px.x, 0);
        assert_eq!(px.y, 0);
        assert_eq!(px.w, 130); // 100 logical * 1.3
        assert_eq!(px.h, 130); // 100 logical * 1.3
    }

    #[test]
    fn selection_fully_outside_is_none() {
        let (left, _) = dual_monitors();
        let sel = RectF::new(-500.0, -500.0, 100.0, 100.0);
        assert!(left.logical_rect_to_pixels(sel).is_none());
    }

    #[test]
    fn from_corners_any_drag_direction() {
        let r = RectF::from_corners(PointF::new(300.0, 200.0), PointF::new(100.0, 50.0));
        assert_eq!(r, RectF::new(100.0, 50.0, 200.0, 150.0));
    }

    #[test]
    fn pixel_rect_covers_float_rect() {
        let px = RectF::new(10.2, 10.8, 20.1, 9.1).to_pixel_rect();
        assert_eq!(
            px,
            PixelRect {
                x: 10,
                y: 10,
                w: 21,
                h: 10
            }
        );
    }

    #[test]
    fn fit_rect_letterboxes_and_centers() {
        let drawn = fit_rect(2560, 1440, RectF::new(0.0, 40.0, 1280.0, 800.0));
        assert_eq!(drawn.w, 1280.0);
        assert_eq!(drawn.h, 720.0);
        assert_eq!(drawn.y, 80.0);
    }

    #[test]
    fn display_image_mapping_roundtrip() {
        let drawn = fit_rect(2560, 1440, RectF::new(0.0, 40.0, 1280.0, 800.0));
        let img_pt = PointF::new(1280.0, 720.0);
        let disp = image_to_display(img_pt, drawn, 2560, 1440);
        let back = display_to_image(disp, drawn, 2560, 1440).unwrap();
        assert!((back.x - img_pt.x).abs() < 0.01);
        assert!((back.y - img_pt.y).abs() < 0.01);
        // Letterbox area is outside the image.
        assert!(display_to_image(PointF::new(10.0, 45.0), drawn, 2560, 1440).is_none());
    }

    #[test]
    fn handle_positions_and_hit_test() {
        let sel = RectF::new(100.0, 50.0, 200.0, 100.0);
        assert_eq!(Handle::TopLeft.position(sel), PointF::new(100.0, 50.0));
        assert_eq!(Handle::Top.position(sel), PointF::new(200.0, 50.0));
        assert_eq!(Handle::BottomRight.position(sel), PointF::new(300.0, 150.0));
        assert_eq!(Handle::Left.position(sel), PointF::new(100.0, 100.0));
        assert_eq!(
            hit_handle(sel, PointF::new(303.0, 148.0), 8.0),
            Some(Handle::BottomRight)
        );
        assert_eq!(hit_handle(sel, PointF::new(200.0, 100.0), 8.0), None);
    }

    #[test]
    fn move_rect_clamps_to_bounds() {
        let bounds = RectF::new(0.0, 0.0, 1000.0, 800.0);
        let sel = RectF::new(100.0, 100.0, 200.0, 100.0);
        assert_eq!(
            move_rect_clamped(sel, 50.0, -30.0, bounds),
            RectF::new(150.0, 70.0, 200.0, 100.0)
        );
        // Shoving past the right/bottom edges stops flush with the bounds.
        assert_eq!(
            move_rect_clamped(sel, 5000.0, 5000.0, bounds),
            RectF::new(800.0, 700.0, 200.0, 100.0)
        );
        assert_eq!(
            move_rect_clamped(sel, -5000.0, -5000.0, bounds),
            RectF::new(0.0, 0.0, 200.0, 100.0)
        );
    }

    #[test]
    fn resize_by_corner_and_edge() {
        let bounds = RectF::new(0.0, 0.0, 1000.0, 800.0);
        let sel = RectF::new(100.0, 100.0, 200.0, 100.0);
        // Bottom-right corner dragged out.
        assert_eq!(
            resize_rect(
                sel,
                Handle::BottomRight,
                PointF::new(400.0, 260.0),
                bounds,
                8.0
            ),
            RectF::new(100.0, 100.0, 300.0, 160.0)
        );
        // Top edge dragged up: bottom stays fixed.
        assert_eq!(
            resize_rect(sel, Handle::Top, PointF::new(200.0, 40.0), bounds, 8.0),
            RectF::new(100.0, 40.0, 200.0, 160.0)
        );
        // Left edge dragged past the right edge: stops at min size, no flip.
        let r = resize_rect(sel, Handle::Left, PointF::new(900.0, 150.0), bounds, 8.0);
        assert_eq!(r, RectF::new(292.0, 100.0, 8.0, 100.0));
        // Dragging outside the image clamps to bounds.
        let r = resize_rect(sel, Handle::TopLeft, PointF::new(-50.0, -50.0), bounds, 8.0);
        assert_eq!(r, RectF::new(0.0, 0.0, 300.0, 200.0));
    }

    #[test]
    fn action_bar_below_then_above_and_clamped() {
        let screen = RectF::new(0.0, 0.0, 1920.0, 1080.0);
        // Plenty of room below.
        let sel = RectF::new(300.0, 200.0, 248.0, 127.0);
        assert_eq!(
            action_bar_pos(sel, 700.0, 44.0, screen, 8.0),
            PointF::new(300.0, 335.0)
        );
        // Selection near the bottom: bar flips above.
        let sel = RectF::new(300.0, 980.0, 248.0, 90.0);
        assert_eq!(
            action_bar_pos(sel, 700.0, 44.0, screen, 8.0),
            PointF::new(300.0, 928.0)
        );
        // Selection near the right edge: bar shifts left to fit.
        let sel = RectF::new(1700.0, 200.0, 200.0, 100.0);
        assert_eq!(
            action_bar_pos(sel, 700.0, 44.0, screen, 8.0),
            PointF::new(1220.0, 308.0)
        );
    }
}
