//! An area out of an OSM PBF file of any size, as the objects themselves with their metadata.
//! See <https://wiki.openstreetmap.org/wiki/PBF_Format>. No GIS feature conversion.

use super::model::{Element, Member, Metadata, NodeId, Object, ObjectId, Position, Text, Timestamp};
use super::spatial::{Area, Whereabouts};
use super::xml::{Document, Selection};
use super::{MAX_BLOB, MAX_PACKED, Pb, Wire, known_feature, zigzag};
use crate::{DataError, Result};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};

/// The longest block header the format allows, in bytes.
const MAX_BLOB_HEADER: usize = 64 * 1024;

fn bad(message: impl std::fmt::Display) -> DataError {
    DataError::Format(format!("OSM PBF: {message}"))
}

fn cut() -> DataError {
    bad("the file ends inside a block")
}

/// What a block of the file holds.
enum Kind {
    Header,
    Data,
    Other,
}

/// Reads up to `len` bytes of `input` into `buf` in place of what it held; fewer at the end of
/// the file.
fn fill(input: &mut impl Read, buf: &mut Vec<u8>, len: usize) -> Result<usize> {
    buf.clear();
    Ok(input.by_ref().take(len as u64).read_to_end(buf)?)
}

/// The next block of `input` and its data, inflated; `None` at the end of the file. `buf` holds
/// the block as it is in the file. A block that is neither header nor data is passed over with
/// no data.
fn blob(input: &mut impl Read, buf: &mut Vec<u8>) -> Result<Option<(Kind, Vec<u8>)>> {
    match fill(input, buf, 4)? {
        0 => return Ok(None),
        4 => {}
        _ => return Err(cut()),
    }
    let len = buf.first_chunk::<4>().map(|b| u32::from_be_bytes(*b)).ok_or_else(cut)? as usize;
    if len > MAX_BLOB_HEADER {
        return Err(bad("a block header larger than the format allows"));
    }
    if fill(input, buf, len)? != len {
        return Err(cut());
    }
    let (mut kind, mut size) = (Kind::Other, None);
    let mut header = Pb::new(buf);
    while let Some((f, v)) = header.next()? {
        match (f, v) {
            (1, Wire::Bytes(b"OSMHeader")) => kind = Kind::Header,
            (1, Wire::Bytes(b"OSMData")) => kind = Kind::Data,
            (3, Wire::Varint(n)) => size = Some(n),
            _ => {}
        }
    }
    // Refused before any of it is read: the size is the file's own word.
    let size = usize::try_from(size.ok_or_else(|| bad("a block without a size"))?)
        .ok()
        .filter(|size| *size <= MAX_BLOB)
        .ok_or_else(|| bad("a block larger than the format allows"))?;
    if fill(input, buf, size)? != size {
        return Err(cut());
    }
    if matches!(kind, Kind::Other) {
        return Ok(Some((kind, vec![])));
    }
    let mut data = None;
    let mut b = Pb::new(buf);
    while let Some((f, v)) = b.next()? {
        match (f, v) {
            (1, Wire::Bytes(raw)) => data = Some(raw.to_vec()),
            (3, Wire::Bytes(z)) => {
                data = Some(
                    miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(z, MAX_BLOB)
                        .map_err(|_| bad("a damaged or oversized compressed block"))?,
                )
            }
            (4 | 6 | 7, _) => return Err(DataError::Unsupported("OSM PBF blocks compressed with LZMA, LZ4 or Zstandard".into())),
            _ => {}
        }
    }
    Ok(Some((kind, data.ok_or_else(|| bad("an empty block"))?)))
}

/// The values of each of `fields` in `message`, packed or one by one, in the order met.
fn lists<const N: usize>(message: &[u8], fields: [u64; N]) -> Result<[Vec<u64>; N]> {
    let mut out: [Vec<u64>; N] = std::array::from_fn(|_| Vec::new());
    let mut p = Pb::new(message);
    while let Some((f, v)) = p.next()? {
        let Some(list) = fields.iter().position(|field| *field == f).and_then(|i| out.get_mut(i)) else { continue };
        let mut push = |v: u64| {
            if list.len() >= MAX_PACKED {
                return Err(bad(format!("a list of more than {MAX_PACKED} values")));
            }
            list.push(v);
            Ok(())
        };
        match v {
            Wire::Varint(v) => push(v)?,
            Wire::Bytes(b) => {
                let mut values = Pb::new(b);
                while values.i < b.len() {
                    push(values.varint().ok_or_else(|| bad("a list that ends inside a value"))?)?;
                }
            }
            Wire::Other => {}
        }
    }
    Ok(out)
}

/// The message in `field` of `message`, if it has one.
fn sub(message: &[u8], field: u64) -> Result<Option<&[u8]>> {
    let mut found = None;
    let mut p = Pb::new(message);
    while let Some((f, v)) = p.next()? {
        if let (true, Wire::Bytes(b)) = (f == field, v) {
            found = Some(b);
        }
    }
    Ok(found)
}

/// Delta-coded signed values, summed.
fn summed(list: &[u64]) -> impl Iterator<Item = i64> + Clone + '_ {
    list.iter().scan(0i64, |sum, v| {
        *sum = sum.wrapping_add(zigzag(*v));
        Some(*sum)
    })
}

fn scalar(list: &[u64]) -> u64 {
    list.last().copied().unwrap_or(0)
}

/// An object's metadata as the file has it: zero where it has none.
#[derive(Default)]
struct Info {
    version: i64,
    timestamp: i64,
    changeset: i64,
    uid: i64,
    /// Index of the user's name in the string table.
    user: i64,
    /// Given in history files only.
    visible: Option<bool>,
}

impl Info {
    fn of(message: Option<&[u8]>) -> Result<Self> {
        let mut info = Self::default();
        let mut p = Pb::new(message.unwrap_or_default());
        while let Some((f, v)) = p.next()? {
            let Wire::Varint(v) = v else { continue };
            match f {
                1 => info.version = v as i64,
                2 => info.timestamp = v as i64,
                3 => info.changeset = v as i64,
                4 => info.uid = v as i64,
                5 => info.user = i64::try_from(v).unwrap_or(-1),
                6 => info.visible = Some(v != 0),
                _ => {}
            }
        }
        Ok(info)
    }
}

/// What a primitive block says once for all its objects.
struct Block<'a> {
    strings: Vec<&'a [u8]>,
    /// The users' names already taken out of the string table, by index.
    users: HashMap<i64, Text>,
    /// Nanodegrees per unit of a coordinate, and milliseconds per unit of a timestamp.
    granularity: i64,
    date_granularity: i64,
    lat_offset: i64,
    lon_offset: i64,
}

