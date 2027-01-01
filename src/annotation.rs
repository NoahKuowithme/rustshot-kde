//! Annotation model: shapes in full-image pixel coordinates, an undo
//! stack, and rasterization onto an exported image.
//!
//! Shapes are stored in the frozen frame's pixel space. At export time the
//! selection is cropped first and shapes are rasterized with a translation
//! of (-crop.x, -crop.y), so changing the selection after annotating does
//! not move the marks relative to the underlying pixels.

use crate::geometry::{PointF, RectF};
use crate::image::Image;

#[derive(Debug, Clone, PartialEq)]
pub enum Shape {
    Rect {
        rect: RectF,
        color: [u8; 4],
        width: f32,
    },
    Ellipse {
        rect: RectF,
        color: [u8; 4],
        width: f32,
    },
    Line {
        from: PointF,
        to: PointF,
        color: [u8; 4],
        width: f32,
    },
    Arrow {
        from: PointF,
        to: PointF,
        color: [u8; 4],
        width: f32,
    },
    Pen {
        points: Vec<PointF>,
        color: [u8; 4],
        width: f32,
    },
    /// Translucent wide stroke (color alpha carries the translucency).
    Highlighter {
        points: Vec<PointF>,
        color: [u8; 4],
        width: f32,
    },
    Pixelate {
        rect: RectF,
        block: u32,
    },
    /// Text label; `pos` is the top-left of the first line, `size` the
    /// font size in image pixels. Rasterized with the system CJK font.
    Text {
        pos: PointF,
        text: String,
        color: [u8; 4],
        size: f32,
    },
}

#[derive(Debug, Default)]
pub struct AnnotationStack {
    shapes: Vec<Shape>,
    redo_stack: Vec<Shape>,
}

impl AnnotationStack {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, shape: Shape) {
        self.shapes.push(shape);
        self.redo_stack.clear();
    }

    pub fn undo(&mut self) -> Option<Shape> {
        let shape = self.shapes.pop()?;
        self.redo_stack.push(shape.clone());
        Some(shape)
    }

    pub fn redo(&mut self) -> Option<Shape> {
        let shape = self.redo_stack.pop()?;
        self.shapes.push(shape.clone());
        Some(shape)
    }

    pub fn can_undo(&self) -> bool {
        !self.shapes.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    /// Delete all annotations (the toolbar trash button).
    pub fn clear(&mut self) {
        self.shapes.clear();
        self.redo_stack.clear();
    }

    #[allow(dead_code)]
    pub fn is_empty(&self) -> bool {
        self.shapes.is_empty()
    }

    #[allow(dead_code)]
    pub fn len(&self) -> usize {
        self.shapes.len()
    }

    pub fn shapes(&self) -> &[Shape] {
        &self.shapes
    }

    /// Draw all shapes onto `img`, translating coordinates by
    /// (`offset_x`, `offset_y`) — pass (-crop.x, -crop.y) for a cropped
    /// export, (0, 0) for a full-frame export. `font_bytes` is the system
    /// CJK font used for text shapes; without it text shapes are skipped
    /// (the overlay disables the text tool in that case, so this should
    /// not happen in practice).
    pub fn rasterize(
        &self,
        img: &mut Image,
        offset_x: f32,
        offset_y: f32,
        font_bytes: Option<&[u8]>,
    ) {
        for shape in &self.shapes {
            rasterize_shape(img, shape, offset_x, offset_y, font_bytes);
        }
    }
}

fn stamp(img: &mut Image, cx: f32, cy: f32, radius: f32, color: [u8; 4]) {
    let r = radius.max(0.5);
    let x0 = (cx - r).floor() as i32;
    let x1 = (cx + r).ceil() as i32;
    let y0 = (cy - r).floor() as i32;
    let y1 = (cy + r).ceil() as i32;
    for y in y0..=y1 {
        for x in x0..=x1 {
            let dx = x as f32 + 0.5 - cx;
            let dy = y as f32 + 0.5 - cy;
            if dx * dx + dy * dy <= r * r {
                img.blend_pixel(x, y, color);
            }
        }
    }
}

