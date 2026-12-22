//! Screen-space picking for the current search only. Camera hits take priority over links.
use egui::Pos2;

pub(super) fn pick(points: &[Option<Pos2>], links: &[(usize, usize)], cursor: Pos2) -> Option<usize> {
    let camera = points
        .iter()
        .enumerate()
        .filter_map(|(i, p)| {
            let d = p.as_ref()?.distance(cursor);
            (d <= 8.).then_some((d, i))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0));
    if let Some((_, i)) = camera {
        return Some(i);
    }
    links
        .iter()
        .filter_map(|&(i, j)| {
            let (a, b) = (points[i]?, points[j]?);
            let edge = b - a;
            let t = ((cursor - a).dot(edge) / edge.length_sq().max(f32::EPSILON)).clamp(0., 1.);
            let d = cursor.distance(a + edge * t);
            (d <= 4.).then_some((d, if t < 0.5 { i } else { j }))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, i)| i)
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::pos2;
    #[test]
    fn camera_wins_over_a_crossing_sequence() {
        let points = [Some(pos2(0., 0.)), Some(pos2(60., 0.)), Some(pos2(25., 6.)), None];
        let links = [(0, 1), (0, 3)];
        assert_eq!(pick(&points, &links, pos2(25., 0.)), Some(2));
        assert_eq!(pick(&points, &links, pos2(14., 2.)), Some(0));
        assert_eq!(pick(&points, &links, pos2(42., -3.)), Some(1));
        assert_eq!(pick(&points, &links, pos2(42., 5.)), None);
    }
    #[test]
    fn overlapping_markers_and_missing_links_are_deterministic() {
        let points = [Some(Pos2::ZERO), Some(Pos2::ZERO), Some(pos2(3., 0.))];
        assert_eq!(pick(&points, &[(0, 1)], Pos2::ZERO), Some(0));
        assert_eq!(pick(&points, &[], pos2(3., 0.)), Some(2));
        assert_eq!(pick(&points, &[], pos2(16., 0.)), None);
    }
}
