//! Exercise the public editor API used by both desktop interaction styles.
use rustgis_data::osm::{
    model::{Element, NodeId, ObjectId, Position},
    xml,
};
use rustgis_osm_editor::edit::{Edit, Editor, Operation, Transform, Vertex, transform};

fn editor() -> Result<Editor, String> {
    Editor::new(
        xml::read(
            br#"<osm version="0.6">
    <node id="1" lat="0" lon="0"/><node id="2" lat="0.00001" lon="0.00010"/>
    <node id="3" lat="0.00010" lon="0.00010"/><node id="4" lat="0.00010" lon="0"/>
    <way id="1"><nd ref="1"/><nd ref="2"/><nd ref="3"/><nd ref="4"/><nd ref="1"/></way>
    <way id="2"><nd ref="1"/><nd ref="4"/></way></osm>"#,
        )
        .map_err(|e| e.to_string())?,
    )
}

#[test]
fn reshape_roundtrip_preserves_all_references() -> Result<(), String> {
    let mut e = editor()?;
    let before = xml::write(e.document()).map_err(|e| e.to_string())?;
    for op in [Transform::Square, Transform::Rotate(30.), Transform::Scale(1.5), Transform::Circle, Transform::Reflect] {
        let moves = transform(&e.document().snapshot, &[ObjectId::Way(1)], op)?;
        assert!(!moves.is_empty());
        e.apply(moves.into_iter().map(|(id, p)| Edit::Move(id, p)))?;
        let data = &e.document().snapshot;
        let Element::Way { nodes, .. } = &data.get(ObjectId::Way(1)).ok_or("Way missing")?.element else {
            return Err("Expected way".into());
        };
        assert_eq!(nodes.as_slice(), [1, 2, 3, 4, 1].map(NodeId));
        assert_eq!(data.parents(ObjectId::Node(NodeId(1))).count(), 3);
        assert!(e.undo());
        assert_eq!(xml::write(e.document()).map_err(|e| e.to_string())?, before);
    }
    Ok(())
}

#[test]
fn corner_and_extension_are_local() -> Result<(), String> {
    let mut e = editor()?;
    let moves = transform(&e.document().snapshot, &[ObjectId::Node(NodeId(2))], Transform::Square)?;
    assert_eq!(moves.len(), 1);
    let p = moves[&NodeId(2)];
    // The corner lies on the circle with the opposite diagonal as diameter.
    let dot = p.lat_e7 * (p.lat_e7 - 1000) + p.lon_e7 * (p.lon_e7 - 1000);
    assert!(dot.abs() <= 1500);
    let next = Vertex::New(Position { lat_e7: 2000, lon_e7: 0 });
    assert!(e.geometry(Operation::Extend { way: 2, start: false, points: vec![Vertex::Existing(NodeId(1)), next] }).is_err());
    assert_eq!(e.changes().len(), 0);
    assert_eq!(e.geometry(Operation::Extend { way: 2, start: false, points: vec![Vertex::Existing(NodeId(4)), next] })?, ObjectId::Way(2));
    assert_eq!(e.changes().len(), 2);
    assert!(e.undo());
    assert_eq!(e.changes().len(), 0);
    Ok(())
}
