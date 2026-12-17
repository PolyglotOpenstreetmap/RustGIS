//! Where nodes and ways are, so a view asks for what it shows and not for everything loaded.
//! A grid over ten-millionths of a degree, kept in step with the snapshot's objects.
use super::model::{Action, Element, NodeId, ObjectId, Position, Snapshot};
use std::collections::{BTreeMap, BTreeSet};

/// Cells are 2^13 ten-millionths of a degree on a side: about 90 m north to south.
const SHIFT: u32 = 13;
/// A way whose box covers more cells than this is kept apart and checked on every query.
const WIDE: u64 = 256;

type Cell = (i32, i32);

/// A box in ten-millionths of a degree, edges included.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Area {
    pub west: i32,
    pub south: i32,
    pub east: i32,
    pub north: i32,
}

/// Where the data of a file is, as its start says: found without reading the rest of it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Whereabouts {
    /// The extent the file gives for its data.
    Extent(Area),
    /// The first node with a position, in a file that gives no extent.
    Near(Position),
}

impl Area {
    pub const WORLD: Self = Self { west: -1_800_000_000, south: -900_000_000, east: 1_800_000_000, north: 900_000_000 };

    /// The box around west, south, east and north in degrees: outwards to the next ten-millionth
    /// of a degree, and no further than the world. `None` when a side is not a number, or the
    /// sides are out of order.
    pub fn from_degrees([west, south, east, north]: [f64; 4]) -> Option<Self> {
        if !(west <= east && south <= north) || [west, south, east, north].iter().any(|n| !n.is_finite()) {
            return None;
        }
        // A side that is a ten-millionth already stays where it is, whatever its last bits say.
        let e7 = |degrees: f64, limit: f64, up: bool| {
            let n = degrees.clamp(-limit, limit) * 1e7;
            let near = n.round();
            (if (n - near).abs() < 1e-4 {
                near
            } else if up {
                n.ceil()
            } else {
                n.floor()
            }) as i32
        };
        Some(Self { west: e7(west, 180., false), south: e7(south, 90., false), east: e7(east, 180., true), north: e7(north, 90., true) })
    }

    /// West, south, east and north in degrees.
    pub fn degrees(&self) -> [f64; 4] {
        [self.west, self.south, self.east, self.north].map(|n| f64::from(n) / 1e7)
    }

    fn point(p: (i32, i32)) -> Self {
        Self { west: p.0, south: p.1, east: p.0, north: p.1 }
    }

    fn with(self, p: (i32, i32)) -> Self {
        Self { west: self.west.min(p.0), south: self.south.min(p.1), east: self.east.max(p.0), north: self.north.max(p.1) }
    }

    pub fn intersects(&self, other: &Self) -> bool {
        self.west <= other.east && other.west <= self.east && self.south <= other.north && other.south <= self.north
    }

    fn cells(&self) -> (Cell, Cell) {
        ((self.west >> SHIFT, self.south >> SHIFT), (self.east >> SHIFT, self.north >> SHIFT))
    }

    fn cell_count(&self) -> u64 {
        let (a, b) = self.cells();
        (b.0 as i64 - a.0 as i64 + 1).max(0) as u64 * (b.1 as i64 - a.1 as i64 + 1).max(0) as u64
    }

    /// The cell's own box.
    fn of(cell: Cell) -> Self {
        let side = (1 << SHIFT) - 1;
        Self { west: cell.0 << SHIFT, south: cell.1 << SHIFT, east: (cell.0 << SHIFT) + side, north: (cell.1 << SHIFT) + side }
    }
}

/// A position a view can show: inside WGS84's bounds. Others are kept as data and drawn nowhere.
fn place(p: Position) -> Option<(i32, i32)> {
    (p.lon_e7.unsigned_abs() <= 1_800_000_000 && p.lat_e7.unsigned_abs() <= 900_000_000).then_some((p.lon_e7 as i32, p.lat_e7 as i32))
}

fn cell(p: (i32, i32)) -> Cell {
    (p.0 >> SHIFT, p.1 >> SHIFT)
}

fn add<T: Ord + Copy>(list: &mut Vec<T>, id: T) {
    // A file lists IDs in rising order, so most arrive at the end.
    if list.last().is_none_or(|last| *last < id) {
        list.push(id);
    } else if let Err(at) = list.binary_search(&id) {
        list.insert(at, id);
    }
}

