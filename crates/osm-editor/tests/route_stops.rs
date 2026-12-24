use rustgis_data::osm::{
    inspect::State,
    model::{NodeId, ObjectId, Snapshot},
    pt::*,
    topology::Occurrence,
    xml,
};
use rustgis_osm_editor::edit::{Edit, Editor};
fn document(body: &str) -> Result<xml::Document, String> {
    xml::read(format!("<osm version='0.6'>{body}</osm>").as_bytes()).map_err(|e| e.to_string())
}

#[test]
fn loop_preserves_source_slots_across_edit_and_undo() -> Result<(), String> {
    let mut editor = Editor::new(document(
        r#"
    <node id="7" lat="50" lon="4"><tag k="public_transport" v="stop_position"/><tag k="name" v="Station"/></node>
    <way id="7"><nd ref="99"/><tag k="public_transport" v="platform"/><tag k="name" v="Station"/></way>
    <relation id="-3">
      <member type="node" ref="7" role="stop_entry_only"/>
      <member type="way" ref="7" role="platform_entry_only"/>
      <member type="node" ref="8" role="stop"/>
      <member type="way" ref="40" role=""/>
      <member type="node" ref="7" role="stop_exit_only"/>
      <member type="way" ref="7" role="platform_exit_only"/>
      <tag k="type" v="route"/><tag k="route" v="bus"/>
    </relation>"#,
    )?)?;
    let original = xml::write(editor.document()).map_err(|e| e.to_string())?;
    let check = |data: &Snapshot| -> Result<(), String> {
        let stops = route_stops(data, -3).map_err(|e| format!("{e:?}"))?;
        assert!(stops.issues.is_empty());
        assert_eq!(stops.visits.len(), 3);
        for (i, pos, access) in [(0, 0, Access::EntryOnly), (2, 4, Access::ExitOnly)] {
            let v = stops.visits[i];
            let Evidence::Pair { stop, platform } = v.evidence else { return Err("Expected pair".into()) };
            assert_eq!(v.access, access);
            assert_eq!(stop.member.target, ObjectId::Node(NodeId(7)));
            assert_eq!(platform.member.target, ObjectId::Way(7));
            assert_eq!(stop.occurrence, Occurrence { parent: ObjectId::Relation(-3), position: pos });
            assert_eq!(platform.occurrence.position, pos + 1);
        }
        assert!(matches!(stops.visits[1].evidence, Evidence::Stop(Source { state: State::Missing, .. })));
        assert_eq!(stops.other[0].occurrence.position, 3);
        assert_eq!(stops.other[0].member.role.as_deref(), Some(""));
        Ok(())
    };
    check(&editor.document().snapshot)?;
    editor.apply([Edit::Role { relation: -3, at: 5, role: Some("platform_entry_only".into()) }])?;
    let changed = route_stops(&editor.document().snapshot, -3).map_err(|e| format!("{e:?}"))?;
    assert_eq!(changed.visits.len(), 3);
    assert_eq!(changed.visits[2].access, Access::Mixed);
    assert_eq!(changed.issues, [(Occurrence { parent: ObjectId::Relation(-3), position: 5 }, Issue::AccessMismatch)]);
    assert!(editor.undo());
    check(&editor.document().snapshot)?;
    assert_eq!(xml::write(editor.document()).map_err(|e| e.to_string())?, original);
    Ok(())
}
