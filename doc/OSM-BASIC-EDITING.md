# Basic OSM editing with JOSM and iD interaction styles

Fork implementation plan for the desktop OSM working copy. This work takes priority over Trips and Lines. Review the input
conventions and shared editing API with maintainers before substantial
implementation. The two styles edit exactly the same OSM graph.

## Using the current desktop prototype

1. Open a working copy. Choose **OSM · iD** or **OSM · JOSM** at the bottom right.
   Click a way, then Shift-click additional nodes or ways. **Keep first** drops
   the additional selection. **Apply tag** changes the primary object.
   **Review tag across selection** lists old values and counts before
   **Apply tag to selection** changes the group in one undo step.
2. Open **Edit geometry** in the object panel. In iD style right-click also
   opens the geometry menu. Move a selection with **Move**, click an origin
   and destination, then **Apply geometry**. From the context menu the
   right-click provides the origin. JOSM style also supports direct dragging.
   Review the displacement, tagged nodes and affected parent count.
3. For precise moves enter east and north offsets in metres, then **Translate**.
   Rotation uses degrees around the vertex centroid. Scale uses a positive
   factor. Reflect flips east and west. Check the preview and apply or cancel.
4. For a route split select the way, Shift-click the cut nodes, then **Split**.
   For a repeated vertex use **Way geometry** and its one-based position.
   Confirm undecided traversal directions individually. All edits share one
   undo stack. Only loaded objects can be checked.
5. For equal spacing select an open way or at least three nodes in order.
   **Distribute** straightens the baseline too. **Straighten** projects onto
   the same baseline without imposing equal spacing. **Square** accepts a
   near-rectangular way or a single unshared corner. **Circle** spaces the
   existing vertices around their centroid. No node is silently discarded.
6. Run `cargo run -p rustgis-ui-egui --example ui_shot -- doc/osm-basic.jsonl`
   to inspect a synthetic shape before and after squaring and undoing.

### Drawing onto existing ways

Turn on **Snap** in the OSM ribbon. An orange ring reuses an existing
node. A square and a way label mark a proposed insertion. Existing nodes
take priority. Point, Line, Area and Continue can insert a vertex on a
target edge. Continue excludes the way currently being extended. Merely
crossing another line does not create a junction. Hold Ctrl in JOSM style
or Alt in iD style to bypass snapping for one click.

At overlapping edges, select the intended way before drawing or zoom in.
If there is no unique target, the click is blocked. Only the indicated way
receives the new node. A shared point belongs to both the sketch and the
target, even if several points on the same edge were drawn in reverse
order. Escape abandons the sketch. One Undo reverses a finished sketch
and its insertions together. Use **Join node** for an existing detached
node when the way should bend to reach the node.

### Names and IDs

Panels, lists and questions name an object by its `name`, else its `ref` or
address, else its kind, such as *Secondary road* or `highway=motorway_link`.
An untagged object, or one missing from the copy, shows its ID. The inspector
shows the ID below the name, and the lists show it on hover. Merging and
combining show it in the question, because one of the two IDs is retired.
Fields that ask for an object still take an ID.

### Connecting an existing node

To move a stop position onto a road, enable **Snap** in Select mode.
Drag the node onto the road and look for the orange square and the name of the road.
Release, check the target in the side panel, then choose **Apply geometry**,
or press Enter. The same question stands at the top of the map.
The editor inserts the same node ID into the road. Other ways that share
the node follow its new position. One Undo restores the position and road.
An ambiguous edge blocks placement. Zoom in and retry. A way that already
contains the dragged node is excluded from edge snapping.

In iD style, hold Alt at release to move freely. Drop onto another node
with Snap enabled to propose a merge. In JOSM style, Ctrl bypasses edge
snapping and requests a merge when released over another node. To merge
two selected nodes, use M in JOSM or C in iD. Check which ID will survive.
For each conflicting tag, select the value to retain before applying.
Duplicate keys within a single object require separate cleanup. Only
loaded parent objects can be checked. Escape cancels the review.

To disconnect a shared vertex, select the way and Shift-click the vertex,
then use G in JOSM or **Disconnect** in the iD context menu.

### Editing route ways

Review the loaded relations before applying an edit. Member numbers start at
one. The editor checks all affected routes together. A failure leaves every
way, relation and undo entry unchanged. Unloaded references remain unknown.