fn take<T: Ord + Copy>(map: &mut BTreeMap<Cell, Vec<T>>, cell: Cell, id: T) {
    if let Some(list) = map.get_mut(&cell) {
        if let Ok(at) = list.binary_search(&id) {
            list.remove(at);
        }
        if list.is_empty() {
            map.remove(&cell);
        }
    }
}

/// Lists are sorted by ID. A way is listed in every cell its box touches, or in `wide`.
#[derive(Debug, Default, Eq, PartialEq)]
pub(super) struct Spatial {
    nodes: BTreeMap<Cell, Vec<NodeId>>,
    ways: BTreeMap<Cell, Vec<i64>>,
    wide: BTreeSet<i64>,
    /// The box of each way with at least one placed node.
    boxes: BTreeMap<i64, Area>,
}

impl Spatial {
    fn add_node(&mut self, id: NodeId, p: (i32, i32)) {
        add(self.nodes.entry(cell(p)).or_default(), id);
    }

    fn remove_node(&mut self, id: NodeId, p: (i32, i32)) {
        take(&mut self.nodes, cell(p), id);
    }

    fn set_way(&mut self, id: i64, area: Option<Area>) {
        if let Some(old) = self.boxes.remove(&id)
            && !self.wide.remove(&id)
        {
            let (a, b) = old.cells();
            for x in a.0..=b.0 {
                for y in a.1..=b.1 {
                    take(&mut self.ways, (x, y), id);
                }
            }
        }
        let Some(area) = area else { return };
        self.boxes.insert(id, area);
        if area.cell_count() > WIDE {
            self.wide.insert(id);
            return;
        }
        let (a, b) = area.cells();
        for x in a.0..=b.0 {
            for y in a.1..=b.1 {
                add(self.ways.entry((x, y)).or_default(), id);
            }
        }
    }

    /// A node of the way has arrived: its box can only grow.
    fn extend_way(&mut self, id: i64, p: (i32, i32)) {
        let old = self.boxes.get(&id).copied();
        let new = old.map_or(Area::point(p), |a| a.with(p));
        if old != Some(new) {
            self.set_way(id, Some(new));
        }
    }
}

/// The occupied cells of `map` that touch `area`, in cell order.
fn touched<T>(map: &BTreeMap<Cell, Vec<T>>, area: Area) -> impl Iterator<Item = (Cell, &Vec<T>)> {
    let (a, b) = area.cells();
    // An area turned inside out holds nothing; a range may not run backwards, so it is not asked.
    let real = a.0 <= b.0 && a.1 <= b.1;
    map.range((a.0, i32::MIN)..=(b.0.max(a.0), i32::MAX))
        .filter(move |((_, y), _)| real && (a.1..=b.1).contains(y))
        .map(|(c, list)| (*c, list))
}

impl Snapshot {
    /// Where a node is drawn and picked. A node deleted or not visible stays in the snapshot,
    /// for inspection and undo, and is nowhere here: not counted, dotted, or part of a way's box.
    fn node_place(&self, id: NodeId) -> Option<(i32, i32)> {
        let node = self.get(ObjectId::Node(id))?;
        if node.metadata.action == Some(Action::Delete) || node.metadata.visible == Some(false) {
            return None;
        }
        match node.element {
            Element::Node { position, .. } => position.and_then(place),
            _ => None,
        }
    }

    fn way_box(&self, id: i64) -> Option<Area> {
        let Element::Way { nodes, .. } = &self.get(ObjectId::Way(id))?.element else { return None };
        nodes.iter().filter_map(|n| self.node_place(*n)).fold(None, |area, p| Some(area.map_or(Area::point(p), |a: Area| a.with(p))))
    }

    fn parent_ways(&self, id: NodeId) -> BTreeSet<i64> {
        self.parents(ObjectId::Node(id)).filter_map(|p| if let ObjectId::Way(w) = p.parent { Some(w) } else { None }).collect()
    }

    /// Indexes an object just inserted, which was not there before.
    pub(super) fn placed(&mut self, id: ObjectId) {
        match id {
            ObjectId::Node(node) => {
                let Some(p) = self.node_place(node) else { return };
                self.spatial.add_node(node, p);
                // Ways loaded before their nodes resolve here, a node at a time.
                for way in self.parent_ways(node) {
                    self.spatial.extend_way(way, p);
                }
            }
            ObjectId::Way(way) => {
                let area = self.way_box(way);
                self.spatial.set_way(way, area);
            }
            ObjectId::Relation(_) => {}
        }
    }