impl Block<'_> {
    /// A string of the table that an object kept uses: text OSM XML can hold too.
    fn text(&self, index: u64) -> Result<&str> {
        let bytes =
            usize::try_from(index).ok().and_then(|i| self.strings.get(i)).ok_or_else(|| bad("a string index past the string table"))?;
        std::str::from_utf8(bytes).ok().filter(|text| super::tags::valid_text(text)).ok_or_else(|| bad("text that is not valid UTF-8 text"))
    }

    /// The tags of an object kept, each counted against what the area may hold before it is copied.
    fn tags(&self, pairs: impl Iterator<Item = (u64, u64)>, held: &mut Selection) -> Result<Vec<(String, String)>> {
        pairs
            .map(|(k, v)| {
                let (k, v) = (self.text(k)?, self.text(v)?);
                held.hold(k.len() + v.len())?;
                Ok((k.to_owned(), v.to_owned()))
            })
            .collect()
    }

    fn tags_of(&self, keys: &[u64], vals: &[u64], held: &mut Selection) -> Result<Vec<(String, String)>> {
        if keys.len() != vals.len() {
            return Err(bad("tag keys and values of different counts"));
        }
        self.tags(keys.iter().copied().zip(vals.iter().copied()), held)
    }

    /// Ten-millionths of a degree, exactly: the file's precision is not rounded away.
    fn e7(&self, offset: i64, value: i64) -> Result<i64> {
        let nano =
            self.granularity.checked_mul(value).and_then(|n| n.checked_add(offset)).ok_or_else(|| bad("a coordinate out of range"))?;
        if nano % 100 != 0 {
            return Err(bad("a coordinate finer than 1e-7 degree"));
        }
        Ok(nano / 100)
    }

    fn position(&self, lat: i64, lon: i64) -> Result<Position> {
        Ok(Position { lon_e7: self.e7(self.lon_offset, lon)?, lat_e7: self.e7(self.lat_offset, lat)? })
    }

    /// Zero, or a version below one, is how the format says a value is not there.
    fn metadata(&mut self, info: &Info, names: &mut HashSet<Text>) -> Result<Metadata> {
        let timestamp = match info.timestamp {
            t if t > 0 => {
                let ms = t.checked_mul(self.date_granularity).ok_or_else(|| bad("a timestamp out of range"))?;
                Some(Timestamp::from_millis(ms))
            }
            _ => None,
        };
        let user = match (info.user, self.users.get(&info.user)) {
            (0, _) => None,
            (_, Some(name)) => Some(name.clone()),
            (index, None) => {
                let name = self.text(u64::try_from(index).map_err(|_| bad("a string index past the string table"))?)?;
                let name = names.get(name).cloned().unwrap_or_else(|| {
                    let name = Text::from(name);
                    names.insert(name.clone());
                    name
                });
                self.users.insert(index, name.clone());
                Some(name)
            }
        };
        Ok(Metadata {
            action: None,
            version: u64::try_from(info.version).ok().filter(|v| *v > 0),
            changeset: Some(info.changeset).filter(|c| *c > 0),
            timestamp,
            uid: Some(info.uid).filter(|u| *u > 0),
            user: user.filter(|name| !name.is_empty()),
            visible: info.visible,
        })
    }
}

/// One pass over the file, or the second.
struct Pass {
    selection: Selection,
    /// The users' names kept so far, so objects by one user share one copy of the name.
    names: HashSet<Text>,
    objects: Vec<Object>,
    /// Whether this is the second pass, which takes the nodes left out by the first.
    second: bool,
    /// Whether the second pass has reached the ways: no node follows them.
    done: bool,
}

impl Pass {
    /// Reads `input` to its end, or to where the pass has all it wants. The writing program's
    /// name, where the header gives one OSM XML can hold.
    fn read(&mut self, mut input: impl Read, cancel: &AtomicBool) -> Result<Option<String>> {
        let mut buf = Vec::new();
        let mut generator = None;
        let mut headed = false;
        while !self.done {
            if cancel.load(Ordering::Relaxed) {
                return Err(DataError::Cancelled);
            }
            let Some((kind, data)) = blob(&mut input, &mut buf)? else { break };
            match kind {
                Kind::Header => {
                    headed = true;
                    let mut p = Pb::new(&data);
                    while let Some((f, v)) = p.next()? {
                        match (f, v) {
                            (4, Wire::Bytes(feature)) => {
                                let feature = String::from_utf8_lossy(feature);
                                if !known_feature(&feature) {
                                    return Err(DataError::Unsupported(format!("OSM PBF feature '{feature}'")));
                                }
                            }
                            (16, Wire::Bytes(program)) => {
                                generator = std::str::from_utf8(program)
                                    .ok()
                                    .filter(|p| !p.is_empty() && super::tags::valid_text(p))
                                    .map(str::to_owned);
                            }
                            _ => {}
                        }
                    }
                }
                // The header says how the data is to be read, so it comes first.
                Kind::Data if !headed => break,
                Kind::Data => self.block(&data)?,
                Kind::Other => {}
            }
        }
        if !headed {
            return Err(super::bad("no OSMHeader block"));
        }
        Ok(generator)
    }

    fn block(&mut self, data: &[u8]) -> Result<()> {
        let mut block =
            Block { strings: vec![], users: HashMap::new(), granularity: 100, date_granularity: 1000, lat_offset: 0, lon_offset: 0 };
        let mut groups = Vec::new();
        let unit = |v: u64| i64::try_from(v).ok().filter(|v| *v > 0).ok_or_else(|| bad("a granularity below one"));
        let mut p = Pb::new(data);
        while let Some((f, v)) = p.next()? {
            match (f, v) {
                (1, Wire::Bytes(table)) => {
                    let mut s = Pb::new(table);
                    while let Some((f, v)) = s.next()? {
                        if let (1, Wire::Bytes(b)) = (f, v) {
                            if block.strings.len() >= MAX_PACKED {
                                return Err(bad(format!("a string table of more than {MAX_PACKED} strings")));
                            }
                            block.strings.push(b);
                        }
                    }
                }
                (2, Wire::Bytes(group)) => groups.push(group),
                (17, Wire::Varint(v)) => block.granularity = unit(v)?,
                (18, Wire::Varint(v)) => block.date_granularity = unit(v)?,
                (19, Wire::Varint(v)) => block.lat_offset = v as i64,
                (20, Wire::Varint(v)) => block.lon_offset = v as i64,
                _ => {}
            }
        }
        for group in groups {
            let mut p = Pb::new(group);
            while let Some((f, v)) = p.next()? {
                let Wire::Bytes(m) = v else { continue };
                match f {
                    1 => self.node(&mut block, m)?,
                    2 => self.dense(&mut block, m)?,
                    3 | 4 if self.second => self.done = true,
                    3 => self.way(&mut block, m)?,
                    4 => self.relation(&mut block, m)?,
                    _ => {}
                }
            }
        }
        Ok(())
    }

