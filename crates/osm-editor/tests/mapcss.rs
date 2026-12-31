use rustgis_data::osm::{
    model::{NodeId, Object, ObjectId},
    xml,
};
use rustgis_osm_editor::{
    edit::{Edit, Editor},
    mapcss::{EXAMPLE, MAX_BYTES, Sheet, Style, Symbol},
};

fn walk() -> Result<Editor, String> {
    Editor::new(xml::read(include_bytes!("../../data/src/osm/walk.osm")).map_err(|e| e.to_string())?)
}

fn object(e: &Editor, id: ObjectId) -> Result<&Object, String> {
    e.document().snapshot.get(id).ok_or("Missing test object".into())
}

#[test]
fn example_cascades_and_follows_tag_edits_and_undo() -> Result<(), String> {
    let mut e = walk()?;
    let sheet = Sheet::parse(EXAMPLE)?;
    let id = ObjectId::Way(-2);
    let at = |e: &Editor| -> Result<_, String> { Ok(sheet.style(object(e, id)?, 15, false).color) };
    let style = sheet.style(object(&e, id)?, 15, false);
    assert_eq!(style.color, Some([219, 93, 69, 255]));
    assert_eq!(style.width, Some(2.));
    assert_eq!(style.casing_width, Some(1.));
    assert_eq!(style.text, Some("Main path"));
    assert_eq!(sheet.style(object(&e, id)?, 14, false).text, None);
    assert_eq!(sheet.style(object(&e, ObjectId::Node(NodeId(-4)))?, 15, false).text, Some("West gate"));
    assert_eq!(sheet.style(object(&e, ObjectId::Relation(-1))?, 15, false), Style::default());
    e.apply([Edit::Tag(id, "highway".into(), Some("primary".into()))])?;
    assert_eq!(at(&e)?, Some([247, 198, 101, 255]));
    assert!(e.undo());
    assert_eq!(at(&e)?, Some([219, 93, 69, 255]));
    Ok(())
}

#[test]
fn closed_way_is_not_always_an_area() -> Result<(), String> {
    let doc = xml::read(
        br#"<osm version="0.6">
        <way id="1"><nd ref="1"/><nd ref="2"/><nd ref="3"/><nd ref="1"/><tag k="building" v="yes"/></way>
        <way id="2"><nd ref="1"/><nd ref="2"/><nd ref="3"/><nd ref="1"/><tag k="highway" v="secondary"/></way>
        <way id="3"><nd ref="1"/><nd ref="2"/><tag k="building" v="yes"/></way>
        </osm>"#,
    )
    .map_err(|e| e.to_string())?;
    let sheet = Sheet::parse("way:closed {width:5} area {fill-color:#abc; fill-opacity:0.4} line {color: red}")?;
    let style = |id| doc.snapshot.get(ObjectId::Way(id)).map(|o| sheet.style(o, 13, false)).ok_or("Missing way");
    assert_eq!(style(1)?.fill_color, Some([170, 187, 204, 255]));
    assert_eq!(style(1)?.fill_opacity, Some(0.4));
    assert_eq!(style(1)?.color, None);
    assert_eq!(style(2)?.width, Some(5.));
    assert_eq!(style(2)?.fill_color, None);
    assert_eq!(style(3)?.width, None);
    assert_eq!(style(3)?.color, Some([255, 0, 0, 255]));
    Ok(())
}

#[test]
fn quoted_values_zoom_and_state() -> Result<(), String> {
    let mut e = walk()?;
    let id = ObjectId::Node(NodeId(-3));
    e.apply([Edit::Tag(id, "name:fr".into(), Some("L'arrêt, [B] /*✓*/".into())), Edit::Tag(id, "route".into(), Some("bus; tram".into()))])?;
    let sheet = Sheet::parse(
        r#"/* comment */
        node|z-14[!bus] {symbol-size: 4px;}
        node|z15-17[name:fr='L\'arrêt, [B] /*✓*/'][route~=tram][name!=West] {symbol-shape:square; text:tag("name:fr");}
        node|z16:new:selected[name^=Jun][name$=tion][name*=ct] {symbol-fill-color: rgb(1,2,3)}
    "#,
    )?;
    let n = object(&e, id)?;
    assert_eq!(sheet.style(n, 14, false).symbol_size, Some(4.));
    assert_eq!(sheet.style(n, 15, false).symbol_shape, Some(Symbol::Square));
    assert_eq!(sheet.style(n, 17, false).text, Some("L'arrêt, [B] /*✓*/"));
    assert_eq!(sheet.style(n, 16, true).symbol_fill_color, Some([1, 2, 3, 255]));
    assert_eq!(sheet.style(n, 16, false).symbol_fill_color, None);
    assert_eq!(sheet.style(n, 18, true), Style::default());
    Ok(())
}

