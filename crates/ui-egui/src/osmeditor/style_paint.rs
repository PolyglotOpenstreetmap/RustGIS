//! MapCSS paint only. Selection, hit testing and snapping stay in the editor canvas.
use egui::{Color32, Painter, Pos2, Stroke};
use rustgis_osm_editor::mapcss::{Style, Symbol};

fn rgba([r, g, b, a]: [u8; 4]) -> Color32 {
    Color32::from_rgba_unmultiplied(r, g, b, a)
}

pub(super) fn stroke(style: &Style<'_>, ink: Color32) -> Stroke {
    Stroke::new(style.width.unwrap_or(2.5), style.color.map(rgba).unwrap_or(ink).linear_multiply(style.opacity.unwrap_or(1.)))
}

pub(super) fn casing(style: &Style<'_>, stroke: Stroke) -> Option<Stroke> {
    let extra = style.casing_width.filter(|w| *w > 0.)?;
    Some(Stroke::new(stroke.width + 2. * extra, style.casing_color.map(rgba).unwrap_or(Color32::BLACK)))
}

pub(super) fn symbol(painter: &Painter, p: Pos2, style: &Style<'_>, ink: Color32) {
    let r = style.symbol_size.unwrap_or(8.) * 0.5;
    let fill = style.symbol_fill_color.or(style.color).map(rgba).unwrap_or(ink).linear_multiply(style.opacity.unwrap_or(1.));
    let outline = Stroke::new(style.symbol_stroke_width.unwrap_or(0.), style.symbol_stroke_color.map(rgba).unwrap_or(Color32::BLACK));
    match style.symbol_shape.unwrap_or(Symbol::Circle) {
        Symbol::Circle => painter.circle(p, r, fill, outline),
        Symbol::Square => {
            painter.rect(egui::Rect::from_center_size(p, egui::Vec2::splat(2. * r)), 0., fill, outline, egui::StrokeKind::Middle)
        }
        Symbol::Triangle => painter.add(egui::Shape::convex_polygon(
            vec![p + egui::vec2(0., -r), p + egui::vec2(r, r), p + egui::vec2(-r, r)],
            fill,
            outline,
        )),
    };
}

// Ear clipping can finish without a fallback even for a crossing ring. Check the
// projected edges first, including the closing edge, within the same quadratic budget.
fn simple_ring(ring: &[(f64, f64)]) -> bool {
    type Point = (f64, f64);
    fn side(a: Point, b: Point, p: Point) -> f64 {
        (b.0 - a.0) * (p.1 - a.1) - (b.1 - a.1) * (p.0 - a.0)
    }

    if ring.len() < 3 || !ring.iter().all(|(x, y)| x.is_finite() && y.is_finite()) {
        return false;
    }
    let edges = ring.iter().copied().zip(ring.iter().copied().cycle().skip(1)).enumerate();
    for (i, (a, b)) in edges.clone() {
        if a == b {
            return false;
        }
        for (j, (c, d)) in edges.clone().skip(i + 1) {
            // Adjacent edges may share their endpoint, but cannot double back.
            if j == i + 1 || (i == 0 && j + 1 == ring.len()) {
                if side(a, b, c) == 0. && side(a, b, d) == 0. && (b.0 - a.0) * (d.0 - c.0) + (b.1 - a.1) * (d.1 - c.1) < 0. {
                    return false;
                }
                continue;
            }
            // Inclusive bounds also catch a touch or collinear overlap.
            if a.0.min(b.0) <= c.0.max(d.0)
                && a.0.max(b.0) >= c.0.min(d.0)
                && a.1.min(b.1) <= c.1.max(d.1)
                && a.1.max(b.1) >= c.1.min(d.1)
                && side(a, b, c) * side(a, b, d) <= 0.
                && side(c, d, a) * side(c, d, b) <= 0.
            {
                return false;
            }
        }
    }
    true
}

/// Fill the open ring in one mesh behind all way outlines, including concave buildings.
/// Incomplete, oversized or non-simple rings keep the outline only.
#[derive(Default)]
pub(super) struct Decorations {
    pub fills: egui::Mesh,
    work: usize,
    labels: usize,
    skipped: bool,
}