    /// Whether the pass keeps the node at `place`, its latitude and longitude as the file gives
    /// them. A node that is not visible, or that has no coordinates, is nowhere.
    fn wants(&mut self, block: &Block<'_>, id: i64, place: Option<(i64, i64)>, visible: bool) -> Result<Option<Option<Position>>> {
        let place = || match place {
            Some((lat, lon)) if visible => block.position(lat, lon).map(Some),
            _ => Ok(None),
        };
        if self.second {
            return if self.selection.fetched(id)? { place().map(Some) } else { Ok(None) };
        }
        let position = place()?;
        Ok(self.selection.node(id, position)?.then_some(position))
    }

    fn node(&mut self, block: &mut Block<'_>, m: &[u8]) -> Result<()> {
        let [id, keys, vals, lat, lon] = lists(m, [1, 2, 3, 8, 9])?;
        let (id, info) = (zigzag(scalar(&id)), Info::of(sub(m, 4)?)?);
        // A coordinate left out is not zero: a node has both, or is nowhere, as in OSM XML.
        let place = match (lat.last(), lon.last()) {
            (Some(lat), Some(lon)) => Some((zigzag(*lat), zigzag(*lon))),
            (None, None) => None,
            _ => return Err(bad("a node with one coordinate")),
        };
        let Some(position) = self.wants(block, id, place, info.visible != Some(false))? else {
            return Ok(());
        };
        let object = Object {
            element: Element::Node { id: NodeId(id), position },
            tags: block.tags_of(&keys, &vals, &mut self.selection)?,
            metadata: block.metadata(&info, &mut self.names)?,
        };
        self.objects.push(object);
        Ok(())
    }

    /// Dense nodes: each is judged by its id and place alone, and only those kept are built.
    fn dense(&mut self, block: &mut Block<'_>, m: &[u8]) -> Result<()> {
        let uneven = || bad("dense nodes with lists of different lengths");
        let [ids, lats, lons] = lists(m, [1, 8, 9])?;
        if lats.len() != ids.len() || lons.len() != ids.len() {
            return Err(uneven());
        }
        let info = sub(m, 5)?.unwrap_or_default();
        let [visible] = lists(info, [6])?;
        if !visible.is_empty() && visible.len() != ids.len() {
            return Err(uneven());
        }
        let mut wanted = Vec::new();
        for (i, ((id, lat), lon)) in summed(&ids).zip(summed(&lats)).zip(summed(&lons)).enumerate() {
            if let Some(position) = self.wants(block, id, Some((lat, lon)), visible.get(i) != Some(&0))? {
                wanted.push((i, id, position));
            }
        }
        if wanted.is_empty() {
            return Ok(());
        }
        let [tags] = lists(m, [10])?;
        let [versions, timestamps, changesets, uids, users] = lists(info, [1, 2, 3, 4, 5])?;
        if [&versions, &timestamps, &changesets, &uids, &users].iter().any(|list| !list.is_empty() && list.len() != ids.len()) {
            return Err(uneven());
        }
        let step = |list: &[u64], i: usize| list.get(i).map_or(0, |v| zigzag(*v));
        let mut info = Info::default();
        let mut wanted = wanted.into_iter().peekable();
        let mut at = 0usize;
        for i in 0..ids.len() {
            let Some(&(next, id, position)) = wanted.peek() else { break };
            info.timestamp = info.timestamp.wrapping_add(step(&timestamps, i));
            info.changeset = info.changeset.wrapping_add(step(&changesets, i));
            info.uid = info.uid.wrapping_add(step(&uids, i));
            info.user = info.user.wrapping_add(step(&users, i));
            // Each node's keys and values in turn, up to a 0; no list at all when none has tags.
            let start = at;
            while !tags.is_empty() {
                match tags.get(at) {
                    None => return Err(bad("dense node tags that end early")),
                    Some(0) => break,
                    Some(_) => at += 2,
                }
            }
            let own = tags.get(start..at).unwrap_or_default();
            at += 1;
            if next != i {
                continue;
            }
            wanted.next();
            info.version = versions.get(i).map_or(0, |v| *v as i64);
            info.visible = visible.get(i).map(|v| *v != 0);
            let object = Object {
                element: Element::Node { id: NodeId(id), position },
                tags: block.tags(own.as_chunks::<2>().0.iter().map(|[k, v]| (*k, *v)), &mut self.selection)?,
                metadata: block.metadata(&info, &mut self.names)?,
            };
            self.objects.push(object);
        }
        Ok(())
    }

    fn way(&mut self, block: &mut Block<'_>, m: &[u8]) -> Result<()> {
        let [id, keys, vals, refs] = lists(m, [1, 2, 3, 8])?;
        let id = scalar(&id) as i64;
        if !self.selection.way(id, summed(&refs))? {
            return Ok(());
        }
        let object = Object {
            element: Element::Way { id, nodes: summed(&refs).map(NodeId).collect() },
            tags: block.tags_of(&keys, &vals, &mut self.selection)?,
            metadata: block.metadata(&Info::of(sub(m, 4)?)?, &mut self.names)?,
        };
        self.objects.push(object);
        Ok(())
    }

    fn relation(&mut self, block: &mut Block<'_>, m: &[u8]) -> Result<()> {
        let [id, keys, vals, roles, ids, types] = lists(m, [1, 2, 3, 8, 9, 10])?;
        let id = scalar(&id) as i64;
        if roles.len() != ids.len() || types.len() != ids.len() {
            return Err(bad("relation members with lists of different lengths"));
        }
        let targets = summed(&ids)
            .zip(&types)
            .map(|(id, kind)| match kind {
                0 => Ok(ObjectId::Node(NodeId(id))),
                1 => Ok(ObjectId::Way(id)),
                2 => Ok(ObjectId::Relation(id)),
                _ => Err(bad("a relation member of an unknown type")),
            })
            .collect::<Result<Vec<_>>>()?;
        if !self.selection.relation(id, targets.iter().copied())? {
            return Ok(());
        }
        // A member always has a role here, if an empty one.
        let members = targets
            .into_iter()
            .zip(&roles)
            .map(|(target, role)| {
                let role = block.text(*role)?;
                self.selection.hold(role.len())?;
                Ok(Member { target, role: Some(role.to_owned()) })
            })
            .collect::<Result<_>>()?;
        let object = Object {
            element: Element::Relation { id, members },
            tags: block.tags_of(&keys, &vals, &mut self.selection)?,
            metadata: block.metadata(&Info::of(sub(m, 4)?)?, &mut self.names)?,
        };
        self.objects.push(object);
        Ok(())
    }
}