#[test]
fn unsupported_or_malformed_sheets_are_rejected_with_locations() {
    for s in [
        "way {",
        "area|z13-9 {}",
        "node {width:NaN;}",
        "/*",
        "node[foo='bad] {}",
        "node, {}",
        "relation {color:red}",
        "way {foo:1}",
        "node {color:#☃}",
        "way {width: 4 color: red;}",
        "node[bad] {opacity:2}",
        "node {icon-image: url('remote');}",
        "@import 'remote';",
        "node {text:eval(foo)}",
        "way::bridge {}",
        "node[foo=~/.*/] {}",
    ] {
        let input = format!("way {{ color: blue; }}\n{s}");
        assert!(Sheet::parse(&input).is_err_and(|e| e.starts_with("MapCSS line 2")), "{s}");
    }
    assert!(Sheet::parse(&" ".repeat(MAX_BYTES + 1)).is_err());
    assert!(Sheet::parse(&"node {}\n".repeat(257)).is_err());
    assert!(Sheet::parse(&format!("way{} {{}}", "[a]".repeat(13))).is_err());
    assert!(Sheet::parse(&format!("way {{ {} }}", "width:1;".repeat(33))).is_err());
}

#[test]
fn numeric_comparisons_are_finite_and_numeric() -> Result<(), String> {
    let mut e = walk()?;
    let id = ObjectId::Way(-2);
    let s = Sheet::parse("way:tagged[lanes>=2][lanes<12] {width:6} way[lanes>10] {width:7}")?;
    for (value, expected) in [("1", None), ("2", Some(6.)), ("10", Some(6.)), ("11", Some(7.)), ("inf", None), ("2 lanes", None)] {
        e.apply([Edit::Tag(id, "lanes".into(), Some(value.into()))])?;
        assert_eq!(s.style(object(&e, id)?, 15, false).width, expected);
    }
    assert!(Sheet::parse("way[width>NaN] {width:5}").is_err());
    Ok(())
}

#[test]
fn transit_rules_match_only_loaded_direct_relation_members() -> Result<(), String> {
    let e = walk()?;
    let data = &e.document().snapshot;
    let way = object(&e, ObjectId::Way(-2))?;
    let transit = Sheet::parse(rustgis_osm_editor::mapcss::TRANSIT)?;
    assert_eq!(transit.style_in(data, way, 15, false).width, None);
    let bus = Sheet::parse(&rustgis_osm_editor::mapcss::TRANSIT.replace("route=bus", "route=foot"))?;
    assert_eq!(bus.style_in(data, way, 15, false).width, Some(4.));
    assert_eq!(bus.style(way, 15, false).width, None);
    let node = object(&e, ObjectId::Node(NodeId(-3)))?;
    let direct = Sheet::parse("relation[type=route] > * {width: 3;}")?;
    assert_eq!(direct.style_in(data, node, 15, false).width, None);
    assert!(Sheet::parse("relation[type=route] {width: 3;}").is_err());
    Ok(())
}

#[test]
fn a_stop_position_names_its_vehicle() -> Result<(), String> {
    let sheet = Sheet::parse(rustgis_osm_editor::mapcss::CHECKS)?;
    for (key, found) in [("operator", 1), ("bus", 0), ("ferry", 0), ("monorail", 0), ("aerialway", 0)] {
        let text = format!(
            "<osm version='0.6'><node id='1' lat='0' lon='0'><tag k='public_transport' v='stop_position'/><tag k='{key}' v='yes'/></node></osm>"
        );
        let data = xml::read(text.as_bytes()).map_err(|e| e.to_string())?.snapshot;
        assert_eq!(sheet.validate(&data, &|| true).ok_or("cancelled")?.findings.len(), found, "{key}");
    }
    Ok(())
}

