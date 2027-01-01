# OpenStreetMap editing roadmap

This is the PolyglotOpenstreetmap fork's plan. Upstream has made no commitment to it.
Keep ordinary PBF and Overpass GIS imports working as they do today. Editing needs a
native graph because a rendered feature cannot recover member order or node identity.

See the [basic editing plan](OSM-BASIC-EDITING.md) for the bottom-right
style selector, desktop gestures and geometry tools. Section 6 describes the current UI.

## Working on the editor and street imagery

Both libraries live in this Cargo workspace. Changes to either local dependency
are picked up by the desktop app on the next build.

- [rustgis-osm-editor](../crates/osm-editor/src/lib.rs) owns edit operations,
  undo, sessions and the native OSM API. The shared OSM model and readers stay in
  [rustgis-data](../crates/data/src/osm.rs).
- [rustgis-horizontal-imagery](../crates/horizontal-imagery/src/lib.rs) owns
  street photo searches and sequence navigation. Its optional `egui` feature
  adds the viewer, coverage and panorama controls. The desktop
  [map adapter](../crates/ui-egui/src/osmeditor/street.rs) supplies projection,
  camera movement, picking policy and translation.

Run these from the repository root.

```sh
cargo test -p rustgis-osm-editor
cargo test -p rustgis-horizontal-imagery --features egui
cargo check -p rustgis-ui-egui
```

## 1. Native snapshot — implemented

