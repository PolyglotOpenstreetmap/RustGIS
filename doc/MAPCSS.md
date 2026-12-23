# MapCSS in the OSM editor

Open **OSM Editor → Style → MapCSS…**. Choose **Public transport example**,
paste rules, or use **Open MapCSS…** to read a local UTF-8 file. Review
the draft and click **Apply**. Use **Copy** to take the draft to an
external editor. **Use default style** switches off the style without
discarding the draft.

Styles affect the desktop working copy in either interaction mode. They
are local to the editor session. They do not change OSM tags, upload
data, modify GIS layer styles or fetch external resources. Rejected
drafts leave the last applied style active. Errors include a line number.

## Try it on a bus route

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
or undo an edit to see the style update. The [bundled example](../crates/ui-egui/src/osmeditor/mapcss/transit.mapcss)
also distinguishes tram and light rail ways, platform ways and stop positions.

## Supported subset

- Targets are `node`, `way` and `*` (both). Prefix a target with
  `relation[...] >` to test direct membership in any matching loaded,
  visible relation. Missing parents cannot match. A match does not
  reorder, deduplicate or rewrite relation occurrences.
- Filters are `[key]`, `[!key]`, `[key=value]` and `[key!=value]`.
  Inequality matches when no occurrence has that value, including
  absent keys. Conditions in a selector all have to match. Commas
  separate alternatives. Quote keys and values with spaces or punctuation.
  String comparisons are case-sensitive. Block comments are supported.
- Put zoom after the target, before filters. Examples include `way|z14`,
  `way|z12-16`, `node|z16-` and `node|z-10`. Bounds are inclusive and
  use the integer part of the map's web zoom at its centre.
- Ways use `color` and `width`. Nodes use `symbol-shape` (circle or
  square), `symbol-size` (diameter or side) and `symbol-fill-color`.
  Both use `text` (a tag key) and `text-color`. Sizes are unitless
  screen points from 0.5 to 32. Colours accept `#RGB`, `#RRGGBB`,
  red, green, blue, black, white and yellow.
- Later matching declarations replace earlier ones property by property.
  Editing highlights and the Legs overlay keep priority. Hit testing,
  snapping and dense-view simplification are unchanged. Labels are
  limited to 200 per frame and 50 characters each.

This is a subset of MapCSS. Area fills, nested selectors, role filters,
classes, pseudo-classes, expressions, validators, imports, images and
escaped strings are outside this first version. Styles are limited to
64 KiB, 128 selectors, eight filters per selector part and 24 declarations
per rule.
