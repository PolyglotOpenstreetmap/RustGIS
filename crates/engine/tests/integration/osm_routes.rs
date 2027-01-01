//! `osm.checkRoutes`: the public transport routes of an OSM file, checked without changing it.

use rustgis_engine::analysis::{control::Control, run_under};
use rustgis_engine::data::loss::LossCode;
use rustgis_engine::{Project, Session};
use serde_json::{Value, json};

/// Streets 1 to 5 east along one line with platforms 11 to 15 beside them, and a bus route from 9 on
/// for each list of members: a number of two figures is a platform, the others are streets.
fn town(routes: &[&str]) -> String {
    let mut text = String::from("<osm version='0.6' upload='never'>");
    for n in 1..=6 {
        text += &format!("<node id='{n}' lat='0' lon='0.00{n}'/>");
    }
    for n in 1..=5 {
        text += &format!(
            "<node id='1{n}' lat='0.0001' lon='0.00{n}5'><tag k='public_transport' v='platform'/><tag k='name' v='Stop {n}'/></node>"
        );
        text += &format!("<way id='{n}'><nd ref='{n}'/><nd ref='{}'/><tag k='highway' v='primary'/></way>", n + 1);
    }
    for (n, members) in routes.iter().enumerate() {
        text += &format!(
            "<relation id='{}'><tag k='type' v='route'/><tag k='route' v='bus'/><tag k='public_transport:version' v='2'/><tag k='name' v='Bus {n}'/>",
            n + 9
        );
        for id in members.split_whitespace() {
            let (kind, role) = if id.len() > 1 { ("node", "platform") } else { ("way", "") };
            text += &format!("<member type='{kind}' ref='{id}' role='{role}'/>");
        }
        text += "</relation>";
    }
    text + "</osm>"
}

struct File(std::path::PathBuf);

impl File {
    fn new(name: &str, text: &str) -> Self {
        let path = std::env::temp_dir().join(format!("rustgis-routes-{}-{name}", std::process::id()));
        std::fs::write(&path, text).unwrap();
        Self(path)
    }

    fn check(&self, mut more: Value) -> Result<(Value, Vec<String>), String> {
        more["path"] = json!(self.0.display().to_string());
        let mut s = Session::new(Project::default());
        let mark = s.notice_mark();
        let answer = s.run("osm.checkRoutes", &more).map_err(|e| e.to_string())?;
        assert!(s.map().layers.is_empty(), "nothing is added to the map");
        let losses = s.notices_since(mark).iter().filter_map(|n| Some((n.loss()?, n.text.clone()))).collect::<Vec<_>>();
        let left_out = |text: &str| text.contains("were not checked") || text.contains("could not be read");
        assert!(losses.iter().all(|(code, text)| !left_out(text) || *code == LossCode::DroppedFeature), "{losses:?}");
        let said = losses.into_iter().map(|(_, text)| text).collect();
        Ok((answer, said))
    }
}

