//! MapCSS paint only. Selection, hit testing and snapping stay in the editor canvas.
use egui::{Color32, Painter, Pos2, Rect, Shape, Stroke};
use rustgis_osm_editor::mapcss::{Style, Symbol};

fn rgba([r, g, b, a]: [u8; 4]) -> Color32 {
    Color32::from_rgba_unmultiplied(r, g, b, a)
}

pub(super) fn stroke(style: &Style<'_, '_>, ink: Color32) -> Stroke {
    Stroke::new(style.width.unwrap_or(2.5), style.color.map(rgba).unwrap_or(ink).linear_multiply(style.opacity.unwrap_or(1.)))
}

pub(super) fn casing(style: &Style<'_, '_>, stroke: Stroke) -> Option<Stroke> {
    let extra = style.casing_width.filter(|w| *w > 0.)?;
    Some(Stroke::new(stroke.width + 2. * extra, style.casing_color.map(rgba).unwrap_or(Color32::BLACK)))
}

pub(super) fn symbol(painter: &Painter, p: Pos2, style: &Style<'_, '_>, ink: Color32) {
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

/// The part of the segment from `a` to `b` inside `rect`, as fractions of it.
pub(super) fn inside(rect: Rect, a: Pos2, b: Pos2) -> Option<(f32, f32)> {
    let (mut lo, mut hi) = (0.0_f32, 1.0_f32);
    for (start, delta, min, max) in [(a.x, b.x - a.x, rect.left(), rect.right()), (a.y, b.y - a.y, rect.top(), rect.bottom())] {
        if delta == 0. {
            if !(min..=max).contains(&start) {
                return None;
            }
            continue;
        }
        let (u, v) = ((min - start) / delta, (max - start) / delta);
        lo = lo.max(u.min(v));
        hi = hi.min(u.max(v));
    }
    (lo <= hi).then_some((lo, hi))
}

/// How many dashes a frame draws. The way that would pass it and the ways after are drawn solid.
const DASHES: usize = 40_000;

/// The ways of a frame, drawn together so that all outlines of one `z-index` lie under all its
/// lines: roads then join at their junctions, whatever order they come in.
#[derive(Default)]
pub(super) struct Lines {
    ways: Vec<(f32, Vec<Shape>, Vec<Shape>)>,
    dashes: usize,
    /// Some dashed way was drawn solid.
    pub solid: bool,
}

impl Lines {
    /// One way: `runs` are its parts in view, each with the length of the way before it.
    pub fn way(&mut self, rect: Rect, z: f32, casing: Option<Stroke>, stroke: Stroke, dashes: Option<&[f32]>, runs: Vec<(f32, Vec<Pos2>)>) {
        let mut over = Vec::new();
        let mut dashed = false;
        if let Some(pattern) = dashes.filter(|d| d.len() >= 2) {
            dashed = dash_runs(&mut over, DASHES.saturating_sub(self.dashes), rect, &runs, pattern, stroke);
            if dashed {
                self.dashes += over.len();
            } else {
                // The frame's dashes end here, or each long way after this would be tried in vain.
                (self.solid, self.dashes) = (true, DASHES);
                over = Vec::new();
            }
        }
        let mut under = Vec::new();
        for (_, run) in runs {
            if let Some(casing) = casing {
                under.push(Shape::line(run.clone(), casing));
            }
            if !dashed {
                over.push(Shape::line(run, stroke));
            }
        }
        self.ways.push((z, under, over));
    }

    pub fn shape(mut self) -> Shape {
        self.ways.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut all = Vec::new();
        for level in self.ways.chunk_by_mut(|a, b| a.0 == b.0) {
            level.iter_mut().for_each(|way| all.append(&mut way.1));
            level.iter_mut().for_each(|way| all.append(&mut way.2));
        }
        Shape::Vec(all)
    }
}

/// The dashes of a way's parts in view, or `false` once they pass `most`.
fn dash_runs(out: &mut Vec<Shape>, most: usize, rect: Rect, runs: &[(f32, Vec<Pos2>)], pattern: &[f32], stroke: Stroke) -> bool {
    if most == 0 {
        return false;
    }
    for (before, run) in runs {
        let mut along = *before;
        for pair in run.windows(2) {
            // One segment is bounded by the view.
            dash(out, rect, pair[0], pair[1], along, pattern, stroke);
            if out.len() > most {
                return false;
            }
            along += pair[0].distance(pair[1]);
        }
    }
    true
}

/// The dashes of one segment that are in view: zoomed in, a segment can be far longer than that.
/// `along` is the length of the way before it, so the pattern runs on round its bends.
fn dash(out: &mut Vec<Shape>, rect: Rect, a: Pos2, b: Pos2, along: f32, pattern: &[f32], stroke: Stroke) {
    let (length, period) = (a.distance(b), pattern.iter().sum::<f32>());
    let Some((lo, hi)) = inside(rect.expand(stroke.width), a, b) else { return };
    if !(length > 0. && length.is_finite() && period >= 1.) {
        return;
    }
    let (from, to) = (lo * length, hi * length);
    // Bounded by what is in view, also where the pattern's start is lost to rounding.
    let most = ((to - from) / period).ceil() as usize + 2;
    let mut at = from - (along + from).rem_euclid(period);
    for _ in 0..most {
        for pair in pattern.as_chunks::<2>().0 {
            let (start, end) = (at.max(from), (at + pair[0]).min(to));
            if start < end {
                out.push(Shape::line_segment([a.lerp(b, start / length), a.lerp(b, end / length)], stroke));
            }
            at += pair[0] + pair[1];
        }
    }
}

/// A small arrowhead on the middle of the segment's second half: which way a way runs.
pub(super) fn arrow(painter: &Painter, a: Pos2, b: Pos2, color: Color32) {
    let (tip, along) = (a.lerp(b, 0.75), (b - a).normalized() * 6.);
    let side = along.rot90() * 0.8;
    painter.add(Shape::convex_polygon(vec![tip + along, tip - along + side, tip - along - side], color, Stroke::new(1., Color32::WHITE)));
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

/// Fill the open ring in one mesh behind all way outlines, including concave buildings. The
/// areas lie in the order of their `z-index`, as the outlines do.
/// Incomplete, oversized or non-simple rings keep the outline only.
#[derive(Default)]
pub(super) struct Decorations {
    fills: egui::Mesh,
    /// The triangles of each area, with its `z-index`.
    areas: Vec<(f32, Vec<u32>)>,
    work: usize,
    labels: usize,
    pub skipped: bool,
}

impl Decorations {
    pub fn fill(&mut self, style: &Style<'_, '_>, count: usize, points: impl Iterator<Item = Option<Pos2>>) {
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
        let corners = triangles.into_iter().flatten().map(|corner| base + corner as u32).collect();
        self.areas.push((style.z_index.unwrap_or(0.), corners));
    }

    /// The areas so far as one mesh. They are drawn in the order of its triangles.
    pub fn fills(&mut self) -> egui::Mesh {
        self.areas.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut mesh = std::mem::take(&mut self.fills);
        mesh.indices = self.areas.drain(..).flat_map(|area| area.1).collect();
        mesh
    }

    pub fn reserve_label(&mut self, pending: usize) -> bool {
        if self.labels + pending > 250 {
            self.skipped = true;
            return false;
        }
        true
    }

    pub fn label(&mut self, painter: &Painter, p: Pos2, style: &Style<'_, '_>) {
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
        let color = style.text_color.map(rgba).unwrap_or(Color32::BLACK);
        let galley = painter.layout_no_wrap(label, egui::FontId::proportional(style.font_size.unwrap_or(12.)), color);
        let at = egui::Align2::CENTER_BOTTOM.anchor_size(p, galley.size()).min;
        if let Some(halo) = style.halo_color.map(rgba)
            && let Some(r) = style.halo_radius.filter(|r| *r > 0.)
        {
            for (x, y) in [(-1., 0.), (1., 0.), (0., -1.), (0., 1.), (-0.7, -0.7), (0.7, -0.7), (-0.7, 0.7), (0.7, 0.7)] {
                painter.galley_with_override_text_color(at + egui::vec2(x, y) * r, galley.clone(), halo);
            }
        }
        painter.galley(at, galley, color);
    }

    pub fn notice(&self, painter: &Painter) {
        if self.skipped {
            painter.text(
                painter.clip_rect().left_bottom() + egui::vec2(10., -26.),
                egui::Align2::LEFT_BOTTOM,
                tl!("MapCSS omitted some fills, labels or dashes due to geometry or display limits."),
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
    fn dashes_past_the_limit_are_drawn_solid_and_reported() {
        let rect = Rect::from_min_size(Pos2::ZERO, egui::Vec2::splat(1000.));
        let run = || vec![(0., vec![Pos2::new(0., 5.), Pos2::new(1000., 5.)])];
        let mut lines = Lines::default();
        lines.way(rect, 0., None, Stroke::new(1., Color32::RED), Some(&[4., 4.]), run());
        assert!(!lines.solid && lines.dashes > 100);
        lines.dashes = DASHES;
        lines.way(rect, 0., None, Stroke::new(1., Color32::RED), None, run());
        assert!(!lines.solid);
        lines.way(rect, 0., None, Stroke::new(1., Color32::RED), Some(&[4., 4.]), run());
        assert!(lines.solid);
    }

    /// One way can cross the view often enough to pass the limit by itself.
    #[test]
    fn a_way_past_the_limit_is_solid_and_so_are_the_ways_after_it() {
        let rect = Rect::from_min_size(Pos2::ZERO, egui::Vec2::splat(1000.));
        let run = |points: usize| (0., (0..points).map(|i| pos2(if i % 2 == 0 { 0. } else { 1000. }, 5.)).collect::<Vec<_>>());
        let line = Stroke::new(1., Color32::RED);
        let mut lines = Lines::default();
        lines.way(rect, 0., None, line, Some(&[1., 1.]), vec![run(50), run(500)]);
        assert!(lines.solid);
        assert_eq!(lines.ways[0].2.len(), 2, "one line for each part, and no dashes");
        lines.way(rect, 0., None, line, Some(&[4., 4.]), vec![run(2)]);
        assert_eq!(lines.ways[1].2.len(), 1);
    }

    #[test]
    fn mapcss_concave_fill_and_incomplete_ring() {
        let style = Style { fill_color: Some([255, 0, 0, 255]), fill_opacity: Some(0.5), ..Default::default() };
        let mut d = Decorations::default();
        let ring = [pos2(0., 0.), pos2(8., 0.), pos2(8., 8.), pos2(4., 4.), pos2(0., 8.)];
        d.fill(&style, ring.len(), ring.into_iter().map(Some));
        let fills = d.fills();
        assert_eq!(fills.indices.len(), 9);
        assert!(fills.is_valid());
        assert!(fills.vertices.iter().all(|v| (127..=128).contains(&v.color.a())));
        d.fill(&style, 3, [Some(ring[0]), None, Some(ring[2])].into_iter());
        assert!(d.skipped);
        assert!(d.fills().is_empty(), "nothing of the incomplete ring");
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
            let fills = d.fills();
            assert!(fills.vertices.is_empty() && fills.indices.is_empty());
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