/// Like `draw_line`, but each pixel is blended at most once across the
/// whole stroke, so a translucent highlighter does not darken where its
/// stamps overlap.
fn draw_line_once(
    img: &mut Image,
    a: PointF,
    b: PointF,
    width: f32,
    color: [u8; 4],
    visited: &mut std::collections::HashSet<(i32, i32)>,
) {
    let dist = ((b.x - a.x).powi(2) + (b.y - a.y).powi(2)).sqrt();
    // Cap steps: degenerate/huge coordinates must not hang export.
    let steps = ((dist / (width.max(1.0) * 0.4)).ceil().max(1.0) as usize).min(200_000);
    let r = (width / 2.0).max(0.5);
    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        let cx = a.x + (b.x - a.x) * t;
        let cy = a.y + (b.y - a.y) * t;
        let x0 = (cx - r).floor() as i32;
        let x1 = (cx + r).ceil() as i32;
        let y0 = (cy - r).floor() as i32;
        let y1 = (cy + r).ceil() as i32;
        for y in y0..=y1 {
            for x in x0..=x1 {
                let dx = x as f32 + 0.5 - cx;
                let dy = y as f32 + 0.5 - cy;
                if dx * dx + dy * dy <= r * r && visited.insert((x, y)) {
                    img.blend_pixel(x, y, color);
                }
            }
        }
    }
}

fn draw_line(img: &mut Image, a: PointF, b: PointF, width: f32, color: [u8; 4]) {
    let dist = ((b.x - a.x).powi(2) + (b.y - a.y).powi(2)).sqrt();
    let steps = ((dist / (width.max(1.0) * 0.4)).ceil().max(1.0) as usize).min(200_000);
    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        stamp(
            img,
            a.x + (b.x - a.x) * t,
            a.y + (b.y - a.y) * t,
            width / 2.0,
            color,
        );
    }
}

fn rasterize_text(
    img: &mut Image,
    pos: PointF,
    text: &str,
    color: [u8; 4],
    size: f32,
    font_bytes: Option<&[u8]>,
) {
    use ab_glyph::{Font, FontRef, Glyph, PxScale, ScaleFont};
    let Some(bytes) = font_bytes else { return };
    let Ok(font) = FontRef::try_from_slice_and_index(bytes, 0) else {
        return;
    };
    let scaled = font.as_scaled(PxScale::from(size.max(8.0)));
    let mut caret_x = pos.x;
    let baseline_y = pos.y + scaled.ascent();
    let mut prev: Option<Glyph> = None;
    for ch in text.chars() {
        if ch == '\n' {
            break; // single-line labels only
        }
        let glyph = scaled.scaled_glyph(ch);
        if let Some(prev_glyph) = prev.take() {
            caret_x += scaled.kern(prev_glyph.id, glyph.id);
        }
        let mut glyph = glyph;
        glyph.position = ab_glyph::point(caret_x, baseline_y);
        if let Some(outlined) = font.outline_glyph(glyph.clone()) {
            let bounds = outlined.px_bounds();
            outlined.draw(|gx, gy, coverage| {
                if coverage <= 0.0 {
                    return;
                }
                let alpha = (color[3] as f32 * coverage).round() as u8;
                img.blend_pixel(
                    bounds.min.x as i32 + gx as i32,
                    bounds.min.y as i32 + gy as i32,
                    [color[0], color[1], color[2], alpha],
                );
            });
        }
        caret_x += scaled.h_advance(glyph.id);
        prev = Some(glyph);
    }
}