[The model](../crates/data/src/osm/model.rs) follows the OSM
[Elements specification](https://wiki.openstreetmap.org/wiki/Elements).
It lives in rustgis_data::osm::model with no new dependencies. A snapshot holds one
object per type and signed ID, including temporary negative IDs. Duplicate insertion
returns the conflicting key and leaves the original intact. A future importer must
surface conflicts to the user. This is a current snapshot, not an object history.

Node coordinates are optional integer ten-millionths of a degree. Ordered vectors
preserve node visits, member occurrences, roles and duplicate tags. Missing coordinates,
an absent target and an explicit visibility flag are separate facts. Lookup never follows
references recursively. Semantic validation belongs in later phases.

A file's objects are built into a snapshot at once (`Snapshot::from_objects`), which packs
them closely. User names are shared between objects and the usual timestamp form is held as a
number. A generated extract of 2.1 million objects holds about 300 bytes an object.

Run `cargo test --locked -p rustgis-data --lib osm::model`. Check that equal numeric
IDs coexist across types, coincident nodes remain distinct, and unresolved, cyclic
and repeated references survive insertion. The XML reader uses this model. Map editing is still planned.

## 2. Local OSM XML interchange — library implemented

[XML module](../crates/data/src/osm/xml.rs) · [Synthetic partial extract](../crates/data/src/osm/partial.osm)

Use `rustgis_data::osm::xml::read(&bytes)` to load a UTF-8 OSM 0.6 snapshot.
Inspect `document.snapshot`, `document.header()` and `document.bounds()`.
Call `rustgis_data::osm::xml::write(&document)` to produce a new byte buffer.
Neither operation opens a file. A future save command should use a new destination
by default and verify a successful write before replacing any existing file.

The reader retains multiple bounds, root upload and download policies, attribution,
versions, user metadata, visibility and pending create, modify and delete actions.
Coordinates use exact decimal conversion to 1e-7 degrees. Output orders objects by
type and ID and normalizes indentation, quoting and numeric spelling. Comments
are omitted. Ordered tags, way nodes and relation members retain their own order.

The strict reader takes a working copy as a stream of up to 1 GiB, so the file's text is
never held whole. `xml::read_from` reads from a file and can be cancelled. Inspection copies
for Add Data (`read_lenient`), API responses and change files stay limited to 16 MiB.
Unsupported elements, attributes, unknown actions, duplicate object
identities, partial coordinate pairs and excess significant coordinate precision
return a format error. OSMChange, history files and compressed input are out of scope.

Run `cargo test --locked -p rustgis-data --lib osm::`. For manual interoperability
testing save a small edited extract in JOSM, pass the bytes through read and write,
then open a separate output copy in JOSM. Compare pending actions, downloaded areas,
tags and repeated member positions without uploading. This manual check remains open.

## 3. Topology and reverse references — local prototype

[Topology module](../crates/data/src/osm/topology.rs) indexes every way node and
relation member on successful insertion. `snapshot.parents(id)` yields typed parent
IDs and zero-based positions in deterministic order. Retrieve roles at those positions
in the source relation. `snapshot.unresolved()` lists distinct missing targets. A
late insertion resolves existing references without touching their parents.

`snapshot.ancestors(id, max_occurrences)` walks parents breadth first and returns
distinct IDs excluding the start. Every visit counts against the budget, even repeats
and cycles. Check `truncated` before treating the result as complete. Coverage is
limited to loaded objects. The index cannot establish that all parents were downloaded.
Local edits, undo and redo update the index in the same transaction.

## 4. Map and inspector — detached GIS views

Choose **Add Data** and open [walk.osm](../crates/data/src/osm/walk.osm), a
synthetic example near Brussels. It has four nodes, two ways and one relation.
Use **Identify** to click the main path between West gate and Junction. In
`parents`, relation -1 appears at positions #1 and #3 with different roles.
Inspect the junction to see its two parent ways. Open the **walk relations**
table for the ordered members. Display positions start at 1. Library indices start at 0.
Use [partial.osm](../crates/data/src/osm/partial.osm) to check a gap caused by
missing node 99. The way retains its row and references without a connecting line.

The [reader](../crates/data/src/osm/layers.rs) uses the existing Add Data and
Identify commands. Select an imagery basemap separately if desired. An object's
`osm_object` field includes its type. The `tags` field keeps repeated keys.
The [library inspector](../crates/data/src/osm/inspect.rs) resolves one level
of children and parents. Missing or invalid nodes break a trace. Closed ways are
lines. Relation membership is available even when a relation has no geometry.

The GIS layers are copies. Ordinary GIS edits do not update linked objects or
the source file. Add Data uses `xml::read_lenient`: it rounds JOSM coordinates past seven
decimals and leaves out what is not an OSM object, tag or member (Overpass `<note>` and
`<meta>`, a JOSM `<changeset>`), counting each in a notice. `xml::write` refuses such a
document, so editing a JOSM file needs a lossless answer first. On the desktop, a file the
lenient reader still refuses opens through GDAL when installed, with a notice.
The separate working copy below supports reference navigation and editing.
Native project storage and protected GIS views remain open. No OSM upload is performed.

Run the [headless example](osm-inspection.jsonl) from the repository root with
`cargo run -p rustgis-ui-egui --example ui_shot -- doc/osm-inspection.jsonl`.

## 5. Tag editing

[Tag previews](../crates/data/src/osm/tags.rs) and local edits support setting,
removing and explicitly resolving duplicate keys. Empty values are distinct from
removals. Unrelated duplicate keys stay in their original positions.

On desktop, open the **OSM** ribbon tab, after Help. **Edit → Manage Edits →
OSM Editor** and **OSM Editor** in Command Search bring you there too. In
**Working Copy** choose **Open OSM file…** and select an OSM XML file up to
1 GiB. Try `crates/data/src/osm/walk.osm` for a small example. The editor
fits the available nodes without requiring a GIS layer. The same group offers
session recovery and API downloads. Only one working copy is open at a time:
the four sources are disabled until you choose **Close Copy**.

A file over 1 GiB cannot be opened whole. Choose **Open area of file…**, then an OSM XML
(`.osm`) or OSM PBF (`.osm.pbf`) file. The **Open area of file** window shows a map of
OpenStreetMap's tiles where the file's data is, wherever the main map is: fitted to the
file's extent (its `<bounds>`, or a PBF header's box), drawn as a dashed outline, or centred
on its first node when the file gives no extent. Only the start of the file is read for
this. A file that says neither opens the map on the main map view, with a note. Drag a box
with the primary button; drag with the secondary or middle button to move the map, and use
the wheel, a pinch, a double-click or **+** and **−** to zoom. The box is also a text field
(west, south, east, north in degrees), and **Whole extent** and **Use main map view** choose
those boxes outright. An extent under 0.25 square degrees is chosen to begin with. **Open
area** reads the file as a stream, twice, and only that part is kept:
the nodes in the box, the ways through any of them with all their nodes, and the
relations with any of those as a member. A box with no objects in it says so and leaves the
map open for another. Other members stay unresolved references, and the
copy claims no downloaded bounds. The file must list nodes, then ways, then relations, as
extracts do, and the area may hold up to 6 million objects and 1 GiB of tags and roles.
A file that gives an object of the area more than once, as a history file does, is refused:
the first it gives is the oldest. The file is held open for both passes, and a file changed meanwhile is refused.
`xml::read_area` and `pbf::read_area` are the library calls, and `xml::whereabouts` and
`pbf::whereabouts` those that find where a file's data is.

From a PBF file each object kept comes with its tags, node or member lists and metadata:
version, changeset, timestamp, user and, in a history file, visibility. A zero or absent
value is read as absent, a timestamp finer than a second keeps its fraction, and a node
that is not visible, or that gives no coordinates, has no position. Not kept: the
file's bounding box, its replication fields and the node locations some files repeat on
ways. A PBF file is refused when it has a coordinate finer than 1e-7 degree, a required
feature the reader does not know, or blocks compressed with LZMA, LZ4 or Zstandard; zlib
and uncompressed blocks are read. A PBF file is not opened whole: **Open OSM file…** takes
OSM XML only.

### UI-1 and UI-2. Desktop editing workspace

Open a working copy to replace the GIS panes with the OSM tools. Use the
back arrow at the bottom of the tool column or choose a map tab to return
to GIS. Choose **OSM working copy** to resume with the same selection and
undo history. **Close Copy** ends the editing session.

- The upper left buttons select the editing tool and switch snapping on or
  off. Choose **JOSM** or **iD** at the bottom right. JOSM offers Select
  and Draw. iD offers Select, Point, Line and Area.