- **Split** (JOSM P, iD X) keeps the first part’s ID. Each visit expands
  independently, in reverse part order for a backward traversal. Choose
  the direction of each undecided visit. The role itself stays unchanged.
  Review again if the node sequence or selected cuts change.
- **Combine** (C) keeps the primary way ID. The ways must have identical
  ordered tags and meet end to start. Every occurrence must pair with its
  immediate neighbor in the same route. Forward pairs follow way order,
  backward pairs follow the opposite order. Two absent roles or two
  explicitly empty roles allow either order. A stop between the two ways,
  a partial traversal, mixed roles or an unsupported role blocks the edit.
- **Reverse** (JOSM R, iD V) reverses node order and swaps each explicit
  `forward` and `backward` role in place. Absent and empty roles remain
  distinct. Other roles block reversal, which is said before anything is asked.
  Tags turn with the way so that they go on saying the same of the ground:
  `forward` and `backward`, `left` and `right`, the sign of `incline`, `oneway`
  on one side (`cycleway:left:oneway`), and the direction of signs and signals
  that are on this way alone. The inspector lists each change. It also lists the
  tags to check, which keep their value: `oneway` itself, `waterway`, lanes with
  no direction, a sign shared with another way, and the inner side of
  `cycleway:right:separation:left`.

Stop and platform memberships, turn restrictions and other non-route
relations require separate review and block these operations. Closed ways
with loaded parents remain outside this workflow.

### Scope of this iteration

The table below is the interaction target. The current implementation keeps
a primary object selected. Working sets for transforms are limited to 2,000
distinct nodes within 50 km of the first vertex. Missing coordinates on
affected ways block transforms. A move can affect unselected ways through
shared nodes. Review those connections before applying. Closed line splitting
is limited to explicitly linear tagging without loaded parents. Delete works
on one unreferenced object at a time and leaves orphan vertices for review.

Use **Join node** after setting an edge's starting position in **Way geometry**.
Expanding a point out of a feature,
guide-based squaring, protected anchors, curve-preserving distribution,
three-point circle creation, arbitrary reflection axes and
polygon partition are follow-up work. Ring closure by itself adds no area tag.
The checks for collapsed edges and proper crossings do not replace a full
OSM validator. Keep a separate copy when testing.

## Choosing the style

Put a FreeCAD-style selector at the **far right of the bottom status bar**
whenever the OSM working copy is active. The button names the current style.
Clicking it opens a menu upwards.

```text
                                          ┌─────────────────┐
                                          │   JOSM          │
                                          │ ✓ iD            │
                                          └─────────────────┘
  Zoom 18   2 nodes selected    Messages    OSM style  iD ▴
```

- Replace the ribbon's Interaction group with this control. Keep editing tools
  in the ribbon, with labels and tooltips reflecting the selected style.
  Keep the existing profile commands callable from search and scripts.
- Reserve space in the right-hand group of `chrome::status_bar`. On narrow
  windows shorten the label to **iD ▴** or **JOSM ▴** before hiding readouts.
  Provide an accessible name, keyboard navigation and a checked menu item.
- Start with today's iD default. Remember the last explicit choice as a user
  preference across launches. Never write it into OSM data or a project.
- Switching returns to Select. Preserve selection order, focused member slot,
  camera, imagery, snapping preference, clipboard, dirty state and history.
  Update cursor and hints immediately. Switching creates no undo entry.
- During a sketch, drag, pending preview, conflict review or write, show why
  switching is unavailable. Offer Finish or Cancel for drafts. Never discard
  work implicitly. Keep other RustGIS views and text inputs unaffected.

## What users should be able to do

The table gives target desktop behaviours. Named menu items are also
available through command search. The status bar shows a hint for the
current tool. The profiles cover familiar workflows without promising
complete compatibility with either editor.