fn rasterize_shape(img: &mut Image, shape: &Shape, ox: f32, oy: f32, font_bytes: Option<&[u8]>) {
    let tr = |p: PointF| PointF::new(p.x + ox, p.y + oy);
    match shape {
        Shape::Rect { rect, color, width } => {
            let tl = tr(PointF::new(rect.x, rect.y));
            let trc = tr(PointF::new(rect.right(), rect.y));
            let br = tr(PointF::new(rect.right(), rect.bottom()));
            let bl = tr(PointF::new(rect.x, rect.bottom()));
            draw_line(img, tl, trc, *width, *color);
            draw_line(img, trc, br, *width, *color);
            draw_line(img, br, bl, *width, *color);
            draw_line(img, bl, tl, *width, *color);
        }
        Shape::Arrow {
            from,
            to,
            color,
            width,
        } => {
            let a = tr(*from);
            let b = tr(*to);
            draw_line(img, a, b, *width, *color);
            // Arrow head: two short lines at +/- 150 degrees from direction.
            let angle = (b.y - a.y).atan2(b.x - a.x);
            let head = (width * 4.0).max(10.0);
            for sign in [1.0f32, -1.0] {
                let ha = angle + sign * std::f32::consts::PI * 5.0 / 6.0;
                let tip = PointF::new(b.x + head * ha.cos(), b.y + head * ha.sin());
                draw_line(img, b, tip, *width, *color);
            }
        }
        Shape::Pen {
            points,
            color,
            width,
        } => {
            if points.len() == 1 {
                let p = tr(points[0]);
                stamp(img, p.x, p.y, width / 2.0, *color);
            }
            for pair in points.windows(2) {
                draw_line(img, tr(pair[0]), tr(pair[1]), *width, *color);
            }
        }
        Shape::Ellipse { rect, color, width } => {
            let cx = rect.x + ox + rect.w / 2.0;
            let cy = rect.y + oy + rect.h / 2.0;
            let rx = (rect.w / 2.0).max(1.0);
            let ry = (rect.h / 2.0).max(1.0);
            // Enough segments that stamps overlap along the perimeter.
            let perimeter = std::f32::consts::PI * (rx + ry);
            let steps = ((perimeter / (width.max(1.0) * 0.4)).ceil() as usize).clamp(24, 4096);
            let mut prev = PointF::new(cx + rx, cy);
            for i in 1..=steps {
                let t = i as f32 / steps as f32 * std::f32::consts::TAU;
                let p = PointF::new(cx + rx * t.cos(), cy + ry * t.sin());
                draw_line(img, prev, p, *width, *color);
                prev = p;
            }
        }
        Shape::Line {
            from,
            to,
            color,
            width,
        } => {
            draw_line(img, tr(*from), tr(*to), *width, *color);
        }
        Shape::Highlighter {
            points,
            color,
            width,
        } => {
            let mut visited = std::collections::HashSet::new();
            if points.len() == 1 {
                let p = tr(points[0]);
                draw_line_once(img, p, p, *width, *color, &mut visited);
            }
            for pair in points.windows(2) {
                draw_line_once(img, tr(pair[0]), tr(pair[1]), *width, *color, &mut visited);
            }
        }
        Shape::Pixelate { rect, block } => {
            let shifted = RectF::new(rect.x + ox, rect.y + oy, rect.w, rect.h);
            img.pixelate(shifted.to_pixel_rect(), *block);
        }
        Shape::Text {
            pos,
            text,
            color,
            size,
        } => {
            rasterize_text(img, tr(*pos), text, *color, *size, font_bytes);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RED: [u8; 4] = [255, 0, 0, 255];

    #[test]
    fn undo_pops_in_reverse_order() {
        let mut stack = AnnotationStack::new();
        assert!(stack.is_empty());
        stack.push(Shape::Rect {
            rect: RectF::new(0.0, 0.0, 10.0, 10.0),
            color: RED,
            width: 2.0,
        });
        stack.push(Shape::Pen {
            points: vec![PointF::new(1.0, 1.0)],
            color: RED,
            width: 2.0,
        });
        assert_eq!(stack.len(), 2);
        assert!(matches!(stack.undo(), Some(Shape::Pen { .. })));
        assert!(matches!(stack.undo(), Some(Shape::Rect { .. })));
        assert!(stack.undo().is_none());
    }

    #[test]
    fn rect_outline_drawn_interior_untouched() {
        let mut img = Image::new(40, 40);
        let mut stack = AnnotationStack::new();
        stack.push(Shape::Rect {
            rect: RectF::new(10.0, 10.0, 20.0, 20.0),
            color: RED,
            width: 2.0,
        });
        stack.rasterize(&mut img, 0.0, 0.0, None);
        assert_eq!(img.pixel(10, 20)[0], 255, "left edge should be red");
        assert_eq!(img.pixel(20, 20), [0, 0, 0, 0], "interior stays empty");
    }

    #[test]
    fn rasterize_with_crop_offset() {
        // Shape at full-image (110,110); crop origin (100,100) -> lands (10,10).
        let mut img = Image::new(40, 40);
        let mut stack = AnnotationStack::new();
        stack.push(Shape::Pen {
            points: vec![PointF::new(110.0, 110.0)],
            color: RED,
            width: 3.0,
        });
        stack.rasterize(&mut img, -100.0, -100.0, None);
        assert_eq!(img.pixel(10, 10)[0], 255);
    }

    #[test]
    fn arrow_draws_shaft_and_head() {
        let mut img = Image::new(60, 40);
        let mut stack = AnnotationStack::new();
        stack.push(Shape::Arrow {
            from: PointF::new(5.0, 20.0),
            to: PointF::new(50.0, 20.0),
            color: RED,
            width: 2.0,
        });
        stack.rasterize(&mut img, 0.0, 0.0, None);
        assert_eq!(img.pixel(25, 20)[0], 255, "shaft");
        assert_eq!(img.pixel(49, 20)[0], 255, "tip");
        // Head wings spread vertically near the tip.
        let wing = (10..30).any(|y| img.pixel(42, y)[0] == 255 && y != 20);
        assert!(wing, "arrow head wing should be drawn");
    }

    #[test]
    fn pixelate_shape_flattens_region() {
        let mut img = Image::new(16, 16);
        for y in 0..16 {
            for x in 0..16 {
                img.set_pixel(x, y, [(x * 16) as u8, (y * 16) as u8, 0, 255]);
            }
        }
        let mut stack = AnnotationStack::new();
        stack.push(Shape::Pixelate {
            rect: RectF::new(0.0, 0.0, 16.0, 16.0),
            block: 16,
        });
        stack.rasterize(&mut img, 0.0, 0.0, None);
        assert_eq!(img.pixel(0, 0), img.pixel(15, 15));
    }

    #[test]
    fn redo_and_clear() {
        let mut stack = AnnotationStack::new();
        stack.push(Shape::Line {
            from: PointF::new(0.0, 0.0),
            to: PointF::new(5.0, 5.0),
            color: RED,
            width: 2.0,
        });
        assert!(stack.can_undo() && !stack.can_redo());
        stack.undo();
        assert!(!stack.can_undo() && stack.can_redo());
        stack.redo();
        assert_eq!(stack.len(), 1);
        // A fresh push invalidates the redo stack.
        stack.undo();
        stack.push(Shape::Line {
            from: PointF::new(1.0, 1.0),
            to: PointF::new(2.0, 2.0),
            color: RED,
            width: 2.0,
        });
        assert!(!stack.can_redo());
        stack.clear();
        assert!(stack.is_empty() && !stack.can_undo() && !stack.can_redo());
    }

    #[test]
    fn ellipse_outline_drawn_center_untouched() {
        let mut img = Image::new(60, 40);
        let mut stack = AnnotationStack::new();
        stack.push(Shape::Ellipse {
            rect: RectF::new(10.0, 5.0, 40.0, 30.0),
            color: RED,
            width: 2.0,
        });
        stack.rasterize(&mut img, 0.0, 0.0, None);
        assert_eq!(img.pixel(50, 20)[0], 255, "rightmost point of ellipse");
        assert_eq!(img.pixel(30, 5)[0], 255, "topmost point of ellipse");
        assert_eq!(img.pixel(30, 20), [0, 0, 0, 0], "center stays empty");
    }

    #[test]
    fn line_and_highlighter_alpha() {
        let mut img = Image::new(40, 40);
        for y in 0..40 {
            for x in 0..40 {
                img.set_pixel(x, y, [255, 255, 255, 255]);
            }
        }
        let mut stack = AnnotationStack::new();
        stack.push(Shape::Line {
            from: PointF::new(2.0, 2.0),
            to: PointF::new(38.0, 2.0),
            color: RED,
            width: 2.0,
        });
        stack.push(Shape::Highlighter {
            points: vec![PointF::new(5.0, 20.0), PointF::new(35.0, 20.0)],
            color: [255, 255, 0, 100],
            width: 10.0,
        });
        stack.rasterize(&mut img, 0.0, 0.0, None);
        assert_eq!(img.pixel(20, 2)[0], 255, "line drawn");
        let hl = img.pixel(20, 20);
        assert!(
            hl[2] < 255 && hl[2] > 100,
            "highlighter is translucent: {hl:?}"
        );
    }

    #[test]
    fn text_without_font_is_skipped_not_panic() {
        let mut img = Image::new(40, 40);
        let mut stack = AnnotationStack::new();
        stack.push(Shape::Text {
            pos: PointF::new(2.0, 2.0),
            text: "test".to_string(),
            color: RED,
            size: 20.0,
        });
        stack.rasterize(&mut img, 0.0, 0.0, None);
        stack.rasterize(&mut img, 0.0, 0.0, Some(b"not a font"));
    }

    #[test]
    fn out_of_bounds_shape_does_not_panic() {
        let mut img = Image::new(10, 10);
        let mut stack = AnnotationStack::new();
        stack.push(Shape::Rect {
            rect: RectF::new(-50.0, -50.0, 30.0, 30.0),
            color: RED,
            width: 4.0,
        });
        stack.rasterize(&mut img, 0.0, 0.0, None);
    }

    #[test]
    fn all_shapes_far_out_of_bounds_do_not_panic() {
        // Every shape type placed far outside a tiny export (e.g.
        // annotated, then selection moved/shrunk before copying).
        let mut img = Image::new(8, 8);
        let mut stack = AnnotationStack::new();
        stack.push(Shape::Ellipse {
            rect: RectF::new(-500.0, 400.0, 200.0, 100.0),
            color: RED,
            width: 3.0,
        });
        stack.push(Shape::Line {
            from: PointF::new(-1000.0, -1000.0),
            to: PointF::new(1000.0, 1000.0),
            color: RED,
            width: 2.0,
        });
        stack.push(Shape::Arrow {
            from: PointF::new(500.0, -500.0),
            to: PointF::new(-500.0, 500.0),
            color: RED,
            width: 2.0,
        });
        stack.push(Shape::Pen {
            points: vec![PointF::new(-100.0, 50.0), PointF::new(100.0, -50.0)],
            color: RED,
            width: 3.0,
        });
        stack.push(Shape::Highlighter {
            points: vec![PointF::new(50.0, 50.0), PointF::new(-50.0, -50.0)],
            color: [255, 255, 0, 100],
            width: 12.0,
        });
        stack.push(Shape::Pixelate {
            rect: RectF::new(100.0, 100.0, 50.0, 50.0),
            block: 8,
        });
        stack.push(Shape::Text {
            pos: PointF::new(-200.0, -200.0),
            text: "outside".to_string(),
            color: RED,
            size: 24.0,
        });
        stack.rasterize(&mut img, -1000.0, -1000.0, None);
        stack.rasterize(&mut img, 0.0, 0.0, None);
    }
}