impl Drop for File {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[test]
fn a_gap_is_told_with_its_number_and_a_good_route_gives_nothing() {
    let text = town(&["11 13 1 2 3", "11 13 1 3 2"]);
    let file = File::new("gap.osm", &text);
    let (answer, said) = file.check(json!({"ends": false})).unwrap();
    assert_eq!((&answer["checked"], &answer["counts"]), (&json!(2), &json!({"4": 1})), "{answer}");
    let finding = &answer["findings"][0];
    assert_eq!((&finding["check"], &finding["route"], &finding["name"]), (&json!(4), &json!(10), &json!("Bus 1")));
    assert!(finding["fix"].is_string() && finding["message"].is_string(), "{finding}");
    assert_eq!((&answer["truncated"], said.len()), (&json!(false), 0), "{said:?}");
    assert_eq!(std::fs::read_to_string(&file.0).unwrap(), text, "the file is as it was");
    // Only the good one.
    assert_eq!(file.check(json!({"ends": false, "routes": [9]})).unwrap().0["findings"], json!([]));
    // 6 and 7 are asked for unless turned off.
    assert!(file.check(json!({"routes": [9]})).unwrap().0["counts"]["6"].is_number());
}

#[test]
fn members_are_named_by_their_place_in_the_route() {
    // Street 5 is far from the others and stop 14 is at none of the ways.
    let file = File::new("members.osm", &town(&["11 14 13 1 2 3"]));
    let (answer, _) = file.check(json!({"ends": false})).unwrap();
    let findings = answer["findings"].as_array().unwrap();
    let stop = json!({"position": 2, "type": "node", "id": 14, "name": "Stop 4"});
    assert!(findings.iter().any(|f| f["members"].as_array().unwrap().contains(&stop)), "{answer}");
}

#[test]
fn what_is_left_out_is_told() {
    let text = town(&["11 13 1 2 3", "11 13 1 2 8", "11 13 1 3 2"]).replacen("v='2'", "v='1'", 1);
    let file = File::new("left.osm", &text);
    let (answer, said) = file.check(json!({"ends": false})).unwrap();
    assert_eq!((&answer["checked"], &answer["incomplete"], &answer["otherVersion"]), (&json!(1), &json!([10]), &json!([9])));
    assert_eq!(said.len(), 2, "{said:?}");
    let demand =
        File::new("demand.osm", &town(&["11 13 1 2 3"]).replacen("<tag k='route'", "<tag k='bus' v='on_demand'/><tag k='route'", 1));
    let (answer, said) = demand.check(json!({"ends": false})).unwrap();
    assert_eq!((&answer["checked"], &answer["onDemand"], said.len()), (&json!(0), &json!([9]), 1), "{said:?}");
    // Also when it is asked for by its number.
    let ferry = File::new("ferry.osm", &town(&["11 13 1 2 3"]).replacen("v='bus'", "v='ferry'", 1));
    for asked in [json!({}), json!({"routes": [9]})] {
        let (answer, said) = ferry.check(asked).unwrap();
        assert_eq!((&answer["checked"], &answer["notSupported"], said.len()), (&json!(0), &json!([9]), 1), "{said:?}");
        assert!(said[0].contains("no checks for their kind (ferry, "), "{said:?}");
    }
    // 10 lacks two ways, and 9 can't tell which.
    let large = [["11"].repeat(150), ["1"].repeat(150)].concat().join(" ");
    let large = File::new("large.osm", &town(&[&large, "11 15 1 4 5"]));
    let (answer, said) = large.check(json!({"ends": false})).unwrap();
    assert_eq!((&answer["checked"], &answer["tooLarge"], &answer["notCompared"]), (&json!(1), &json!([9]), &json!([9])));
    assert!(said.len() == 2 && said[0].contains("too many times") && said[1].contains("close a gap"), "{said:?}");
    // The counts have what the list leaves out.
    let (answer, said) = file.check(json!({"ends": false, "limit": 0})).unwrap();
    assert_eq!((&answer["findings"], &answer["counts"], &answer["truncated"]), (&json!([]), &json!({"4": 1}), &json!(true)));
    assert_eq!(said.len(), 3, "{said:?}");
}

#[test]
fn coordinates_that_are_rounded_are_told() {
    let file = File::new("round.osm", &town(&["11 13 1 2 3"]).replacen("lat='0.0001'", "lat='0.00010000001'", 1));
    let (_, said) = file.check(json!({"ends": false})).unwrap();
    assert!(said.len() == 1 && said[0].contains("rounded"), "{said:?}");
}

#[test]
fn an_overpass_answer_is_read_and_what_it_adds_is_told() {
    let text = town(&["11 13 1 3 2"]).replacen(
        " upload='never'>",
        "><note>From www.openstreetmap.org.</note><meta osm_base='2026-12-06T15:18:05Z'/>",
        1,
    );
    let (answer, said) = File::new("overpass.osm", &text).check(json!({"ends": false})).unwrap();
    assert_eq!(answer["counts"], json!({"4": 1}));
    assert!(said.len() == 1 && said[0].contains("2 XML elements"), "{said:?}");
}

#[test]
fn stop_areas_and_leisure_routes_are_checked_when_asked() {
    let area = "<tag k='type' v='public_transport'/><tag k='public_transport' v='stop_area'/>";
    let walk = "<member type='way' ref='1' role=''/><member type='way' ref='4' role=''/><tag k='type' v='route'/><tag k='route' v='foot'/>";
    let more = format!(
        "<relation id='30'><member type='node' ref='11' role='platform'/>{area}</relation><relation id='31'><member type='node' ref='99' role=''/>{area}</relation><relation id='32'>{walk}</relation></osm>"
    );
    // Stops with the tag of a route are still no routes.
    let town = town(&["11 13 1 2 3"]).replace("v='platform'/>", "v='platform'/><tag k='type' v='route'/>");
    let file = File::new("extra.osm", &town.replace("</osm>", &more));
    let (answer, said) = file.check(json!({"ends": false})).unwrap();
    assert_eq!((&answer["counts"], said.len()), (&json!({}), 0), "{said:?}");
    let (answer, said) = file.check(json!({"ends": false, "stopAreas": true, "leisure": true})).unwrap();
    // Four of the five platforms are in no stop area.
    assert_eq!(answer["counts"], json!({"14": 1, "16": 4, "30": 1}), "{answer}");
    assert_eq!(
        (&answer["stopAreasChecked"], &answer["leisureChecked"], &answer["incompleteStopAreas"]),
        (&json!(1), &json!(1), &json!([31]))
    );
    assert!(said.len() == 1 && said[0].contains("stop area"), "{said:?}");
    let find = |test: u8| answer["findings"].as_array().unwrap().iter().find(|f| f["check"] == json!(test)).unwrap();
    assert_eq!((&find(14)["object"], &find(14)["route"]), (&json!({"type": "relation", "id": 30}), &Value::Null));
    assert_eq!((&find(16)["object"]["type"], &find(16)["name"]), (&json!("node"), &json!("Stop 2")));
    let stops = answer["findings"].as_array().unwrap().iter().filter(|f| f["check"] == json!(16));
    assert!(stops.clone().all(|f| f["object"]["type"] == json!("node") && f["route"].is_null()), "{answer}");
    assert_eq!((&find(30)["route"], &find(30)["members"][0]["position"]), (&json!(32), &json!(2)));
}

#[test]
fn cancel_stops_it_at_every_step() {
    let file = File::new("cancel.osm", &town(&["11 13 1 2 3", "11 13 1 3 2"]));
    let run = |control: &std::sync::Arc<Control>| {
        run_under("Check", control, || file.check(json!({"ends": false, "stopAreas": true})).map(|(answer, _)| answer["checked"].clone()))
    };
    let whole = Control::cancelled_at_look(u64::MAX);
    assert_eq!(run(&whole).unwrap(), json!(2));
    // The reading, and each of the routes.
    assert!(whole.looked() >= 4, "{}", whole.looked());
    for look in 1..=whole.looked() {
        assert!(run(&Control::cancelled_at_look(look)).is_err_and(|e| e.contains("cancelled")), "look {look}");
    }
}

#[test]
fn what_cannot_be_checked_is_refused() {
    let file = File::new("bad.osm", &town(&["11 1"]));
    for bad in [
        json!({"routes": [1]}),
        json!({"routes": []}),
        json!({"routes": ["9"]}),
        json!({"ends": 1}),
        json!({"limit": -1}),
        json!({"stopAreas": "yes"}),
        json!({"stopAreas": true, "routes": [9]}),
    ] {
        assert!(file.check(bad.clone()).is_err(), "{bad}");
    }
    assert!(File::new("cut.osm", "<osm version='0.6'><node").check(json!({})).is_err());
    let packed = File::new("town.osm.pbf", "x").check(json!({})).unwrap_err();
    assert!(packed.contains("osmium"), "{packed}");
    let mut s = Session::new(Project::default());
    assert!(s.run("osm.checkRoutes", &json!({})).is_err());
    assert!(s.run("osm.checkRoutes", &json!({"path": std::env::temp_dir().join("rustgis-no-such.osm").display().to_string()})).is_err());
}
