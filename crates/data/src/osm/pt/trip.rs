//! One ordered route relation read as a traversal. See doc/TRIP.md.
use super::*;

/// The stops of one route in travel order and what is known of the way between them. The trip
/// borrows the snapshot: derive it again after an edit.
#[derive(Debug)]
pub struct Trip<'a> {
    pub route: i64,
    pub stops: RouteStops<'a>,
    /// Entry i of its paths leads from visit i to visit i + 1.
    pub legs: Legs,
    pub shape: Shape,
}

/// Whether the visits end where they began, by identity alone.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Shape {
    /// Fewer than two visits: nothing is travelled.
    Empty,
    Open,
    /// The first and the last visit share a stop or a platform.
    Loop,
}

impl Trip<'_> {
    pub fn resolved(&self) -> usize {
        self.legs.paths.iter().filter(|p| p.is_ok()).count()
    }

    /// Every leg is traced and no member needs a look, also none outside the legs.
    pub fn complete(&self) -> bool {
        self.shape != Shape::Empty
            && self.resolved() == self.legs.paths.len()
            && self.stops.issues.is_empty()
            && self.legs.breaks.is_empty()
    }

    /// Objects visited more than once, each with its visit indices. The closing visit of a loop
    /// counts, as it is a visit of its own.
    pub fn repeated(&self) -> BTreeMap<ObjectId, Vec<usize>> {
        let mut seen = BTreeMap::<_, Vec<usize>>::new();
        for (i, visit) in self.stops.visits.iter().enumerate() {
            for source in visit.sources() {
                seen.entry(source.member.target).or_default().push(i);
            }
        }
        seen.retain(|_, visits| visits.len() > 1);
        seen
    }
}

impl<'a> PtStop<'a> {
    /// The members this visit was read from: the stop, the platform or both.
    pub fn sources(&self) -> impl Iterator<Item = Source<'a>> + use<'a> {
        let (a, b) = match self.evidence {
            Evidence::Stop(s) | Evidence::Platform(s) => (s, None),
            Evidence::Pair { stop, platform } => (stop, Some(platform)),
        };
        std::iter::once(a).chain(b)
    }
}

fn shape(visits: &[PtStop<'_>]) -> Shape {
    let [first, .., last] = visits else { return Shape::Empty };
    let same = first.sources().any(|a| last.sources().any(|b| a.member.target == b.member.target));
    if same { Shape::Loop } else { Shape::Open }
}

/// Reads one route relation. Nothing is taken from another route, a timetable or the names.
pub fn trip(data: &Snapshot, route: i64) -> Result<Trip<'_>, RouteError> {
    let stops = route_stops(data, route)?;
    let shape = shape(&stops.visits);
    Ok(Trip { route, legs: legs(data, route)?, stops, shape })
}

#[cfg(test)]
mod tests {
    use super::super::super::xml;
    use super::*;

    fn read(members: &str) -> Result<xml::Document, String> {
        xml::read(
            format!(
                "<osm version='0.6'><way id='1'><nd ref='1'/><nd ref='2'/></way><way id='2'><nd ref='2'/><nd ref='3'/></way>
                 <way id='3'><nd ref='3'/><nd ref='1'/></way><relation id='9'>{members}<tag k='type' v='route'/></relation></osm>"
            )
            .as_bytes(),
        )
        .map_err(|e| e.to_string())
    }

    fn stop(node: i64) -> String {
        format!("<member type='node' ref='{node}' role='stop'/>")
    }

    fn way(id: i64) -> String {
        format!("<member type='way' ref='{id}' role='forward'/>")
    }

    #[test]
    fn a_loop_keeps_both_visits_of_its_terminus() -> Result<(), String> {
        let text = [stop(1), stop(2), stop(3), stop(1), way(1), way(2), way(3)].concat();
        let doc = read(&text)?;
        let t = trip(&doc.snapshot, 9).map_err(|e| format!("{e:?}"))?;
        assert_eq!((t.shape, t.stops.visits.len(), t.resolved()), (Shape::Loop, 4, 3));
        assert!(t.complete());
        assert_eq!(t.repeated(), BTreeMap::from([(ObjectId::Node(super::super::super::model::NodeId(1)), vec![0, 3])]));
        Ok(())
    }

    #[test]
    fn a_gap_is_kept_and_stays_a_gap() -> Result<(), String> {
        let doc = read(&[stop(1), stop(2), stop(3), way(1), way(99), way(2)].concat())?;
        let t = trip(&doc.snapshot, 9).map_err(|e| format!("{e:?}"))?;
        assert_eq!((t.shape, t.legs.paths.len()), (Shape::Open, 2));
        assert!(!t.complete() && t.resolved() < 2);
        Ok(())
    }

    /// The way after the last stop breaks no leg, but the route isn't all there.
    #[test]
    fn a_way_missing_outside_the_legs_is_not_complete() -> Result<(), String> {
        for (last, complete) in [(String::new(), true), (way(99), false)] {
            let doc = read(&[stop(1), stop(2), way(1), last].concat())?;
            let t = trip(&doc.snapshot, 9).map_err(|e| format!("{e:?}"))?;
            assert_eq!((t.resolved(), t.complete()), (1, complete), "{:?}", t.legs.breaks);
        }
        Ok(())
    }

    #[test]
    fn too_few_visits_make_no_trip_and_errors_pass_through() -> Result<(), String> {
        let doc = read(&stop(1))?;
        let t = trip(&doc.snapshot, 9).map_err(|e| format!("{e:?}"))?;
        assert!(t.shape == Shape::Empty && !t.complete());
        assert_eq!(trip(&doc.snapshot, 8).err(), Some(RouteError::Missing));
        Ok(())
    }
}