- The lower buttons toggle **OSM object**, **Working copy changes**,
  **OSM imagery**, **Street imagery** and **MapCSS styles**. Hover over
  an icon for its name. Drag the dock edge to change its width. Open
  several panels together or close all of them for a wider map.
- Select an object to inspect its tags, geometry, relation members and
  references. For a route relation choose **Inspect stops**. The inspector
  stays available while a pending edit or review needs a decision.
- The **OSM** ribbon retains undo, redo, imagery, save, export and
  changeset controls. The status bar shows the selection count.

### UI-3. Shared commands and menus

With Select active, select a node or way and open **Geometry** or **Shape**
in the OSM ribbon. Both menus show shortcuts for the current interaction
profile. For example, **Reverse** uses R in JOSM and V in iD. Switching
profiles updates the shortcuts. An action opens the object inspector if
it needs to show a preview or explain a selection problem.

The **Workspace** group offers **Tools** and **Panels** menus with the same
choices as the left rail. Drawing tools share their shortcuts with the
keyboard handler. The **Edit** menus, object inspector and context menu
share geometry commands. File, history and toolbar buttons use the same
definitions.

Two more routes open a file. On the Project start screen choose
**Open OSM file for editing…**. Or right-click a layer that Add Data read from
an `.osm` file and choose **Edit as OSM**, which reads the layer's own file
without a second prompt. PBF and Overpass imports, and files GDAL read, have
no such entry.

To start from an object in a map layer, identify it, choose **Edit OSM copy…**
and select the original XML file. Select a tag, edit its value,
preview the change and apply it. Use **References** to inspect related objects.
Use **OSM → Save → Save new copy…** before quitting. The editor checks the exported XML by
reading it back and refuses to overwrite an existing file. Project saves
exclude this working copy. Reopen the exported file to refresh the GIS layers.

### UI-4. Toolbar

The toolbar above the map holds the editor's own actions. The gear at its
end opens **Customize OSM toolbar**: search the available buttons and add
them, drag rows or use the arrows to reorder, add separators, or restore the
defaults. File, history, drawing, geometry, panel and preset actions are
available. A tooltip shows the shortcut of the current profile, and a button
that can't run is disabled and says why. The choice is kept as a preference.

### UI-5. Layouts

Drag a panel's heading to reorder it. Its options dock it on the right or
below the map, or float it over the map. Drag the lower edge of a docked
panel to give it a height and double-click the edge to share the dock again.
**Layouts** in the ribbon saves the open panels and their places under a
name. The arrangement is kept between sessions, apart from projects and
OSM sessions. A preference written by a newer version is used as far as it
goes and never overwritten.

### UI-6. Tags and presets

**Tags and presets** edits values in place. Enter or leaving the box applies a
value and Escape gives the old one back. Choose from **Presets** to see
which tags would be added before anything changes. A preset adds missing tags
and never replaces a value: a different value or a duplicate key anywhere in
the selection holds the whole preset back. The matching preset suggests
further keys.

### UI-7. Relation members

**Relation members** lists positions, not objects. A way visited twice has two
rows with their own roles. Ctrl and Shift choose several rows to move, remove
or give a role in one undo step. For a route a line runs down the
list where consecutive ways touch and breaks where they don't. The lower part
lists every place the selected object has in a relation.

### UI-8. Public transport

**Public transport** shows the stops of the selected route, how it is
travelled ([Trip](TRIP.md)) and the lines of the working copy
([Line](LINE.md)). It stays beside the tags and the relation members, and
says when an edit made its list out of date.

### UI-9. Operations beside the selection

In the iD profile the operations that suit the selected node or way appear
above it on the map. They ask for the same previews as the menus.

### Validation

