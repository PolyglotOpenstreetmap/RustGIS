use rustgis_data::osm::{
    model::{NodeId, Position},
    xml,
};
use rustgis_osm_editor::edit::{Edit, Editor};
/// Ways before their nodes, edits, undo and redo leave the index as one built from nothing.
#[test]
fn the_index_kept_in_step_is_the_index_rebuilt() -> Result<(), String> {
    let mut body = String::from("<osm version='0.6'>");
    for way in 1..=40 {
        body.push_str(&format!("<way id='{way}' version='1'>"));
        for k in 0..6 {
            body.push_str(&format!("<nd ref='{}'/>", (way * 5 + k) % 180 + 1));
        }
        body.push_str("</way>");
    }
    for node in 1..=180 {
        body.push_str(&format!("<node id='{node}' version='1' lat='50.{:04}' lon='4.{:04}'/>", node * 37 % 9000, node * 91 % 9000));
    }
    body.push_str("</osm>");
    let mut editor = Editor::new(xml::read(body.as_bytes()).map_err(|e| e.to_string())?)?;
    let check = |editor: &Editor, step: &str| {
        let data = &editor.document().snapshot;
        assert!(data.spatial_index_is_current(), "{step}");
    };
    check(&editor, "loaded");
    // A fixed sequence standing in for chance: the same every run.
    let mut seed = 0x2545_f491_4f6c_dd1d_u64;
    let mut next = |below: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % below
    };
    for step in 0..400 {
        let node = NodeId(next(180) as i64 + 1);
        match next(6) {
            // Near moves, and far ones that turn a way wide and back.
            0 | 1 => {
                let p = Position { lon_e7: 40_000_000 + next(9_000_000) as i64, lat_e7: 500_000_000 + next(9_000_000) as i64 };
                editor.apply([Edit::Move(node, p)])?;
            }
            2 => {
                let p = Position { lon_e7: next(1_700_000_000) as i64, lat_e7: next(800_000_000) as i64 };
                editor.apply([Edit::Move(node, p)])?;
            }
            3 => {
                editor.apply([Edit::InsertNode { way: next(40) as i64 + 1, at: 0, node }])?;
            }
            4 => {
                editor.undo();
            }
            _ => {
                editor.redo();
            }
        }
        check(&editor, &format!("step {step}"));
    }
    while editor.undo() {}
    check(&editor, "all undone");
    Ok(())
}