/// Read the part of an OSM PBF file that lies in `area`, out of a file of any size, as
/// [`super::xml::read_area`] reads it out of OSM XML: the nodes in it, the ways through any of
/// them with all their nodes, and the relations with any of those as a member, each with its
/// tags and its metadata (version, changeset, timestamp, user, visibility). `open` gives the
/// file from its start, and is asked twice; a block at a time is held. The file must list nodes,
/// then ways, then relations. Members left out stay unresolved references; the result claims no
/// bounds, and is written as OSM XML 0.6 under the writing program's name.
/// Refused: a coordinate finer than 1e-7 degree, text OSM XML can't hold in an object kept, and
/// an area of more than [`super::xml::MAX_AREA_OBJECTS`] objects. Setting `cancel` stops the
/// read with an error.
pub fn read_area<R: Read>(open: impl Fn() -> std::io::Result<R>, area: Area, cancel: &AtomicBool) -> Result<Document> {
    let mut pass = Pass { selection: Selection::new(area, bad), names: HashSet::new(), objects: vec![], second: false, done: false };
    let generator = pass.read(open()?, cancel)?;
    if pass.selection.incomplete() {
        pass.second = true;
        pass.read(open()?, cancel)?;
    }
    let mut header = BTreeMap::from([("version".to_owned(), "0.6".to_owned())]);
    header.extend(generator.map(|program| ("generator".to_owned(), program)));
    pass.selection.document(pass.objects, header, cancel, || DataError::Cancelled)
}

/// The first node of a data block that is somewhere, as its place in nanodegrees divided down
/// to ten-millionths of a degree.
fn first_node(data: &[u8]) -> Result<Option<Position>> {
    let (mut granularity, mut lat_offset, mut lon_offset) = (100i64, 0i64, 0i64);
    let mut groups = Vec::new();
    let mut p = Pb::new(data);
    while let Some((f, v)) = p.next()? {
        match (f, v) {
            (2, Wire::Bytes(group)) => groups.push(group),
            (17, Wire::Varint(v)) => granularity = v as i64,
            (19, Wire::Varint(v)) => lat_offset = v as i64,
            (20, Wire::Varint(v)) => lon_offset = v as i64,
            _ => {}
        }
    }
    let e7 = |offset: i64, value: i64| granularity.saturating_mul(value).saturating_add(offset).div_euclid(100);
    let place = |lat: i64, lon: i64| Position { lon_e7: e7(lon_offset, lon), lat_e7: e7(lat_offset, lat) };
    for group in groups {
        let mut p = Pb::new(group);
        while let Some((f, v)) = p.next()? {
            let Wire::Bytes(m) = v else { continue };
            match f {
                1 => {
                    let [lat, lon] = lists(m, [8, 9])?;
                    if Info::of(sub(m, 4)?)?.visible != Some(false) {
                        return Ok(Some(place(zigzag(scalar(&lat)), zigzag(scalar(&lon)))));
                    }
                }
                2 => {
                    let [lats, lons] = lists(m, [8, 9])?;
                    let [visible] = lists(sub(m, 5)?.unwrap_or_default(), [6])?;
                    let placed = summed(&lats).zip(summed(&lons)).enumerate().find(|(i, _)| visible.get(*i) != Some(&0));
                    if let Some((_, (lat, lon))) = placed {
                        return Ok(Some(place(lat, lon)));
                    }
                }
                _ => {}
            }
        }
    }
    Ok(None)
}