**Validation** checks the loaded objects with
[MapCSS rules](MAPCSS.md#validation-rules). Choose a finding to select its
object.

## 6. Node and way editing — desktop prototype

### 6a. MapCSS styling

Choose **OSM Editor → Style → MapCSS…** to edit the appearance of the working copy.
The [MapCSS guide](MAPCSS.md) covers the supported rules, example and limits.

### 6b. Live geometry

Open the working copy as in phase 5. Its editing canvas is a view of its own:
the **OSM working copy** tab appears beside the map tabs and comes into view.
Click a map's tab to see the GIS map again, at the extent you left it, and the
working copy's tab to return. The copy stays open, edits and all, while a map,
a layout or Model Designer is in view; its panel is hidden with it. The canvas
draws and selects from the working snapshot after
each edit, undo and redo. Pan with right drag in JOSM style or background drag in iD style. Zoom with the
wheel. Click a node or way to select it. Drag the selected node’s blue handle
and apply or cancel the preview. In the example, moving Junction changes all
three incident segments. Missing nodes interrupt the line.

Closing the copy, with **Close Copy** or the ✕ on its view tab, asks about
unsaved changes in the panel and then removes the tab. The canvas is drawn in
the active map's projection with a camera of its own, which is put aside when
you leave the tab. A project saved while the working copy is in view records
that camera as the map's. The editor can show one
reference image beneath the working geometry (see 6f). The canvas asks the snapshot's
[spatial index](../crates/data/src/osm/spatial.rs) for what the view shows, so a frame costs
what is on screen. With more than 8,000 nodes in view it draws and picks ways only, and the
selected node keeps its handle. The more there are, the larger a building or a path has to be on
the screen to be shown. With more than 80,000 it draws only the main roads and tracks, simplified:
the motorways first, then as many lesser kinds as a frame has time for. Nothing can be picked
there, and it asks you to zoom in. A copy without roads shows where its data lies. The index is updated with each edit, undo and redo.

### 6c. Creation

Choose **OSM · iD** or **OSM · JOSM** at the bottom right of the working copy.
Both use the same snapshot, selection and undo stack. The desktop saves the
style in user preferences.
Finish or cancel the current sketch or move before switching.

| Profile | Selection | One new node | Way |
| --- | --- | --- | --- |
| iD (initial default) | Select | 1, then click | 2, click vertices, Enter |
| JOSM | S | A, click empty space, Enter | A, click vertices, Enter |

Backspace removes the last draft vertex. Escape cancels the draft or pending
move. These are initial shortcuts inspired by each editor. The profiles do
not yet cover every gesture or shortcut. Use **3** in iD style to draw a closed way. Run the [profile walkthrough](osm-profiles.jsonl),
which ends by switching to the map tab and back,
with the desktop `ui_shot` example.

In iD mode choose **Point (1)** in **OSM → Tools** and click once. For a way, choose
**Line (2)**, click vertices, then **Finish way** in the panel. There **Back** removes
a draft vertex and **Cancel** discards the draft. Finishing creates the way and all new nodes in one undo
step. Temporary negative IDs skip both loaded IDs and unresolved references.
Ways accept 2 to 2000 vertices. To insert a node by ID on a selected way,
use **Insert existing node**.

### 6d. Snapping and shared nodes

Enable **Snap** in **OSM → Tools** to reuse a nearby existing node when placing a point or
drawing a way. The orange ring marks a target within ten screen points.
If no node is nearby, a square marks an edge within six screen points.
The label identifies the way and the one-based starting vertex of the
segment. Finish the sketch to insert a shared node in the original way.
A point placed on a segment inserts the node immediately. Undo reverses
the entire edit in one step. With snapping off, overlapping points retain
distinct IDs. For a demonstration run [the snapping walkthrough](osm-edge-snap.jsonl).

**Merge into another node** retains the entered target’s position and redirects
loaded references. Relation members stay in their slots, except that two next to
each other with the same role become one. The review names those relations, and
the ones that then have the node more often.
Conflicting tags and ways containing both nodes block the merge. Check the
reference count before applying. In **Way geometry**, **Disconnect** replaces
the chosen shared occurrence with an untagged node at the same position.
The old node retains its tags and other memberships. A ring’s paired endpoints
stay together.

### 6e. Structural way edits

Use a newly drawn open way with three vertices for the following checks.
The example’s original ways belong to a route and require a split review.

1. Choose position 2 in **Way geometry**, then **Split here** and **Apply geometry**.
   Both halves retain the split node and tags. The first retains the original ID.
2. Select the first half, enter the second way’s ID and choose **Join ways**.
   Check the retained ID before applying. The ways must have identical ordered
   tags and meet end to start. A join that creates a ring is refused.
3. **Reverse** changes node order. Inspect **References** and undo to compare.

Join and reverse require complete open ways. Split also accepts multiple selected cuts on a complete open way, or two or more cuts on an eligible closed line without loaded parents. Join and reverse
accept compatible route memberships as described in 7c. Reverse accepts a limited set of tags to avoid changing direction
semantics. Route split propagation is described in 7c. Only loaded references
are known. Check the original extract before using the exported copy.

Run the [editing walkthrough](osm-editing.jsonl) from the repository root with
`cargo run -p rustgis-ui-egui --example ui_shot -- doc/osm-editing.jsonl`.

### 6f. Tracing imagery — desktop prototype

Open an OSM working copy and choose **OSM Editor → Imagery → Find imagery**.
Both JOSM and iD interaction styles share the same picker. The first search
requests the [JOSM directory](https://josm.openstreetmap.de/maps) and the
[Editor Layer Index](https://osmlab.github.io/editor-layer-index/imagery.geojson).
It sends no viewport or OSM objects to either directory. **Local GeoJSON…**
instead reads a local Editor Layer Index file up to 16 MiB.

**Nearby** filters the loaded catalogues at the map centre. Pan to change
the results without fetching the catalogues again. Filter by name, star
favourites, or choose from the last twelve catalogue layers used. Favourites
and recent results outside the current coverage are disabled. The picker
shows attribution, zoom limits, dates and resolution where supplied. Check
the provider’s terms and permission to trace. Inclusion in a directory
does not grant permission.

**Add online layer to project** selects the source for tracing and adds
an anonymous raster layer to the GIS project unless already visible.
This contacts the provider for the visible tiles. It leaves the OSM
snapshot untouched. Only supported HTTPS photographic templates with
attribution are listed. These include XYZ/TMS, template-based WMTS and
JOSM WMS entries advertising Web Mercator with supported placeholders.
For other sources use **Imagery → Custom XYZ / TMS…** or **WMS / WMTS
service…**. Use **Add Data** for a georeferenced raster.

Open **Imagery → Background and offsets** or use the background button
in the left column to choose a visible project raster or compatible tile
layer. Project vector layers stay hidden while tracing. Use the flat map.
**Hide imagery**, opacity, brightness and contrast affect only the working
canvas. On Web Mercator maps the east and north controls shift the image
in approximate ground metres without moving nodes. Offsets are remembered
per source and 0.1° map-centre cell while the copy is open. Check alignment
after crossing a cell boundary. These visual settings stay out of the
project and XML.

#### Cache behaviour

- **Find imagery** reads the local copies for seven days after each
  successful check. The next search then checks for updates. **Refresh**
  requests a check immediately. Each source uses its own ETag and
  Last-Modified validators when available. A failed download or invalid
  document leaves the previous usable copy available. Each response is
  limited to 24 MiB. No catalogue checks run on a timer.
- **Cache public tiles on disk** is opt-in per anonymous raster source.
  Enable it only if the provider permits storage. It applies to future
  requests. Eligible direct HTTPS images need explicit public caching
  and a positive remaining max-age. Responses with cookies, Vary or
  restrictive directives are excluded. Entries expire within 24 hours.
  The cache uses 1,024 slots of at most 512 KiB per image. Different
  requests can evict each other. No areas are prefetched.
- The RustGIS cache folder holds the catalogues under `osm-imagery` and
  tile slots under `osm-imagery/tiles`. With RustGIS closed, clearing
  this folder forces fresh downloads. The configuration file
  `osm-imagery.json` stores template hashes for favourites, recent
  selections and cache permissions. Offline directory search does not
  guarantee offline imagery. Use a local raster or tile archive for that.

### 6g. Street imagery — desktop prototype

On a desktop map, search for **Street imagery** in command search or use
**OSM Editor → Imagery → Street imagery…**. You can browse without an OSM
working copy. Centre the map, choose Panoramax or Mapillary and click
**View nearby photos**. Only this action sends the search box (roughly
440 m across) to the provider. The closest of up to 50 returned photos
opens in RustGIS. Panning alone does not trigger a search.

- Panoramax works without credentials. For Mapillary searches, set
  `MAPILLARY_ACCESS_TOKEN` before launching RustGIS.
- Browse with **Previous** and **Next**, zoom and drag flat photos or
  look around a 360° panorama. **Centre map on photo** moves the map.
  The date and credit appear under the controls. **Source → Open provider
  website in browser** is optional.
- Photo markers show positions and camera headings. On the project map
  clicks stay with the current GIS tool. In an OSM working copy you can
  enable picking as described in 6i.
- RustGIS keeps up to four recent previews in memory for the current
  search. Street imagery does not change OSM objects.
- The editor excludes recognisable Google backgrounds and offers no
  Google Street View option. Filtering uses hostnames, names, filenames
  and credits. It cannot establish the origin of unlabelled files or
  disguised proxies. Check tracing permissions before using any source.
  Ordinary GIS work outside the OSM editor is unaffected.

### 6h. Panoramic street imagery — desktop prototype

The street imagery list marks pictures reported as **360°** by Panoramax
or Mapillary. A matching 2∶1 preview opens as a perspective view inside a
textured sphere. Toggle **360° view** on any 2∶1 preview to correct missing
or inaccurate metadata. Other aspect ratios keep the flat viewer.

Drag to look around, scroll over the picture to zoom, or set the horizontal
field of view from 25° to 110°. **Reset view** restores the centre of the
photo at 90°. When a compass bearing is available, a cone on the map follows
the horizontal viewing direction and angle. Its length is symbolic. Heading
accuracy depends on the provider. There is no depth or distance measurement.

**Previous** and **Next** follow the photo list. **Earlier** and **Later**
move within the selected sequence, using Panoramax collection rank or
Mapillary capture time. By default only loaded pictures are available,
so steps can skip frames. See 6j for provider navigation.
Distance-based selection normally resets the view. Navigation uses
the existing preview cache and does not prefetch the rest of the sequence.

### 6i. Clickable photographic coverage — desktop prototype

After **View nearby photos**, enable **Pick photos on map** in the street imagery
window. With **Select** active, hover to highlight a camera and click to
open it. Clicking a sequence line chooses the closer endpoint. Cameras
take priority over overlapping lines. Use the photo list for coincident
captures. Disable picking or close the viewer to select OSM objects under
the markers. Drawing, modified clicks and pending moves retain their
usual editing behaviour in both interaction modes.

Arrows indicate capture order. Brighter links mark the local steps available
through **Earlier** and **Later**. Moving between linked 360° pictures
with known bearings preserves compass direction, pitch and field of view.
Links are straight connections between loaded photos from the current
provider. They may skip frames and do not establish continuous coverage
or the path taken between cameras. No extra searches run while panning.

### 6j. Follow a capture sequence beyond the search area — desktop prototype

After **View nearby photos**, enable **Follow sequence beyond search area**.
**Earlier** and **Later** then use the provider's sequence order, even
when the next capture is outside the search box. **Centre map on photo**
moves the map to the selected camera at the current zoom. The map stays
where it is until requested. No additional photos are requested on pan.

Panoramax supplies previous and next links. RustGIS accepts IDs from
the same collection and builds requests to the fixed API host. Mapillary
uses the authenticated sequence directory and a single image lookup.
One directory is cached in memory. Partial directories, more than 50,000
entries and metadata responses above 4 MiB are rejected. At a boundary
the control is disabled or the viewer reports that there is no further
capture. A metadata failure leaves the selected capture in place.

RustGIS retains the original distance-ordered search results, appending
up to 32 additional captures in discovery order. Four recent previews
remain in memory. Disable following to step among loaded photos only.
A new search or provider switch clears the trail.

## 7. Ordered relation editing

### 7a. Edit a single occurrence

Local edits address individual occurrences by zero-based position. A move uses
the final index as its destination. Insertions require a loaded, live target.
Existing unresolved references remain available for inspection and repair.
The desktop panel numbers positions from one. Select a position to change
its role, move it up or down, insert a member or remove that occurrence.

### 7b. Member list and map selection — desktop prototype

Open the working copy of **walk.osm**, select Main path, expand **References**
and follow the link to relation -1. Select the first row. The main path is
highlighted and the role field reads `forward`. Click the highlighted line
away from its nodes. Selection advances to visit #3 with role `backward`.
Click the spur to select #2. Clicking an occurrence in the list highlights
its node or way without changing membership. Use **Open member** to leave
the relation and edit the selected object.

Missing and deleted targets stay in the list. An absent role appears as
a dash and an explicit empty role as `""`. Map selection only finds visible
nodes and ways. Nested relations can be selected from the list.

Click a nonmember to fill in its identity under **Insert member here**.
Choose a position or **Append**, then set the insertion role and click
**Insert member**. Selection alone never modifies membership. The role
for an insertion is separate from the selected occurrence’s existing role.

Run the [relation walkthrough](osm-relations.jsonl) from the repository root
with `cargo run -p rustgis-ui-egui --example ui_shot -- doc/osm-relations.jsonl`.

### 7c. Route-aware way editing — desktop prototype

Select Main path (way -2) in **walk.osm**, expand **Way geometry**, choose
position 2 and **Split here**. Review each loaded relation ID and one-based
position. The first half keeps the way ID. The second gets a new temporary ID.
The original visit at #1 becomes first then second. The return at #3 becomes
second then first. Both copies keep the original role. Empty, absent or
unrecognized path roles require an explicit traversal order for every occurrence.
Stop and platform roles block the edit.
The choice controls order only. It never rewrites the original role.

**Cancel** leaves the document unchanged. **Apply geometry** updates the ways,
all reviewed route members and their reverse references together. One undo
restores the original snapshot. Active parents must have a single
`type=route` tag. In particular, turn restrictions
require a different policy. Only loaded references can be checked.

Combine the split halves and inspect the two visits again. Each matching
pair collapses in place, keeping the selected ID. The middle way stays
between the outbound and return visits. Reverse Main path and check that
the roles at #1 and #3 swap while the member IDs stay in the same order.
See the [way editing rules](OSM-BASIC-EDITING.md#editing-route-ways).

Run `cargo run -p rustgis-ui-egui --example ui_shot -- doc/osm-route-split.jsonl`
for a combined walkthrough over a small synthetic grid. Run the same command with
`doc/osm-imagery.jsonl` to shift the grid 20 metres east while keeping the route
fixed. Neither walkthrough needs a network connection.

## 8. Session history and local changes

The local [Editor](../crates/osm-editor/src/edit.rs) owns an XML document. Call
`preview` to obtain changed objects without touching history, then `apply` with
the intended edits in order. Positions refer to the list after preceding operations
in the batch. A failed operation discards the batch. Undo and redo exchange the
affected objects and restore their source metadata. A no-op keeps redo available.

### 8a. Review and restore — desktop prototype

After making an edit, choose **OSM → History → Changes**.
Each row represents one typed object ID. Click a live object to inspect it.
Hover over a change description to compare the previous and current summaries.
A split can affect several objects even though it takes one undo step.
An added node that is then undone disappears from the list.

**Restore last saved or opened copy** reverts every listed change together.
**Undo** on the OSM tab recovers the edits. If you have not saved, restore returns to the
initially loaded data. After saving a new copy, the checkpoint is the version
written to that file. Cancelling a save or hitting an overwrite error leaves
the checkpoint alone. Restore operates on memory and never rewrites a file.

The editor retains the pre-edit value of each changed ID in addition to the
undo history. The checkpoint survives undo followed by a different edit.
The list compares complete objects including metadata and local action flags.
This is a local comparison, not a list of changes relative to the OSM server.
Run `cargo run -p rustgis-ui-egui --example ui_shot -- doc/osm-history.jsonl`
to create a point, restore the original working copy and undo that restoration.

### 8b. Session recovery and change export — desktop prototype

Finish or cancel any pending gesture, then choose **OSM → Save → Save session…** to write
a new `.rgosm` file. After restarting, choose **Open OSM session…** on the
OSM tab or the Project start screen. Close any existing OSM working copy first. The session
restores the working data, selected object, XML checkpoint and undo/redo stacks.
**Changes** still compares against the last opened or saved XML copy.
The session excludes imagery, project settings and interaction preferences.

A copy or a session is written to a new file directly and then read back and compared an object at a
time, so saving holds no second copy. The file appears under its name only when it is the same.
**Cancel** stops both steps and leaves nothing behind.

Keep session files private. They contain original object metadata and prior
edits. A checksum detects accidental damage. The reader limits files to 1.5 GiB,
10,000 history steps and 250,000 batch entries. Recovery is manual and covers
only the last session you saved. Automatic recovery, project integration and
in-memory history limits remain open.

**Export changes…**, in the same group, writes a new `.osc` file for review. It includes pending
OSM actions and temporary objects, including those from the original input.
Saving XML or a session does not clear these actions. Export preserves source
versions and ordered member lists, creates dependencies first and deletes
parents first. Missing versions on changed existing objects and unresolved
temporary references can block export. Positive references may point outside
a partial extract. Export neither marks the session saved nor uploads data.

## 9. OSM API

### 9a. Public object downloads — desktop prototype

On the OSM tab or the Project start screen choose **Download OSM data…**. Select Node,
Way or Relation, enter a positive numeric OSM ID and click **Download**.
Close any existing working copy first. A successful download selects the
requested object in a new local working copy and fits the available nodes.
Edit, save a session or export changes as in Phase 8.

The desktop sends one public GET request to `api.openstreetmap.org` using
OSM API 0.6. Nodes use `/node/{id}`. Ways and relations use `/way/{id}/full`
and `/relation/{id}/full`. The latter can omit nested dependencies. Parent
relations outside the response remain unknown. For route work, download the
route itself. Downloading a way alone cannot establish every route using it.

Requests have a 30-second timeout and a 16 MiB decoded XML limit. The client
does not follow redirects, retry automatically or fetch missing objects.
Cancelling discards the result. A pending network read can take until timeout.
The local mock server test covers repeated route members and missing geometry.
No account, credentials or uploads are involved.

### 9b. Area downloads and version reconciliation — desktop prototype

On the OSM tab or the Project start screen choose **Download OSM data…** and **Area**. The
window shows a map of OpenStreetMap's tiles, opened on the main map view. Drag a box on it
with the primary button; the secondary or middle button moves the map, and the wheel, a
pinch, a double-click or **+** and **−** zoom it. The box is the main map view to begin with
when that is at most 0.25 square degrees, the most the API map endpoint accepts. The west,
south, east and north values below the map follow the box and can be edited, and
**Use main map view** chooses that view again. **Download area** is disabled, with the
reason in its tooltip, until there is a box the API accepts. Split boxes crossing the date
line manually.
For dense areas, use a smaller box if the server or local XML limits reject it.

In the working copy's panel, expand **Update from OpenStreetMap**. Refresh the selected
object or click one unresolved positive ID. Review the counts before applying.
Older versions are ignored. New objects and newer unedited versions can be
applied together. An object absent from a response stays in the working copy.
For each conflict, expand the ID to compare tags, metadata and ordered
references, and choose. **Keep my version as it is** is the default and keeps the
original version, which the server refuses when it has a newer one. **Keep my
version instead of the server's** makes it an edit of the server's version:
uploading it replaces what someone else changed. **Take the server's version**
drops the local edits of that object.

Apply creates one undoable edit, including the topology index updates. Cancel
discards the response. A missing or deleted server object requires manual
review. The editor never infers deletion from a partial response. Field-level
merging and automatic acquisition of parent relations remain open.

### 9c. Account and changeset workflow — desktop prototype

**The upload button writes to the public OpenStreetMap database.** Use the
local mock tests for development. Preview works offline without an account.

1. Save a private session if you want to retain the pre-upload history. Choose
   **OSM → OpenStreetMap → Changeset** to show the **OpenStreetMap changeset**
   section in the panel and enter a meaningful public comment. The ribbon
   button only shows the section: sign-in, preview and upload stay in the panel.
2. Select **Preview changeset**. Check the complete OSMChange document,
   including any pending edits present before the file was opened. Use
   **Back to editing** to revise it. Documents with upload restrictions are
   blocked. Check source licensing and unloaded dependencies separately.
3. For an intended upload, supply a registered public OpenStreetMap OAuth 2.0
   client ID with redirect URI `urn:ietf:wg:oauth:2.0:oob` and `write_api`
   permission. The fork ships no client ID. Choose **Authorize editing in
   browser**, verify the account and paste the one-time authorization code
   into the editor. Never paste a password, token or client secret.
4. Choose **Complete sign-in**, preview again, check the permission box and
   select **Upload to live OpenStreetMap** only when ready to publish.

Authorization uses PKCE with S256. The editor holds the token in memory for
one upload attempt. Signing out drops the local token. Revoke the grant on
OpenStreetMap if necessary. Neither sessions nor project files store it.

The client creates one changeset, inserts its ID into the reviewed objects,
submits one diff and attempts closure even on failure. A complete `diffResult`
must confirm every typed ID and version. The editor then rebuilds all
references and the parent index, updates the selection and starts a fresh
history. The copy counts as unsaved until it is saved as a new file or session.
Older files and sessions still contain the edits as pending: uploading them
again would make their new objects twice.

OSM saves a diff whole or not at all. When it refuses one, as for a conflict or
an expired sign-in, nothing was uploaded: the panel shows what the server said,
and the copy can be uploaded again after another sign-in. For a conflict,
refresh the object the server names and choose which version to keep.

When the answer is lost or comes from a failing server, the edits may have been
saved. The working copy then blocks further uploads. Inspect your OSM account
and check the reported changeset before reopening or retrying. An upload may
take ten minutes before the editor gives up. If closure was unconfirmed, check
the open changeset. Never replay a previous session blindly.

The tests use loopback HTTP with simulated credentials and responses. Live
OAuth provider compatibility and writes have not been verified. See the
[OSM API 0.6 specification](https://wiki.openstreetmap.org/wiki/API_v0.6)
and [OAuth documentation](https://wiki.openstreetmap.org/wiki/OAuth).

## 10. Public transport

Write independent functional specifications and worked examples for PtStop,
BundleSegment, Leg, Trip and Line before implementing each layer. Derive them from
OSM alone and retain source occurrences and diagnostics. Verify incremental updates
against a complete rebuild. PT corrections produce ordinary OSM transactions.
[PT-ORIGIN.md](PT-ORIGIN.md) says which PT Assistant code may be ported and which is written
new. [PT-PARITY.md](PT-PARITY.md) lists the plugin's functions and their status. Scheduling
and real-time data stay outside the model. GTFS is only compared with it.

### 10a. PtStop — route visits and inspector

[PtStop specification and examples](PTSTOP.md) describes the provisional
pairing rule. Call `rustgis_data::osm::pt::route_stops(&snapshot, relation_id)`
for a selected route. Each visit borrows its original member or pair. The
result also records other members and issues by their source slots. Rebuild
after an edit or undo. No persistent PT identity or cache is introduced.

Open a route relation in the OSM editor and choose **Inspect stops**.
Select a stop or platform to highlight its member, then **Back to members**
to return to that occurrence. Multiple boarding positions per platform and
legacy tagging still need mapper review.

### 10b. BundleSegment — read-only library

[BundleSegment](BUNDLESEGMENT.md) specifies how to derive shared directed
runs and preserve disconnected and unresolved evidence. Use
`rustgis_data::osm::pt::bundles(&snapshot, route_ids)` with the full selection
of routes to compare. See the [real route checks](BUNDLESEGMENT.md#route-checks).

### 10c. Leg — selected route prototype

Open **Inspect stops** and enable **Legs between the stops**. See the [Leg specification](LEG.md) for placement and overlap rules.

### 10d. Trip — one route as it is travelled

[Trip](TRIP.md) reads one ordered route relation with its gaps and repeated stops. Call
`rustgis_data::osm::pt::trip(&snapshot, relation_id)`. The **Public transport** panel shows
its shape, how many legs are traced and which stops are visited again.

### 10e. Line — variants of a route master

[Line](LINE.md) groups the variants a route master lists, never by name or number. Call
`rustgis_data::osm::pt::lines(&snapshot, &go)`. Routes in no route master are listed on
their own, and inconsistent members are reported for mapper review.

Document the answer and worked examples for each layer before implementing
it. Leave ambiguous associations visible for mapper review.

Compare separately sourced GTFS feeds with the derived model. Check provenance and
licensing before proposing changes. Removing GTFS must leave all five layers unchanged.
Benchmark optional DuckDB Spatial storage against in-memory lookups, edits and rebuilds
before choosing persistence. Keep a browser-compatible path.

## Upstream review

First discuss a local OSM editing workflow with maintainers. Demonstrate the shared-node
case and ask where native snapshots should live. Coordinate before substantial integration,
new crates, dependencies or changes to project storage, core types or plugin contracts.
Follow [CONTRIBUTING.md](../CONTRIBUTING.md) and [AGENTS.md](../AGENTS.md).
Use background work with progress and cancellation for input-sized desktop operations.
Run cargo xtask ci before committing, inspect real results and provide UI evidence
for visible changes. Keep each proposed contribution independently reviewable.
