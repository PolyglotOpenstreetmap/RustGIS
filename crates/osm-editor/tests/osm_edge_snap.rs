//! Snapped geometry and its source edges must be one reversible graph change.
use rustgis_data::osm::{
    model::{Element, NodeId, ObjectId, Position},
    xml,
};
use rustgis_osm_editor::edit::{EdgeSnap, Edit, Editor, Operation, Vertex};

fn copy() -> Result<Editor, String> {
    Editor::new(xml::read(include_bytes!("../../data/src/osm/walk.osm")).map_err(|e| e.to_string())?)
}

fn nodes(e: &Editor, id: ObjectId) -> Result<&[NodeId], String> {
    let obj = e.document().snapshot.get(id).ok_or("Missing way")?;
    let Element::Way { nodes, .. } = &obj.element else { return Err("Expected way".into()) };
    Ok(nodes)
}

#[test]
fn reverse_click_order_is_independent_of_way_order() -> Result<(), String> {
    let mut e = copy()?;
    let base = xml::write(e.document()).map_err(|e| e.to_string())?;
    let edge = |i, t| EdgeSnap::new(&e.document().snapshot, -2, i, t).map(Vertex::OnEdge);
    let points = vec![edge(1, 0.5)?, edge(0, 0.75)?, edge(0, 0.25)?];
    let way = e.geometry(Operation::Draw(points))?;
    let new = nodes(&e, way)?;
    assert_eq!(nodes(&e, ObjectId::Way(-2))?, [NodeId(-4), new[2], new[1], NodeId(-3), new[0], NodeId(-2)]);
    for &n in new {
        assert_eq!(e.document().snapshot.parents(ObjectId::Node(n)).count(), 2);
    }
    assert_eq!(e.changes().len(), 5);
    assert!(e.undo());
    assert_eq!(xml::write(e.document()).map_err(|e| e.to_string())?, base);
    assert!(e.redo());
    assert_eq!(nodes(&e, way)?.len(), 3);
    Ok(())
}

#[test]
fn stale_and_duplicate_targets_are_atomic() -> Result<(), String> {
    let mut e = copy()?;
    let s = EdgeSnap::new(&e.document().snapshot, -2, 0, 0.5)?;
    for t in [0., 1., f64::NAN, -0.5, 1.1] {
        assert!(EdgeSnap::new(&e.document().snapshot, -2, 0, t).is_err());
    }
    assert!(e.geometry(Operation::Draw(vec![Vertex::OnEdge(s); 2])).is_err());
    assert_eq!(e.changes().len(), 0);
    e.apply([Edit::Move(NodeId(-4), Position { lat_e7: 508470000, lon_e7: 43500000 })])?;
    assert!(e.geometry(Operation::SnapPoint(s)).is_err());
    assert_eq!(e.changes().len(), 1);
    assert!(e.undo());
    let id = e.geometry(Operation::SnapPoint(s))?;
    assert_eq!(id, ObjectId::Node(nodes(&e, ObjectId::Way(-2))?[1]));
    assert!(e.undo());
    assert_eq!(e.changes().len(), 0);
    Ok(())
}

#[test]
fn areas_and_extensions_connect_to_the_target_only_once() -> Result<(), String> {
    let mut e = copy()?;
    let s = EdgeSnap::new(&e.document().snapshot, -2, 1, 0.5)?;
    let v = Vertex::OnEdge(s);
    let p = s.point();
    let area = e.geometry(Operation::Area(vec![
        v,
        Vertex::New(Position { lat_e7: p.lat_e7 + 100, ..p }),
        Vertex::New(Position { lon_e7: p.lon_e7 + 100, ..p }),
    ]))?;
    let ring = nodes(&e, area)?;
    assert_eq!(ring.first(), ring.last());
    assert_eq!(ring[0], nodes(&e, ObjectId::Way(-2))?[2]);
    assert!(e.undo());
    assert!(e.geometry(Operation::Extend { way: -2, start: true, points: vec![Vertex::Existing(NodeId(-4)), v] }).is_err());
    e.geometry(Operation::Extend { way: -1, start: false, points: vec![Vertex::Existing(NodeId(-1)), v] })?;
    assert_eq!(nodes(&e, ObjectId::Way(-1))?[2], nodes(&e, ObjectId::Way(-2))?[2]);
    assert!(e.undo());
    assert_eq!(e.changes().len(), 0);
    Ok(())
}

#[test]
fn same_slot_different_endpoints_rejects_the_whole_drawing() -> Result<(), String> {
    let snapshot = |start: i64| {
        let text = format!(
            r#"<osm version="0.6"><node id="1" lat="0" lon="0"/><node id="2" lat="0" lon="1"/>
        <node id="4" lat="1" lon="0"/><way id="7"><nd ref="{start}"/><nd ref="2"/></way></osm>"#
        );
        xml::read(text.as_bytes()).map_err(|e| e.to_string())
    };
    let stale = EdgeSnap::new(&snapshot(1)?.snapshot, 7, 0, 0.25)?;
    let mut e = Editor::new(snapshot(4)?)?;
    let current = EdgeSnap::new(&e.document().snapshot, 7, 0, 0.75)?;
    let before = xml::write(e.document()).map_err(|e| e.to_string())?;
    assert!(e.geometry(Operation::Draw(vec![Vertex::OnEdge(stale), Vertex::OnEdge(current)])).is_err());
    assert_eq!(xml::write(e.document()).map_err(|e| e.to_string())?, before);
    assert!(!e.undo());
    Ok(())
}

#[test]
fn mercator_midpoint_survives_preview_and_commit() -> Result<(), String> {
    let mut e = Editor::new(
        xml::read(
            br#"<osm version="0.6"><node id="1" lat="60" lon="0"/><node id="2" lat="70" lon="10"/>
        <way id="7"><nd ref="1"/><nd ref="2"/></way></osm>"#,
        )
        .map_err(|e| e.to_string())?,
    )?;
    let y = |p: Position| (p.lat_e7 as f64 / 1e7).to_radians().tan().asinh();
    let snap = EdgeSnap::interpolated(&e.document().snapshot, 7, 0, 0.5, |a, b| {
        let lat = ((y(a) + y(b)) / 2.).sinh().atan().to_degrees();
        Some(Position { lon_e7: (a.lon_e7 + b.lon_e7) / 2, lat_e7: (lat * 1e7).round() as i64 })
    })?;
    assert!(snap.point().lat_e7 > 654_000_000);
    let id = e.geometry(Operation::SnapPoint(snap))?;
    let Element::Node { position, .. } = e.document().snapshot.get(id).ok_or("Missing insertion")?.element else {
        return Err("Expected node".into());
    };
    assert_eq!(position, Some(snap.point()));
    Ok(())
}