| Task | JOSM style | iD style |
| --- | --- | --- |
| Navigate | Right drag pans, wheel zooms | Background drag pans, wheel zooms |
| Select | S, click, Shift adds, Ctrl/Cmd toggles, left drag selects a rectangle, Alt-click cycles overlapping objects | Click, Shift-click adds or removes, Shift-drag lassos, right-click opens contextual actions |
| Create | A draws. Click the last node again or Enter to finish. Click the first to close | 1 Point, 2 Line, 3 Area. Finish a line by double-click or Enter. Close an area at its first node |
| Continue | A from an endpoint, Alt starts a separate way, Shift places unconnected nodes | Select endpoint and Continue (A) |
| Snap temporarily off | Ctrl while drawing | Alt during drawing or vertex drag |
| Reshape | Drag a node or drag a midpoint cross to insert | Drag a vertex, double-click an edge or drag its midpoint triangle |
| Move a whole way or group | In Select, drag the selected geometry after a movement threshold | Choose Move (M), move the pointer, click to place |
| Connect | Ctrl-drag onto another node or Merge Nodes (M). Join Node to Way (J) | Snap onto a node or edge, or Merge (C) for compatible selections |
| Separate | Unglue (G) duplicates a shared node. Alt+J removes it from a chosen way | Disconnect (D) for shared topology, Extract (E) for a point feature |
| Split | P at selected nodes. Include the intended way at a shared junction | Split (X) at selected vertices. Selecting lines limits the targets |
| Combine or reverse | C combines compatible ways, R reverses | Merge (C) for lines, Reverse (V) |
| Straighten | Align Nodes in Line (L) | Straighten (S) |
| Equal spacing | Distribute Nodes (Shift+B) | **Distribute nodes** in the edit menu, a RustGIS extension |
| Right angles | Orthogonalize Shape (Q), optionally with two guide nodes | Square (Q) for a corner or feature |
| Round shapes | Align in Circle (O), Create Circle (Shift+O) | Circularize (O) |
| Transform | Ctrl+Shift-drag rotates, Ctrl+Alt-drag scales | Rotate (R), Reflect, and a shared Scale command |
| Correct mistakes | Delete, undo, redo, Backspace in a sketch, Escape cancels | Same, with contextual Delete and visible undo/redo |

Undo and redo (Ctrl+Z, Ctrl+Shift+Z or Ctrl+Y) act on the working copy while its
view is open. Undo first cancels a pending edit or takes back the last point of a sketch.

In JOSM style a drag is applied when it is let go, and one Undo takes it back:
moving nodes or the selection, turning, scaling, and pulling a new vertex out of
a way. Merging and connecting nodes still ask, and so does every drag in iD style.

A copy opens with nothing selected. A click on empty map or Escape clears the
selection. A session saved with nothing selected opens that way too.

With a relation selected, clicking an object outside it selects that object.
Double-click opens a member. Shift-click offers an object as a new member.

Provide button alternatives for drag modifiers and OS-reserved keys.
Dispatch only the active profile's shortcuts while the editor owns focus.
For example M must never merge in iD, and R must never reverse in iD.
Show unavailable actions with a reason such as “Select two nodes on this
closed way”. An ordinary click must never start a move.

## Delivery sequence

### 1. Selector, selection and navigation

Reuse the profile and command guards in `osmeditor/interaction.rs` and
`osmeditor/toolbar.rs`. Route pointer events in `osmeditor/canvas.rs`
before generic map panning. Keep an ordered set of typed object IDs and a
primary selection. Track node indices and relation member slots separately
so two visits to the same object remain distinguishable. Add hover feedback,
overlap picking, rectangle/lasso, context menu and keyboard hints.

**First PR** moves the selector, persists the preference and updates the
existing profile walkthrough. Test switching both ways, narrow windows,
relaunch, typing into tags and a blocked switch mid-sketch. Follow with
multi-selection and navigation before adding group edits.

### 2. Move nodes and entire ways

Extend the existing node preview to sets of unique node IDs. For a way,
translate every vertex by one common displacement in a local metric frame.
A closed ring's first and last reference move once. Preserve node IDs,
way order, tags and relation membership. Preview connected ways outside
the selection and highlight any shared or tagged nodes. Show the number
of affected loaded objects. Require explicit confirmation for collateral
moves. Offer Disconnect as a separate action. Never detach automatically.

**Check** moving two ways sharing a junction translates the junction once.
An unselected branch stays connected. Escape changes nothing. Undo restores
the exact original coordinates in one step even after switching profiles.

### 3. Draw and reshape