/// Notes on nodes, which come first, don't take the place of an error on a relation.
#[test]
fn many_notes_leave_room_for_an_error() -> Result<(), String> {
    use rustgis_osm_editor::mapcss::Level;
    let sheet = Sheet::parse("node { throwOther: \"note\"; } relation { throwError: \"error\"; }")?;
    let nodes: String = (1..=5003).map(|id| format!("<node id='{id}' lat='0' lon='0'/>")).collect();
    let data = xml::read(format!("<osm version='0.6'>{nodes}<relation id='1'/></osm>").as_bytes()).map_err(|e| e.to_string())?.snapshot;
    let report = sheet.validate(&data, &|| true).ok_or("cancelled")?;
    assert_eq!(report.findings.first().map(|f| (f.level, f.id)), Some((Level::Error, ObjectId::Relation(1))));
    assert_eq!((report.findings.len(), report.more), (5001, [0, 0, 3]));
    Ok(())
}

#[test]
fn a_sheet_checks_the_copy_without_styling_it() -> Result<(), String> {
    use rustgis_osm_editor::mapcss::{CHECKS, Level};
    let data = xml::read(
        br#"<osm version="0.6"><node id="1" lat="0" lon="0"><tag k="highway" v="bus_stop"/></node>
        <node id="2" lat="0" lon="1" action="delete"><tag k="highway" v="bus_stop"/></node><node id="3" lat="0" lon="1"/>
        <way id="4"><nd ref="1"/><nd ref="3"/><tag k="highway" v="road"/></way>
        <relation id="5"/><relation id="6"><member type="way" ref="4" role=""/><tag k="type" v="route_master"/>
        <tag k="route_master" v="bus"/></relation></osm>"#,
    )
    .map_err(|e| e.to_string())?
    .snapshot;
    let sheet = Sheet::parse(CHECKS)?;
    assert!(sheet.checks());
    let report = sheet.validate(&data, &|| true).ok_or("cancelled")?;
    let found: Vec<_> = report.findings.iter().map(|f| (f.level, f.id)).collect();
    let way = ObjectId::Way(4);
    let expected =
        [(Level::Error, way), (Level::Error, ObjectId::Relation(5)), (Level::Warning, way), (Level::Other, ObjectId::Node(NodeId(1)))];
    assert_eq!(found, expected);
    assert_eq!(report.more, [0; 3]);
    assert!(sheet.validate(&data, &|| false).is_none());
    let way = data.get(way).ok_or("no way")?;
    assert_eq!(sheet.style_in(&data, way, 15, true), Style::default());

    // Drawing rules find nothing; a zoom range doesn't hide a finding, `:selected` never holds.
    let sheet = Sheet::parse("way {width: 2;}")?;
    assert!(!sheet.checks() && sheet.validate(&data, &|| false).is_some_and(|r| r.findings.is_empty()));
    let sheet = Sheet::parse(r#"way|z18- {width: 2; throwOther: tr("far in");} way:selected {throwError: "no";}"#)?;
    let report = sheet.validate(&data, &|| true).ok_or("cancelled")?;
    assert_eq!(report.findings.iter().map(|f| f.message.as_str()).collect::<Vec<_>>(), ["far in"]);
    for bad in [
        "relation {throwError: '';}",
        "relation {throwError: 'a {0.key}';}",
        "relation[a] {throwError: 'x'; width: 2;}",
        "node {throwError: tr('x';}",
    ] {
        assert!(Sheet::parse(bad).is_err(), "{bad}");
    }
    Ok(())
}

/// The style a copy opens with tells apart what a mapper looks for, areas and points included.
#[test]
fn the_standard_style_tells_the_usual_objects_apart() -> Result<(), String> {
    use rustgis_osm_editor::mapcss::STANDARD;
    let sheet = Sheet::parse(STANDARD)?;
    let ring = r#"<nd ref="1"/><nd ref="2"/><nd ref="3"/><nd ref="1"/>"#;
    let line = r#"<nd ref="1"/><nd ref="2"/>"#;
    let ways = [
        (line, "highway", "motorway"),
        (line, "highway", "trunk"),
        (line, "highway", "primary"),
        (line, "highway", "secondary"),
        (line, "highway", "tertiary"),
        (line, "highway", "residential"),
        (line, "highway", "footway"),
        (line, "highway", "cycleway"),
        (line, "highway", "track"),
        (line, "railway", "rail"),
        (line, "railway", "tram"),
        (line, "waterway", "stream"),
        (ring, "building", "yes"),
        (ring, "landuse", "forest"),
        (ring, "natural", "water"),
    ];
    let mut text =
        String::from(r#"<osm version="0.6"><node id="1" lat="0" lon="0"/><node id="2" lat="0" lon="1"/><node id="3" lat="1" lon="1"/>"#);
    for (id, (nodes, key, value)) in ways.iter().enumerate() {
        text += &format!(r#"<way id="{}">{nodes}<tag k="{key}" v="{value}"/></way>"#, id + 1);
    }
    text += r#"<node id="4" lat="0" lon="0"><tag k="highway" v="bus_stop"/></node>
        <node id="5" lat="0" lon="0"><tag k="public_transport" v="stop_position"/></node></osm>"#;
    let data = xml::read(text.as_bytes()).map_err(|e| e.to_string())?.snapshot;
    let mut colors = std::collections::BTreeSet::new();
    for (id, (nodes, key, value)) in ways.iter().enumerate() {
        let style = sheet.style(data.get(ObjectId::Way(id as i64 + 1)).ok_or("Missing way")?, 17, false);
        // Water is one blue, as a line and as an area.
        assert!(colors.insert(style.color) || *value == "water", "{key}={value} looks like another");
        assert_eq!(style.fill_color.is_some(), *nodes == ring, "{key}={value}");
        let dashed = style.dashes.is_some_and(|d| !d.is_empty());
        assert_eq!(dashed, ["footway", "cycleway", "track", "rail"].contains(value), "{key}={value}");
    }
    let point = |id| data.get(ObjectId::Node(NodeId(id))).map(|o| sheet.style(o, 17, false)).ok_or("Missing node");
    assert_ne!(point(4)?.symbol_fill_color, point(5)?.symbol_fill_color);
    assert!(point(4)?.symbol_size > point(1)?.symbol_size);
    Ok(())
}

#[test]
fn dashes_alternate_and_are_bounded() -> Result<(), String> {
    let e = walk()?;
    let way = object(&e, ObjectId::Way(-2))?;
    for (value, expected) in [("6, 3", vec![6., 3.]), ("4", vec![4., 4.]), ("none", vec![])] {
        let sheet = Sheet::parse(&format!("way {{ dashes: {value}; z-index: -2.5; }}"))?;
        let style = sheet.style(way, 15, false);
        assert_eq!((style.dashes, style.z_index), (Some(expected.as_slice()), Some(-2.5)));
    }
    for bad in ["dashes: 0, 3", "dashes: ", "dashes: 1,2,3,4,5,6,7,8,9", "dashes: NaN", "z-index: NaN", "z-index: 101"] {
        assert!(Sheet::parse(&format!("way {{ {bad}; }}")).is_err(), "{bad}");
    }
    Ok(())
}

/// More keys than there are bits to pass selectors over by: the last ones match all the same.
#[test]
fn a_sheet_of_many_keys_still_matches_the_last() -> Result<(), String> {
    let mut e = walk()?;
    let id = ObjectId::Way(-2);
    let rules: String = (0..200).map(|n| format!("way[key{n}=yes] {{ width: {}; }}\n", 1 + n % 60)).collect();
    let sheet = Sheet::parse(&rules)?;
    assert_eq!(sheet.style(object(&e, id)?, 15, false).width, None);
    for (n, width) in [(5, 6.), (127, 8.), (128, 9.), (199, 20.)] {
        e.apply([Edit::Tag(id, format!("key{n}"), Some("yes".into()))])?;
        assert_eq!(sheet.style(object(&e, id)?, 15, false).width, Some(width), "key{n}");
    }
    Ok(())
}
