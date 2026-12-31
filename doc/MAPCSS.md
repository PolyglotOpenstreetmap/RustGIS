# MapCSS in the OSM editor

A working copy opens with the [standard style](../crates/osm-editor/examples/standard.mapcss).
It tells apart what a mapper looks for first:

| Drawn as | Objects |
| --- | --- |
| Blue, green, red, orange, yellow and grey lines | Motorways, trunk, primary, secondary, tertiary and other roads |
| Dashed lines | Footways (green), cycleways (violet), paths, bridleways, tracks and steps |
| Dark dashes on a light line, violet lines | Railways, trams and light rail |
| Filled areas | Buildings, land use, water, leisure and parking |
| Blue squares, orange dots | Bus stops and platforms, stop positions |
| Red dots, triangles, light blue squares | Traffic signals, level crossings and give way signs, crossings |
| Small yellow squares, thin grey lines | Nodes and ways without tags |
| Teal outline | Ways changed or added since the last upload |

To change it, open a working copy and choose **OSM Editor → Style → MapCSS…**.
**Standard**, **Streets example** and **Public transport example** show a bundled style
with one click and put its rules in the box. Change them and choose **Apply**. Rules of
your own are put aside when you choose a bundled style: **My rules** brings them back.

You can also paste rules into the editor or use **Open MapCSS…** to read and
apply a local UTF-8 file. If a rule fails, the window shows the line number
and keeps the previous style active.

**Save copy…** writes the draft to a new `.mapcss` file. Save it before
opening another stylesheet or quitting RustGIS. Use **Copy** to copy the draft.
The style and draft persist across working copies in this desktop session. It stays out of project files,
OSM sessions, exported data and uploads.

## Try it on a bus route

Choose **Public transport example** to try these rules.

```css
/* Show direct way members of a loaded bus route. */
relation[type=route][route=bus] > way {
    color: #00897b;
    width: 4;
}

node[highway=bus_stop], node[public_transport=platform] {
    symbol-shape: square;
    symbol-size: 12;
    symbol-fill-color: #fbbf24;
}

node|z16-[highway=bus_stop][name] {
    text: name;
    text-color: #1468c0;
}
```

At zoom 16 and above, named bus stops also show their names. Edit a tag
or undo an edit to see the style update. The [bundled example](../crates/osm-editor/examples/transit.mapcss)
also distinguishes tram and light rail ways, platform ways and stop positions.

## Writing rules

```css
/* Highlight multi-lane roads and stops with missing names. */
way[highway][lanes>=2] {
    color: #c54b32;
    width: 4;
    casing-color: #732b20;
    casing-width: 1;
}
node[highway=bus_stop][!name] {
    symbol-shape: triangle;
    symbol-size: 14;
    symbol-fill-color: orange;
}
area[building] { fill-color: #96755e; fill-opacity: 0.4; }
node|z16-[name], way|z16-[name] { text: name; font-size: 13; }
```

Rules apply in file order. A later rule replaces only the properties it
sets. Changing a tag, undoing or redoing an edit updates the styling.

| Selector | Meaning |
| --- | --- |
| `*`, `node`, `way` | All drawn objects, nodes or ways |
| `relation[type=route] > way` | Direct way members of a loaded, visible route relation |
| `line`, `area` | Non-area ways or closed ways classified as areas by RustGIS, including the `area=yes/no` override |
| `[key]`, `[!key]` | Present or absent tag |
| `[key=value]`, `[key!=value]` | Exact match or no matching value, including a missing key |
| `^=`, `$=`, `*=`, `~=` | Prefix, suffix, substring or item in a semicolon-separated list |
| `<`, `<=`, `>`, `>=` | Numeric comparison of finite values without units |
| `|z15`, `|z12-16`, `|z15-`, `|z-14` | Inclusive zoom ranges using the web map zoom at the centre, rounded down |
| `:closed`, `:selected`, `:new`, `:modified` | Closed way, selection, locally created object or pending modification |
| `:tagged`, `:untagged` | At least one tag or no tags |

Combine tests without spaces. Use commas for alternatives and single or
double quotes around tag values containing spaces. Colours accept CSS
names, hex and RGB/HSL functions. Sizes use screen points with optional
`px`. Opacities range from 0 to 1.

- **Ways** support `color`, `width`, `opacity`, `casing-color`, `casing-width`, `dashes` and `z-index`.
  `dashes: 6, 3` draws 6 points and leaves out 3, `dashes: none` is a solid line. Ways with a
  higher `z-index` (-100 to 100, 0 unless set) lie over the others. Fills keep the same order
  among themselves, under all lines.
  Complete closed rings also support `fill-color` and `fill-opacity`.
- **Nodes** support `symbol-shape` (circle, square or triangle), `symbol-size`,
  `symbol-fill-color`, `symbol-stroke-color` and `symbol-stroke-width`.
- **Labels** use `text: name` or `text: tag("name:fr")` to read a tag, plus
  `text-color`, `text-halo-color`, `text-halo-radius` and `font-size`. Way labels use the longest segment with a visible portion, centred on that portion. The editor keeps its selection and inspection highlights.

## Validation rules

A rule can report the objects it matches in the **Validation** panel. The
message is in quotes, or in `tr("…")` as JOSM writes it.

```css
relation[type=route][!route] { throwError: "Route without its kind of transport"; }
way[highway=road] { throwWarning: "Road of unknown class"; }
node[highway=bus_stop][!name] { throwOther: "Bus stop without a name"; }
```

- `throwError`, `throwWarning` and `throwOther` can stand beside drawing
  properties. They never change how an object is drawn.
- `relation` alone selects relations in a rule that only reports. A
  relation has no drawing of its own.
- Zoom ranges are ignored and `:selected` matches nothing, so the result
  is the same wherever the map is.
- Only loaded objects are checked. Deleted objects are skipped. The panel
  lists 5,000 errors, 5,000 warnings and 5,000 others and counts the rest.

**Check copy** uses the rules of the active sheet when it has any, otherwise
the [standard rules](../crates/osm-editor/examples/checks.mapcss). A sheet of such rules
alone leaves the standard style on the map. **Validation
example** in the style panel puts those in the editor to change. Fixes
(`fixAdd`, `fixRemove`), `assertMatch`, `group` and message placeholders
such as `{0.key}` are refused.

## Limits

This is a subset. Relation rendering, automatic fixes, regexes,
classes, subparts, imports, icons and expression evaluation are unsupported.
The parser rejects unsupported rules. It never fetches external resources.

Sheets accept up to 64 KiB, 256 selectors, twelve tests per selector and
32 declarations per rule. The canvas limits labels to 80 characters and
250 per frame. It skips fills on incomplete rings, failed triangulations,
rings over 1,024 vertices and rings beyond the frame's triangulation budget.
A frame draws at most 40,000 dashes. The way that would pass that and the ways after it are drawn solid.
The existing density overview and route inspection colours take priority.