    /// Takes an object about to be removed or replaced out of the index.
    pub(super) fn displaced(&mut self, id: ObjectId) {
        match id {
            ObjectId::Node(node) => {
                if let Some(p) = self.node_place(node) {
                    self.spatial.remove_node(node, p);
                }
            }
            ObjectId::Way(way) => self.spatial.set_way(way, None),
            ObjectId::Relation(_) => {}
        }
    }

    /// After a node was exchanged: the ways through it are boxed again, as a box may shrink.
    pub(super) fn node_changed(&mut self, node: NodeId) {
        for way in self.parent_ways(node) {
            let area = self.way_box(way);
            self.spatial.set_way(way, area);
        }
    }

    /// The index as built from nothing, which the one kept in step must equal.
    pub(super) fn respaced(&self) -> Spatial {
        let mut fresh = Spatial::default();
        for o in self.objects() {
            match o.id() {
                ObjectId::Node(node) => {
                    if let Some(p) = self.node_place(node) {
                        fresh.add_node(node, p);
                    }
                }
                ObjectId::Way(way) => fresh.set_way(way, self.way_box(way)),
                ObjectId::Relation(_) => {}
            }
        }
        fresh
    }

    /// Nodes in the cells `area` touches, by cell then ID: all those inside it, and near ones.
    pub fn nodes_in(&self, area: Area) -> impl Iterator<Item = NodeId> + '_ {
        touched(&self.spatial.nodes, area).flat_map(|(_, list)| list.iter().copied())
    }

    /// Ways whose box meets `area`, by ID, each once.
    pub fn ways_in(&self, area: Area) -> Vec<i64> {
        let near: BTreeSet<i64> = touched(&self.spatial.ways, area).flat_map(|(_, list)| list.iter().copied()).collect();
        let meets = |id: &i64| self.spatial.boxes.get(id).is_some_and(|b| b.intersects(&area));
        let mut ways: Vec<i64> = near.into_iter().chain(self.spatial.wide.iter().copied()).filter(meets).collect();
        ways.sort_unstable();
        ways
    }

    /// Each occupied cell `area` touches, with the number of nodes in it.
    pub fn crowd(&self, area: Area) -> impl Iterator<Item = (Area, usize)> + '_ {
        touched(&self.spatial.nodes, area).map(|(cell, list)| (Area::of(cell), list.len()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::osm::edit::{Edit, Editor};
    use crate::osm::xml;

    fn area(west: f64, south: f64, east: f64, north: f64) -> Area {
        Area { west: (west * 1e7) as i32, south: (south * 1e7) as i32, east: (east * 1e7) as i32, north: (north * 1e7) as i32 }
    }

    #[test]
    fn a_view_gets_what_is_in_it() -> Result<(), String> {
        let doc = xml::read(
            b"<osm version='0.6'>
            <node id='1' lat='50.0' lon='4.0'/><node id='2' lat='50.001' lon='4.001'/>
            <node id='3' lat='51.0' lon='5.0'/><node id='4' lat='-33.9' lon='151.2'/>
            <node id='5'/><node id='6' lat='95' lon='4'/>
            <way id='1'><nd ref='1'/><nd ref='2'/></way>
            <way id='2'><nd ref='1'/><nd ref='3'/></way>
            <way id='3'><nd ref='4'/><nd ref='5'/><nd ref='99'/></way>
            <way id='4'><nd ref='5'/><nd ref='6'/></way>
            </osm>",
        )
        .map_err(|e| e.to_string())?;
        let data = &doc.snapshot;
        let brussels = area(3.99, 49.99, 4.01, 50.01);
        assert_eq!(data.nodes_in(brussels).collect::<Vec<_>>(), [NodeId(1), NodeId(2)]);
        // The long way's box crosses the view though only one end is in it.
        assert_eq!(data.ways_in(brussels), [1, 2]);
        // Its box, not its line, is what is known: a view between its ends still gets it.
        assert_eq!(data.ways_in(area(4.4, 50.4, 4.6, 50.6)), [2]);
        assert_eq!(data.ways_in(area(151.0, -34.0, 151.5, -33.5)), [3]);
        // A node without a usable position is nowhere, and a way of only such nodes with it.
        assert_eq!(data.nodes_in(Area::WORLD).count(), 4);
        assert_eq!(data.ways_in(Area::WORLD), [1, 2, 3]);
        assert_eq!(data.crowd(brussels).map(|(_, n)| n).sum::<usize>(), 2);
        assert_eq!(data.nodes_in(area(10.0, 10.0, 9.0, 9.0)).count(), 0);
        Ok(())
    }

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
            assert!(data.spatial == data.respaced(), "{step}");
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
}