Extend the existing Point and Draw operations with Area, continuation,
midpoint insertion, vertex removal and snapping to edges. An area closes
by reusing the first ID and requires three distinct vertices. Treat area
semantics separately from closure, especially for roundabouts. Show whether
a snap reuses a node, inserts one into an edge or leaves objects separate.
At coincident ways offer explicit targets. Crossing lines alone never join.
Distinguish removing a vertex from deleting its OSM node.

**Check** trace a building over imagery, extend a road, add a shared
junction, and draw a bridge across a road with snapping suppressed.

### 4. Split, combine and repair topology

Expose existing Split, RouteSplit, Join, Reverse, Merge and Disconnect
through selection and contextual commands. Start with current eligibility
checks. Add multiple cuts, explicit occurrence choice on loops, and two
cuts on a closed linear way. Treat splitting an area into polygons as a
separate future tool. Preview retained IDs, created objects, tag conflicts,
affected parents and each ordered relation replacement before applying.

Preserve repeated route visits and reverse traversal order per occurrence.
Keep unsupported restrictions, ambiguous directions and incomplete required
geometry blocked with an explanation. Extend support by relation type only
with tests. Include safe deletion, orphan review and tag editing for the
selection. Never silently replace differing tag values in bulk.

**Check** split a road used twice in opposite directions by one bus route.
Verify both original slots, roles, stop ordering, shared split node and
retained ID. Undo, redo and reopen an exported copy. Recompute PT views.

### 5. Precision geometry

| Tool | First version and acceptance check |
| --- | --- |
| Align | Project intermediate nodes onto the line between fixed endpoints. Keep their order. Spacing can remain uneven |
| Distribute | Select at least three ordered nodes or an open way. Keep endpoints fixed. Place interior nodes at equal intervals along the straight baseline. Preview loss of bends. Offer equal spacing along a curved path separately later |
| Square | Fit near-right and near-straight angles using the dominant orientation or two explicit guides. Support a whole ring, then selected corners. Preserve winding, closure and every node ID |
| Rotate, scale, reflect | Preview the pivot or axis and numeric angle or factor. Refuse collapse and flag direction-sensitive tags |
| Circle | Fit selected nodes while retaining cyclic order. Creating a circle with new nodes is a separate command |

Use a local metric frame independent of display CRS. Quantize once to OSM
precision and validate again. Reject new self-intersections, collapsed
edges, reordering and unsatisfied constraints. Leave existing unrelated
invalid data intact. Show maximum displacement and allow protected anchors.
Never silently redistribute a stop position, crossing or shared junction.

**Check** distributing five nodes along a 40 m baseline yields four 10 m
intervals within coordinate precision. Square a rotated rectangle without
aligning it to north. Refuse an impossible fit with locked corners.

## Implementation and review

Keep one command implementation in `crates/osm-editor/src/edit`. UI styles
translate gestures to typed requests. A pure planner reads one snapshot
and returns changes, affected references and warnings. Render the proposal
without mutating the snapshot. Reject stale proposals. Commit a complete
gesture as one reversible edit and refresh spatial indexes, selection and
derived PT data. History belongs to the working copy. Only loaded parents
are known, so report limited coverage clearly.

For each phase, replay equivalent gestures in both styles and compare
resulting OSM objects, ordered references and undo/redo results. Test
missing targets, temporary IDs, ring closure and repeated references.
Use the existing headless UI walkthroughs for screenshots and keyboard
regressions. Keep ordinary GIS layers, OSM upload and PT inference outside
the gesture handlers.

## Manual references

- JOSM [Map view](https://josm.openstreetmap.de/wiki/Help/MapView),
  [Select, move and transform](https://josm.openstreetmap.de/wiki/Help/Action/Select)
  and [Draw](https://josm.openstreetmap.de/wiki/Help/Action/Draw).
- JOSM [Tools](https://josm.openstreetmap.de/wiki/Help/Menu/Tools),
  [Split Way](https://josm.openstreetmap.de/wiki/Help/Action/SplitWay),
  [Distribute Nodes](https://josm.openstreetmap.de/wiki/Help/Action/DistributeNodes)
  and [Orthogonalize Shape](https://josm.openstreetmap.de/wiki/Help/Action/OrthogonalizeShape).
- iD [built-in English manual and shortcut definitions](https://github.com/openstreetmap/iD/blob/develop/data/core.yaml)
  under Help, including selection, points, lines, areas and operations.
  The shared Distribute and Scale menu entries are RustGIS proposals.
