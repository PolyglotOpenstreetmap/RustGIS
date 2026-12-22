# MapCSS in the OSM editor

Open an OSM working copy and choose **OSM → Imagery → MapCSS style…**.
Choose **Load example** and **Apply** to try [the sample stylesheet](../crates/osm-editor/examples/streets.mapcss).
With [walk.osm](../crates/data/src/osm/walk.osm), the two footways turn red.
Zoom in to level 15 or closer to see their names.

You can also paste rules into the editor or use **Open MapCSS…** to read and
apply a local UTF-8 file. If a rule fails, the window shows the line number
and keeps the previous style active. **Use default colours** turns off
the sheet and keeps the draft for editing.

**Save copy…** writes the draft to a new `.mapcss` file. Save it before
opening another stylesheet, loading the example or closing the working copy.
The style belongs to the current working copy. It stays out of project files,
OSM sessions, exported data and uploads.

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
  `text-color` and `font-size`. Way labels use the longest segment with its
  midpoint on screen. The editor keeps its selection and inspection highlights.

## Limits

This is a rendering subset. Relation rendering, JOSM validation, regexes,
classes, subparts, imports, icons and expression evaluation are unsupported.
The parser rejects unsupported rules. It never fetches external resources.

Sheets accept up to 64 KiB, 256 selectors, eight tests per selector and
32 declarations per rule. The canvas limits labels to 80 characters and
250 per frame. It skips fills on incomplete rings, failed triangulations,
rings over 1,024 vertices and rings beyond the frame's triangulation budget.
The existing density overview and route inspection colours take priority.
