# MapCSS in the OSM editor

Open an OSM working copy and choose **OSM Editor → Style → MapCSS…**.
Choose **Load example** and **Apply** to try [the sample stylesheet](../crates/osm-editor/examples/streets.mapcss).
With [walk.osm](../crates/data/src/osm/walk.osm), the two footways turn red.
Zoom in to level 15 or closer to see their names.

You can also paste rules into the editor or use **Open MapCSS…** to read and
apply a local UTF-8 file. If a rule fails, the window shows the line number
and keeps the previous style active. **Use default colours** turns off
the sheet and keeps the draft for editing.

**Save copy…** writes the draft to a new `.mapcss` file. Save it before
opening another stylesheet, loading an example or quitting RustGIS. Use **Copy** to copy the draft.
The style and draft persist across working copies in this desktop session. It stays out of project files,
OSM sessions, exported data and uploads.

## Try it on a bus route

Choose **Public transport example** and **Apply** to try these rules.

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

- **Ways** support `color`, `width`, `opacity`, `casing-color` and `casing-width`.
  Complete closed rings also support `fill-color` and `fill-opacity`.
- **Nodes** support `symbol-shape` (circle, square or triangle), `symbol-size`,
  `symbol-fill-color`, `symbol-stroke-color` and `symbol-stroke-width`.
- **Labels** use `text: name` or `text: tag("name:fr")` to read a tag, plus
  `text-color` and `font-size`. Way labels use the longest segment with a visible portion, centred on that portion. The editor keeps its selection and inspection highlights.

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
  lists 5,000 findings and counts the rest.

**Check copy** uses the rules of the active sheet when it has any, otherwise
the [standard rules](../crates/osm-editor/examples/checks.mapcss). **Validation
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
The existing density overview and route inspection colours take priority.
