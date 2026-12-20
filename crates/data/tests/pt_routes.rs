//! Optional, read-only coverage check for mapper-supplied OSM API snapshots.
use rustgis_data::osm::{
    model::{ObjectId, Snapshot},
    pt, xml,
};
use std::collections::BTreeMap;

#[test]
#[ignore = "requires local relation/full responses in RUSTGIS_PT_ROUTES (doc/BUNDLESEGMENT.md)"]
fn real_routes_preserve_member_occurrences() -> Result<(), String> {
    let dir = std::env::var_os("RUSTGIS_PT_ROUTES").ok_or("Set RUSTGIS_PT_ROUTES")?;
    let routes = [3930279, 5199887, 7190393, 7190394];
    let mut objects = BTreeMap::new();
    for id in routes {
        let path = std::path::Path::new(&dir).join(format!("{id}.osm"));
        let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
        let data = xml::read(&bytes).map_err(|e| e.to_string())?.snapshot;
        let visits = pt::route_stops(&data, id).map_err(|e| format!("{id} {e:?}"))?;
        let network = pt::bundles(&data, [id]);
        let pairs = visits.visits.iter().filter(|v| v.pairing.is_some()).count();
        assert_eq!(visits.visits.len() + pairs + visits.other.len(), data.inspect(ObjectId::Relation(id)).children.len());
        let mut path_slots: Vec<_> =
            network.segments.iter().flat_map(|s| &s.steps).flat_map(|w| w.occurrences.iter().map(|o| o.position)).collect();
        let directed = path_slots.len();
        path_slots.extend(network.breaks.iter().filter(|(_, b)| *b != pt::Break::Disconnected).map(|(o, _)| o.position));
        path_slots.sort_unstable();
        assert_eq!(path_slots, visits.other.iter().map(|s| s.occurrence.position).collect::<Vec<_>>());
        println!(
            "{id} visits={} pairs={pairs} directed={directed} segments={} breaks={} placed={}",
            visits.visits.len(),
            network.segments.len(),
            network.breaks.len(),
            network.placements.len()
        );
        for object in data.objects() {
            if let Some(previous) = objects.insert(object.id(), object.clone()) {
                assert_eq!(previous.metadata.version, object.metadata.version, "inconsistent downloads for {:?}", object.id());
            }
        }
    }
    let data = Snapshot::from_objects(objects.into_values().collect()).map_err(|e| format!("{e:?}"))?;
    let network = pt::bundles(&data, routes);
    assert!(network.rejected.is_empty());
    println!("segments={} shared={}", network.segments.len(), network.segments.iter().filter(|s| s.routes.len() > 1).count());
    Ok(())
}