impl Decorations {
    pub fn fill(&mut self, style: &Style<'_>, count: usize, points: impl Iterator<Item = Option<Pos2>>) {
        let Some(color) = style.fill_color else { return };
        let cost = count.saturating_mul(count);
        if count > 1024 || self.work.saturating_add(cost) > 2_000_000 {
            self.skipped = true;
            return;
        }
        self.work += cost;
        let Some(ring) = points.map(|p| p.map(|p| (f64::from(p.x), f64::from(p.y)))).collect::<Option<Vec<_>>>() else {
            self.skipped = true;
            return;
        };
        if !simple_ring(&ring) {
            self.skipped = true;
            return;
        }
        let Some((triangles, false)) = rustgis_engine::geom::triangulate::triangulate_reporting(&ring, &[]) else {
            self.skipped = true;
            return;
        };
        let color = rgba(color).linear_multiply(style.fill_opacity.unwrap_or(1.));
        let base = self.fills.vertices.len() as u32;
        for (x, y) in ring {
            self.fills.colored_vertex(egui::pos2(x as f32, y as f32), color);
        }
        for [a, b, c] in triangles {
            self.fills.add_triangle(base + a as u32, base + b as u32, base + c as u32);
        }
    }

    pub fn reserve_label(&mut self, pending: usize) -> bool {
        if self.labels + pending > 250 {
            self.skipped = true;
            return false;
        }
        true
    }

    pub fn label(&mut self, painter: &Painter, p: Pos2, style: &Style<'_>) {
        let Some(text) = style.text.filter(|v| !v.is_empty()) else { return };
        if self.labels >= 250 {
            self.skipped = true;
            return;
        }
        self.labels += 1;
        let mut label = text.chars().take(80).collect::<String>();
        if label.len() < text.len() {
            label.push('…');
        }
        painter.text(
            p,
            egui::Align2::CENTER_BOTTOM,
            label,
            egui::FontId::proportional(style.font_size.unwrap_or(12.)),
            style.text_color.map(rgba).unwrap_or(Color32::BLACK),
        );
    }

    pub fn notice(&self, painter: &Painter) {
        if self.skipped {
            painter.text(
                painter.clip_rect().left_bottom() + egui::vec2(10., -26.),
                egui::Align2::LEFT_BOTTOM,
                tl!("MapCSS omitted some fills or labels due to geometry or display limits."),
                egui::FontId::proportional(12.),
                Color32::DARK_RED,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::pos2;

    #[test]
    fn mapcss_concave_fill_and_incomplete_ring() {
        let style = Style { fill_color: Some([255, 0, 0, 255]), fill_opacity: Some(0.5), ..Default::default() };
        let mut d = Decorations::default();
        let ring = [pos2(0., 0.), pos2(8., 0.), pos2(8., 8.), pos2(4., 4.), pos2(0., 8.)];
        d.fill(&style, ring.len(), ring.into_iter().map(Some));
        assert_eq!(d.fills.indices.len(), 9);
        assert!(d.fills.is_valid());
        assert!(d.fills.vertices.iter().all(|v| (127..=128).contains(&v.color.a())));
        d.fill(&style, 3, [Some(ring[0]), None, Some(ring[2])].into_iter());
        assert!(d.skipped);
        assert_eq!(d.fills.vertices.len(), 5);
    }

    #[test]
    fn mapcss_omits_non_simple_fills_and_reports_them() {
        let style = Style { fill_color: Some([255, 0, 0, 255]), ..Default::default() };
        for ring in [
            [pos2(0., 0.), pos2(8., 8.), pos2(0., 8.), pos2(8., 0.)],
            [pos2(8., 8.), pos2(0., 8.), pos2(8., 0.), pos2(0., 0.)],
            [pos2(0., 0.), pos2(8., 0.), pos2(4., 0.), pos2(4., 8.)],
            [pos2(0., 0.), pos2(8., 0.), pos2(8., 0.), pos2(0., 8.)],
        ] {
            let mut d = Decorations::default();
            d.fill(&style, ring.len(), ring.into_iter().map(Some));
            assert!(d.skipped);
            assert!(d.fills.vertices.is_empty() && d.fills.indices.is_empty());
        }
    }

    #[test]
    fn mapcss_draws_symbols_and_casings() {
        let ctx = egui::Context::default();
        let style = Style {
            color: Some([10, 20, 30, 255]),
            width: Some(4.),
            casing_width: Some(1.5),
            symbol_size: Some(14.),
            symbol_shape: Some(Symbol::Square),
            ..Default::default()
        };
        let line = stroke(&style, Color32::BLUE);
        assert_eq!(line.color, Color32::from_rgb(10, 20, 30));
        assert_eq!(casing(&style, line).map(|s| s.width), Some(7.));
        let mut frame = ctx.run_ui(Default::default(), |ui| symbol(ui.painter(), pos2(40., 40.), &style, Color32::BLUE));
        frame.textures_delta.clear();
        assert!(frame.shapes.iter().any(|s| matches!(&s.shape,egui::Shape::Rect(r) if r.fill == line.color && r.rect.width() == 14.)));
    }
}