/// Where the data of an OSM PBF file is, from its start: the box its header gives, and with none
/// the first node of its first data block that is somewhere. `None` when neither says. At most
/// that one block is read.
pub fn whereabouts(mut input: impl Read) -> Result<Option<Whereabouts>> {
    let mut buf = Vec::new();
    while let Some((kind, data)) = blob(&mut input, &mut buf)? {
        match kind {
            Kind::Header => {
                // Left, right, top and bottom, in nanodegrees.
                let mut sides = [None; 4];
                if let Some(bbox) = sub(&data, 1)? {
                    let mut p = Pb::new(bbox);
                    while let Some((f, v)) = p.next()? {
                        if let (1..=4, Wire::Varint(v)) = (f, v) {
                            sides[f as usize - 1] = Some(zigzag(v) as f64 / 1e9);
                        }
                    }
                }
                if let [Some(left), Some(right), Some(top), Some(bottom)] = sides
                    && let Some(area) = Area::from_degrees([left, bottom, right, top])
                {
                    return Ok(Some(Whereabouts::Extent(area)));
                }
            }
            Kind::Data => return Ok(first_node(&data)?.map(Whereabouts::Near)),
            Kind::Other => {}
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::super::tests::{blob, delta, field_bytes, field_varint, packed_of, zz};
    use super::super::xml;
    use super::*;

    /// 2024-05-01T12:34:56Z.
    const WHEN: i64 = 1_714_566_896;

    fn message(fields: &[(u64, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        for (f, b) in fields {
            field_bytes(*f, b, &mut out);
        }
        out
    }

    fn info(version: u64, timestamp: u64, changeset: u64, uid: u64, user: u64, visible: Option<bool>) -> Vec<u8> {
        let mut out = Vec::new();
        for (f, v) in [(1, version), (2, timestamp), (3, changeset), (4, uid), (5, user)] {
            field_varint(f, v, &mut out);
        }
        if let Some(visible) = visible {
            field_varint(6, u64::from(visible), &mut out);
        }
        out
    }

    /// A group of dense nodes; `info` is their DenseInfo.
    fn dense(ids: &[i64], lats: &[i64], lons: &[i64], tags: &[u64], info: Option<&[u8]>) -> Vec<u8> {
        let mut d = message(&[(1, &delta(ids)), (8, &delta(lats)), (9, &delta(lons))]);
        if let Some(info) = info {
            field_bytes(5, info, &mut d);
        }
        if !tags.is_empty() {
            field_bytes(10, &packed_of(tags), &mut d);
        }
        message(&[(2, &d)])
    }

    fn dense_info(versions: &[u64], timestamps: &[i64], changesets: &[i64], uids: &[i64], users: &[i64], visible: &[u64]) -> Vec<u8> {
        let mut out =
            message(&[(1, &packed_of(versions)), (2, &delta(timestamps)), (3, &delta(changesets)), (4, &delta(uids)), (5, &delta(users))]);
        if !visible.is_empty() {
            field_bytes(6, &packed_of(visible), &mut out);
        }
        out
    }

    fn node(id: i64, lat: i64, lon: i64, tags: &[(u64, u64)], info: Option<&[u8]>) -> Vec<u8> {
        let mut n = Vec::new();
        field_varint(1, zz(id), &mut n);
        field_bytes(2, &packed_of(&tags.iter().map(|t| t.0).collect::<Vec<_>>()), &mut n);
        field_bytes(3, &packed_of(&tags.iter().map(|t| t.1).collect::<Vec<_>>()), &mut n);
        if let Some(info) = info {
            field_bytes(4, info, &mut n);
        }
        field_varint(8, zz(lat), &mut n);
        field_varint(9, zz(lon), &mut n);
        message(&[(1, &n)])
    }

    fn way(id: u64, refs: &[i64], tags: &[(u64, u64)], info: Option<&[u8]>) -> Vec<u8> {
        let mut w = Vec::new();
        field_varint(1, id, &mut w);
        field_bytes(2, &packed_of(&tags.iter().map(|t| t.0).collect::<Vec<_>>()), &mut w);
        field_bytes(3, &packed_of(&tags.iter().map(|t| t.1).collect::<Vec<_>>()), &mut w);
        if let Some(info) = info {
            field_bytes(4, info, &mut w);
        }
        field_bytes(8, &delta(refs), &mut w);
        message(&[(3, &w)])
    }

    /// A relation group; each member is its type, its id and its role's string.
    fn relation(id: u64, members: &[(u64, i64, u64)], info: Option<&[u8]>) -> Vec<u8> {
        let mut r = Vec::new();
        field_varint(1, id, &mut r);
        if let Some(info) = info {
            field_bytes(4, info, &mut r);
        }
        field_bytes(8, &packed_of(&members.iter().map(|m| m.2).collect::<Vec<_>>()), &mut r);
        field_bytes(9, &delta(&members.iter().map(|m| m.1).collect::<Vec<_>>()), &mut r);
        field_bytes(10, &packed_of(&members.iter().map(|m| m.0).collect::<Vec<_>>()), &mut r);
        message(&[(4, &r)])
    }

    /// A primitive block of `groups` over `strings`, with `scale` as further varint fields.
    fn block(strings: &[&[u8]], groups: &[Vec<u8>], scale: &[(u64, u64)]) -> Vec<u8> {
        let table = message(&strings.iter().map(|s| (1, *s)).collect::<Vec<_>>());
        let mut out = message(&[(1, &table)]);
        for group in groups {
            field_bytes(2, group, &mut out);
        }
        for (f, v) in scale {
            field_varint(*f, *v, &mut out);
        }
        out
    }

    fn header(features: &[&str]) -> Vec<u8> {
        let mut h = message(&features.iter().map(|f| (4, f.as_bytes())).collect::<Vec<_>>());
        field_bytes(16, b"test", &mut h);
        let mut out = Vec::new();
        blob("OSMHeader", &h, false, &mut out);
        out
    }

    /// A file of `blocks`, each compressed or not, after a header.
    fn file(blocks: &[(Vec<u8>, bool)]) -> Vec<u8> {
        let mut out = header(&["OsmSchema-V0.6", "DenseNodes"]);
        for (data, zip) in blocks {
            blob("OSMData", data, *zip, &mut out);
        }
        out
    }

    fn area(west: f64, south: f64, east: f64, north: f64) -> Area {
        Area { west: (west * 1e7) as i32, south: (south * 1e7) as i32, east: (east * 1e7) as i32, north: (north * 1e7) as i32 }
    }

    fn read(file: &[u8], area: Area) -> Result<Document> {
        read_area(|| Ok(file), area, &AtomicBool::new(false))
    }

    /// [`read`], with how many times the file was opened.
    fn read_counted(file: &[u8], area: Area) -> Result<(Document, usize)> {
        let opens = std::cell::Cell::new(0);
        let open = || {
            opens.set(opens.get() + 1);
            Ok(file)
        };
        let doc = read_area(open, area, &AtomicBool::new(false))?;
        Ok((doc, opens.get()))
    }

    fn ids(doc: &Document) -> String {
        let name = |o: &Object| match o.id() {
            ObjectId::Node(n) => format!("n{}", n.0),
            ObjectId::Way(w) => format!("w{w}"),
            ObjectId::Relation(r) => format!("r{r}"),
        };
        doc.snapshot.objects().map(name).collect::<Vec<_>>().join(" ")
    }

    const STRINGS: [&[u8]; 5] = [b"", b"name", b"in", "Liège mapper".as_bytes(), b"outer"];

    /// The file of the OSM XML area test: dense nodes in a compressed block, ways in a plain
    /// one, relations compressed.
    fn town() -> Vec<u8> {
        let meta = dense_info(&[2, 1, 1, 1, 1], &[WHEN, 0, 0, 0, 0], &[7, 0, 0, 0, 0], &[9, 0, 0, 0, 0], &[3, 0, 0, 0, 0], &[]);
        let nodes = dense(
            &[1, 2, 3, 4, 5],
            &[500_000_000, 500_010_000, 510_000_000, 520_000_000, 100_000_000],
            &[40_000_000, 40_010_000, 50_000_000, 60_000_000, 10_000_000],
            &[1, 2, 0, 0, 0, 0, 0],
            Some(&meta),
        );
        let v1 = info(1, 0, 0, 0, 0, None);
        let hidden = node(6, 0, 0, &[], Some(&info(1, 0, 0, 0, 0, Some(false))));
        let ways = [way(1, &[1, 2], &[], Some(&v1)), way(2, &[2, 3, 4, 99], &[], Some(&v1)), way(3, &[4, 5], &[], Some(&v1))];
        let relations = [
            relation(1, &[(1, 2, 4), (1, 3, 0)], Some(&v1)),
            relation(2, &[(1, 3, 0)], Some(&v1)),
            relation(3, &[(2, 1, 0), (0, 5, 0)], Some(&v1)),
        ];
        file(&[
            (block(&STRINGS, &[nodes, hidden], &[]), true),
            (block(&STRINGS, &ways, &[]), false),
            (block(&STRINGS, &relations, &[]), true),
        ])
    }

    const TOWN_XML: &str = "<osm version='0.6' generator='test'>
        <node id='1' version='2' changeset='7' timestamp='2024-05-01T12:34:56Z' uid='9' user='Liège mapper' lat='50.0' lon='4.0'>
            <tag k='name' v='in'/></node>
        <node id='2' version='1' lat='50.001' lon='4.001'/>
        <node id='3' version='1' lat='51.0' lon='5.0'/>
        <node id='4' version='1' lat='52.0' lon='6.0'/>
        <node id='5' version='1' lat='10.0' lon='1.0'/>
        <node id='6' version='1' visible='false'/>
        <way id='1' version='1'><nd ref='1'/><nd ref='2'/></way>
        <way id='2' version='1'><nd ref='2'/><nd ref='3'/><nd ref='4'/><nd ref='99'/></way>
        <way id='3' version='1'><nd ref='4'/><nd ref='5'/></way>
        <relation id='1' version='1'><member type='way' ref='2' role='outer'/><member type='way' ref='3' role=''/></relation>
        <relation id='2' version='1'><member type='way' ref='3' role=''/></relation>
        <relation id='3' version='1'><member type='relation' ref='1' role=''/><member type='node' ref='5' role=''/></relation>
    </osm>";

    /// Where a file's data is, read off its start: the header's box, or else the first node.
    #[test]
    fn the_start_of_a_file_says_where_its_data_is() -> Result<()> {
        // No box in the header: the first node of the first block, dense or not, that is somewhere.
        let first = Some(Whereabouts::Near(Position { lon_e7: 40_000_000, lat_e7: 500_000_000 }));
        assert_eq!(whereabouts(&town()[..])?, first);
        let hidden = node(6, 0, 0, &[], Some(&info(1, 0, 0, 0, 0, Some(false))));
        let plain = node(7, -105_000_000, 1_792_500_000, &[], None);
        let west = Some(Whereabouts::Near(Position { lon_e7: 1_792_500_000, lat_e7: -105_000_000 }));
        assert_eq!(whereabouts(&file(&[(block(&STRINGS, &[hidden, plain], &[]), true)])[..])?, west);
        // Units as the block gives them: thousandths of a degree here, moved by an offset.
        let scaled = block(&STRINGS, &[dense(&[1], &[50], &[4], &[], None)], &[(17, 1_000_000), (19, 500_000_000), (20, 200)]);
        let moved = Some(Whereabouts::Near(Position { lon_e7: 40_002, lat_e7: 5_500_000 }));
        assert_eq!(whereabouts(&file(&[(scaled, false)])[..])?, moved);
        // The header's box, in nanodegrees, wins, and no data block is read: the one here is damaged.
        let mut bbox = Vec::new();
        for (f, nano) in [(1, 4_300_000_000i64), (2, 4_400_000_049), (3, 50_900_000_000), (4, -1_500_000_000)] {
            field_varint(f, zz(nano), &mut bbox);
        }
        let mut head = message(&[(1, &bbox), (4, b"OsmSchema-V0.6")]);
        field_bytes(16, b"test", &mut head);
        let mut boxed = Vec::new();
        blob("OSMHeader", &head, true, &mut boxed);
        blob("OSMData", &[0xff; 8], false, &mut boxed);
        let extent = Area { west: 43_000_000, south: -15_000_000, east: 44_000_001, north: 509_000_000 };
        assert_eq!(whereabouts(&boxed[..])?, Some(Whereabouts::Extent(extent)));
        // Nothing said: no nodes in the first block, or no block at all.
        let ways = block(&STRINGS, &[way(1, &[1, 2], &[], None)], &[]);
        assert_eq!(whereabouts(&file(&[(ways, false), (block(&STRINGS, &[node(1, 1, 2, &[], None)], &[]), false)])[..])?, None);
        assert_eq!(whereabouts(&header(&["OsmSchema-V0.6"])[..])?, None);
        assert_eq!(whereabouts(&b""[..])?, None);
        // What is not a PBF file is refused, as the read refuses it.
        assert!(whereabouts(&b"<osm version='0.6'/>"[..]).is_err());
        Ok(())
    }

    /// An area out of a PBF file is the area out of the same data as OSM XML, object for object.
    #[test]
    fn an_area_is_read_as_out_of_osm_xml() -> Result<()> {
        let file = town();
        let never = AtomicBool::new(false);
        let from_xml = |area: Area| xml::read_area(|| Ok(TOWN_XML.as_bytes()), area, &never);
        let here = area(3.9, 49.9, 4.1, 50.1);
        let (doc, opens) = read_counted(&file, here)?;
        // Way 2 leaves the area: its nodes 3 and 4 come with it, way 3 through node 4 does not.
        // They are fetched by a second pass over the file.
        assert_eq!((ids(&doc).as_str(), opens), ("n1 n2 n3 n4 w1 w2 r1 r3", 2));
        assert_eq!(
            doc.snapshot.unresolved().collect::<Vec<_>>(),
            [ObjectId::Node(NodeId(5)), ObjectId::Node(NodeId(99)), ObjectId::Way(3)]
        );
        assert_eq!(doc, from_xml(here)?);
        assert_eq!((doc.header()["generator"].as_str(), doc.bounds().len()), ("test", 0));
        // Written as OSM XML, it is read again as the same document.
        assert_eq!(xml::read(&xml::write(&doc)?)?, doc);
        // The whole world is the whole file, less the node that is nowhere.
        let world = read(&file, Area::WORLD)?;
        assert_eq!(ids(&world), "n1 n2 n3 n4 n5 w1 w2 w3 r1 r2 r3");
        assert_eq!(world, from_xml(Area::WORLD)?);
        // With no way leaving the area there is nothing to fetch, and one pass.
        let (empty, opens) = read_counted(&file, area(100.0, 0.0, 101.0, 1.0))?;
        assert_eq!((ids(&empty).as_str(), opens), ("", 1));
        // A node given again, as a history file does, is kept as it first was.
        let twice = dense(&[1, 2], &[0, 0], &[0, 0], &[], Some(&dense_info(&[1, 1], &[0, 0], &[0, 0], &[9, 9], &[3, 3], &[])));
        let again = dense(&[1], &[5], &[5], &[], Some(&dense_info(&[2], &[0], &[0], &[9], &[3], &[])));
        let doc = read(&self::file(&[(block(&STRINGS, &[twice], &[]), false), (block(&STRINGS, &[again], &[]), false)]), Area::WORLD)?;
        assert_eq!(
            (ids(&doc).as_str(), doc.snapshot.objects().map(|o| o.metadata.version).collect::<Vec<_>>()),
            ("n1 n2", vec![Some(1); 2])
        );
        // So is a way, a relation, and a node fetched for a way: each once, as first kept.
        let v = |n| info(n, 0, 0, 0, 0, None);
        let groups = [
            dense(
                &[1, 2, 2],
                &[0, 900_000_000, 900_000_000],
                &[0, 0, 0],
                &[],
                Some(&dense_info(&[1, 1, 2], &[0; 3], &[0; 3], &[9; 3], &[3; 3], &[])),
            ),
            way(1, &[1, 2], &[], Some(&v(1))),
            way(1, &[1], &[], Some(&v(2))),
            relation(1, &[(1, 1, 0)], Some(&v(1))),
            relation(1, &[(1, 1, 4)], Some(&v(2))),
        ];
        let doc = read(&self::file(&[(block(&STRINGS, &groups, &[]), false)]), area(-1.0, -1.0, 1.0, 1.0))?;
        assert_eq!(
            (ids(&doc).as_str(), doc.snapshot.objects().map(|o| o.metadata.version).collect::<Vec<_>>()),
            ("n1 n2 w1 r1", vec![Some(1); 4])
        );
        // A node that gives no coordinates is nowhere, not at zero; one coordinate is no node.
        let only = |fields: &[(u64, u64)]| {
            let mut n = Vec::new();
            for (f, v) in fields {
                field_varint(*f, *v, &mut n);
            }
            message(&[(1, &n)])
        };
        let groups = [dense(&[1], &[0], &[0], &[], None), only(&[(1, zz(2))]), way(1, &[1, 2], &[], None)];
        let doc = read(&self::file(&[(block(&STRINGS, &groups, &[]), false)]), area(-1.0, -1.0, 1.0, 1.0))?;
        assert_eq!(ids(&doc), "n1 n2 w1");
        assert_eq!(doc.snapshot.get(ObjectId::Node(NodeId(2))).map(|o| &o.element), Some(&Element::Node { id: NodeId(2), position: None }));
        let half = [only(&[(1, zz(2)), (8, zz(0))])];
        assert!(
            read(&self::file(&[(block(&STRINGS, &half, &[]), false)]), Area::WORLD)
                .is_err_and(|e| e.to_string().contains("one coordinate"))
        );
        Ok(())
    }

    /// Metadata comes out of both forms the format has for it, and is absent where the file has
    /// none; coordinates and timestamps follow the block's own units.
    #[test]
    fn metadata_and_units_are_read_as_the_block_gives_them() -> Result<()> {
        let get = |doc: &Document, id: ObjectId| doc.snapshot.get(id).cloned().ok_or_else(|| bad(format!("no {id:?}")));
        let said = |m: &Metadata| {
            (
                m.version,
                m.changeset,
                m.timestamp.as_ref().map(ToString::to_string),
                m.uid,
                m.user.as_ref().map(ToString::to_string),
                m.visible,
            )
        };
        let whole = (Some(3), Some(7), Some("2024-05-01T12:34:56Z".to_owned()), Some(9), Some("Liège mapper".to_owned()), Some(false));
        // A history file: every object says whether it is visible. Timestamps count two seconds,
        // coordinates 1e-6 degree from an offset.
        let full = info(3, WHEN as u64 / 2, 7, 9, 3, Some(false));
        let shown = info(3, WHEN as u64 / 2, 7, 9, 3, Some(true));
        let meta = dense_info(&[3, 4], &[WHEN / 2, WHEN / 2 + 1], &[7, 8], &[9, 9], &[3, 3], &[0, 1]);
        let groups = [
            dense(&[1, 2], &[50_000_000, 50_000_001], &[4_000_000, 4_000_002], &[0, 1, 2, 0], Some(&meta)),
            node(3, 50_000_000, 4_000_000, &[(1, 2)], Some(&shown)),
            node(4, 50_000_000, 4_000_000, &[], Some(&full)),
            way(1, &[1, 2, 3], &[(1, 2)], Some(&full)),
            relation(1, &[(0, 2, 4)], Some(&full)),
        ];
        let scale = [(17, 1000), (18, 2000), (19, 500), (20, -700i64 as u64)];
        let doc = read(&file(&[(block(&STRINGS, &groups, &scale), true)]), Area::WORLD)?;
        // Nodes 1 and 4 are not visible, so nowhere; node 1 is fetched for the way through it.
        assert_eq!(ids(&doc), "n1 n2 n3 w1 r1");
        let (n1, n2, n3) =
            (get(&doc, ObjectId::Node(NodeId(1)))?, get(&doc, ObjectId::Node(NodeId(2)))?, get(&doc, ObjectId::Node(NodeId(3)))?);
        assert_eq!((said(&n1.metadata), &n1.element), (whole.clone(), &Element::Node { id: NodeId(1), position: None }));
        assert_eq!(
            said(&n2.metadata),
            (Some(4), Some(8), Some("2024-05-01T12:34:58Z".to_owned()), Some(9), Some("Liège mapper".to_owned()), Some(true))
        );
        assert_eq!(
            (&n2.element, &n2.tags),
            (
                &Element::Node { id: NodeId(2), position: Some(Position { lon_e7: 40_000_013, lat_e7: 500_000_015 }) },
                &vec![("name".to_owned(), "in".to_owned())]
            )
        );
        assert_eq!((said(&n3.metadata).5, &n3.tags), (Some(true), &n2.tags));
        let (w, r) = (get(&doc, ObjectId::Way(1))?, get(&doc, ObjectId::Relation(1))?);
        assert_eq!((said(&w.metadata), said(&r.metadata), &w.tags), (whole.clone(), whole, &n2.tags));
        assert_eq!(
            r.element,
            Element::Relation { id: 1, members: vec![Member { target: ObjectId::Node(NodeId(2)), role: Some("outer".into()) }] }
        );
        assert_eq!(xml::read(&xml::write(&doc)?)?, doc);
        // A file without metadata: nothing is made up, and no header names a program.
        let bare = [dense(&[1, 2], &[10, 20], &[30, 40], &[], None), node(3, 5, 6, &[], None), way(1, &[1, 3], &[], None)];
        let mut plain = Vec::new();
        blob("OSMHeader", &[], false, &mut plain);
        blob("OSMData", &block(&STRINGS, &bare, &[]), true, &mut plain);
        let doc = read(&plain, Area::WORLD)?;
        assert_eq!(ids(&doc), "n1 n2 n3 w1");
        assert!(doc.snapshot.objects().all(|o| o.metadata == Metadata::default()));
        assert_eq!(doc.header().iter().collect::<Vec<_>>(), [(&"version".to_owned(), &"0.6".to_owned())]);
        assert_eq!(xml::read(&xml::write(&doc)?)?, doc);
        // A timestamp in thousandths keeps its fraction; a whole second is written as before.
        let when = WHEN as u64 * 1000;
        let fine = [node(1, 5, 6, &[], Some(&info(1, when + 500, 0, 0, 0, None))), node(2, 5, 6, &[], Some(&info(1, when, 0, 0, 0, None)))];
        let doc = read(&file(&[(block(&STRINGS, &fine, &[(18, 1)]), false)]), Area::WORLD)?;
        assert_eq!(
            doc.snapshot.objects().map(|o| o.metadata.timestamp.as_ref().map(ToString::to_string)).collect::<Vec<_>>(),
            [Some("2024-05-01T12:34:56.5Z".to_owned()), Some("2024-05-01T12:34:56Z".to_owned())]
        );
        assert_eq!(xml::read(&xml::write(&doc)?)?, doc);
        // A version of -1 and a dense info of zeros say the same.
        let zeros = dense_info(&[0], &[0], &[0], &[0], &[0], &[]);
        let unset = [dense(&[1], &[10], &[30], &[], Some(&zeros)), node(2, 5, 6, &[], Some(&info(u64::MAX, 0, 0, 0, 0, None)))];
        let doc = read(&file(&[(block(&STRINGS, &unset, &[]), false)]), Area::WORLD)?;
        assert_eq!((ids(&doc).as_str(), doc.snapshot.objects().all(|o| o.metadata == Metadata::default())), ("n1 n2", true));
        // A coordinate OSM XML can't say is refused, not rounded.
        let fine = block(&STRINGS, &[dense(&[1], &[150], &[100], &[], None)], &[(17, 1)]);
        assert!(read(&file(&[(fine, false)]), Area::WORLD).is_err_and(|e| e.to_string().contains("finer than 1e-7")));
        let exact = block(&STRINGS, &[dense(&[1], &[1500], &[100], &[], None)], &[(17, 1)]);
        let doc = read(&file(&[(exact, false)]), Area::WORLD)?;
        assert_eq!(
            get(&doc, ObjectId::Node(NodeId(1)))?.element,
            Element::Node { id: NodeId(1), position: Some(Position { lon_e7: 1, lat_e7: 15 }) }
        );
        Ok(())
    }

    /// What can't be read as asked is refused with a reason, whatever the bytes.
    #[test]
    fn refuses_what_it_cannot_read() {
        let refused = |file: &[u8], why: &str| {
            let e = read(file, Area::WORLD).err().map(|e| e.to_string());
            assert!(e.as_ref().is_some_and(|e| e.contains(why)), "{why}: {e:?}");
        };
        let town = town();
        let nodes = block(&STRINGS, &[dense(&[1], &[10], &[30], &[], None)], &[]);
        let ways = block(&STRINGS, &[way(1, &[1], &[], None)], &[]);
        // No header block, or one after the data.
        let mut headless = Vec::new();
        blob("OSMData", &nodes, false, &mut headless);
        refused(&headless, "no OSMHeader block");
        refused(&[], "no OSMHeader block");
        headless.extend(header(&[]));
        refused(&headless, "no OSMHeader block");
        // A required feature that is not known.
        let mut future = header(&["OsmSchema-V0.6", "Compression.Brotli"]);
        blob("OSMData", &nodes, false, &mut future);
        refused(&future, "Compression.Brotli");
        // A way before a node, in one block or over two.
        refused(&file(&[(ways.clone(), false), (nodes.clone(), true)]), "nodes, then ways");
        refused(&file(&[(block(&STRINGS, &[way(1, &[1], &[], None), node(1, 1, 1, &[], None)], &[]), false)]), "nodes, then ways");
        // A file cut short reads only where a block ends: after the header and after each block.
        refused(&town[..town.len() - 3], "ends inside a block");
        assert_eq!((0..=town.len()).filter(|cut| read(&town[..*cut], area(3.9, 49.9, 4.1, 50.1)).is_ok()).count(), 4);
        // Indexes past the string table: a tag, a role, a user. Text that is not UTF-8.
        refused(&file(&[(block(&STRINGS, &[dense(&[1], &[1], &[1], &[1, 9, 0], None)], &[]), false)]), "string index");
        refused(&file(&[(block(&STRINGS, &[node(1, 1, 1, &[(9, 1)], None)], &[]), false)]), "string index");
        refused(&file(&[(block(&STRINGS, &[node(1, 1, 1, &[], None), relation(1, &[(0, 1, 9)], None)], &[]), false)]), "string index");
        let stranger = dense_info(&[1], &[0], &[0], &[9], &[-1], &[]);
        refused(&file(&[(block(&STRINGS, &[dense(&[1], &[1], &[1], &[], Some(&stranger))], &[]), false)]), "string index");
        refused(&file(&[(block(&[b"", b"\xff"], &[node(1, 1, 1, &[(1, 1)], None)], &[]), false)]), "not valid UTF-8 text");
        // Lists that don't match.
        refused(&file(&[(block(&STRINGS, &[dense(&[1, 2], &[1], &[1, 2], &[], None)], &[]), false)]), "different lengths");
        let short = dense_info(&[1], &[0, 0], &[0, 0], &[0, 0], &[0, 0], &[]);
        refused(&file(&[(block(&STRINGS, &[dense(&[1, 2], &[1, 2], &[1, 2], &[], Some(&short))], &[]), false)]), "different lengths");
        refused(&file(&[(block(&STRINGS, &[dense(&[1, 2], &[1, 2], &[1, 2], &[1, 2, 0], None)], &[]), false)]), "end early");
        let mut uneven = Vec::new();
        field_varint(1, 1, &mut uneven);
        field_bytes(2, &packed_of(&[1]), &mut uneven);
        field_bytes(8, &delta(&[1]), &mut uneven);
        refused(&file(&[(nodes.clone(), false), (block(&STRINGS, &[message(&[(3, &uneven)])], &[]), false)]), "different counts");
        // A block larger than the format allows is refused by its size alone; so is a header.
        let mut large = header(&[]);
        let mut h = Vec::new();
        field_bytes(1, b"OSMData", &mut h);
        field_varint(3, MAX_BLOB as u64 + 1, &mut h);
        large.extend_from_slice(&(h.len() as u32).to_be_bytes());
        large.extend_from_slice(&h);
        refused(&large, "larger than the format allows");
        refused(&(MAX_BLOB_HEADER as u32 + 1).to_be_bytes(), "header larger than the format allows");
        // Compression this reader has not.
        let mut lzma = header(&[]);
        let mut h = Vec::new();
        field_bytes(1, b"OSMData", &mut h);
        let packed = message(&[(4, b"x")]);
        field_varint(3, packed.len() as u64, &mut h);
        lzma.extend_from_slice(&(h.len() as u32).to_be_bytes());
        lzma.extend_from_slice(&h);
        lzma.extend_from_slice(&packed);
        refused(&lzma, "LZMA");
        // Asked to stop, or given no file.
        assert!(matches!(read_area(|| Ok(&town[..]), Area::WORLD, &AtomicBool::new(true)), Err(DataError::Cancelled)));
        let never = AtomicBool::new(false);
        assert!(matches!(read_area(|| Err::<&[u8], _>(std::io::Error::other("gone")), Area::WORLD, &never), Err(DataError::Io(_))));
    }

    /// No byte of a file makes the reader panic: each one changed gives a document or a refusal.
    #[test]
    fn damaged_bytes_are_refused_or_read() {
        let groups = [
            dense(
                &[1, 2],
                &[50, 60],
                &[40, 50],
                &[1, 2, 0, 0],
                Some(&dense_info(&[2, 1], &[WHEN, WHEN], &[7, 8], &[9, 9], &[3, 3], &[1, 1])),
            ),
            node(3, 5, 6, &[(1, 2)], Some(&info(1, WHEN as u64, 7, 9, 3, None))),
            way(1, &[1, 2, 3], &[(1, 2)], Some(&info(1, WHEN as u64, 7, 9, 3, None))),
            relation(1, &[(1, 1, 4), (0, 7, 0)], Some(&info(1, WHEN as u64, 7, 9, 3, None))),
        ];
        let sound = file(&[(block(&STRINGS, &groups, &[(17, 100), (18, 1000), (19, 0), (20, 0)]), false)]);
        assert_eq!(read(&sound, Area::WORLD).map(|doc| ids(&doc)).ok().as_deref(), Some("n1 n2 n3 w1 r1"));
        let mut refused = 0;
        for at in 0..sound.len() {
            for bits in [0x01, 0x80, 0xff] {
                let mut damaged = sound.clone();
                damaged[at] ^= bits;
                refused += usize::from(read(&damaged, Area::WORLD).is_err());
            }
        }
        assert!(refused > sound.len());
    }
}
