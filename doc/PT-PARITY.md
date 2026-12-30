# PT Assistant functions in RustGIS

What the JOSM plugin does and where RustGIS stands. The baseline is plugin `master` at
`d7d9d1b8` (#244) with the wiki pages
[PT Assistant](https://wiki.openstreetmap.org/wiki/JOSM/Plugins/PT_Assistant) and
[GTFS](https://wiki.openstreetmap.org/wiki/JOSM/Plugins/PT_Assistant/GTFS). Later plugin
changes are added at the end by pull request number. [PT-ORIGIN.md](PT-ORIGIN.md) says what
may be ported.

Status: **–** not started, **part** partly there, **done**.

## Checks (phase 2 unless noted)

| Test | Subject | Fix in the plugin | Status |
| ---: | --- | --- | --- |
| 1 | Route type doesn't match the road | open the route | done |
| 2 | Road under construction | open the route | done |
| 3 | Oneway passed in the wrong direction | open the route | done |
| 4 | Gap that sorting closes | sort | done |
| 5 | Roles don't match tags | none | done |
| 6 | Route should start and end at a stop position | open the route | done |
| 7 | First or last way needs a split | none | done |
| 8 | Stop position not on a way | none | done |
| 9 | Platform is part of a way | make it a stop position | done |
| 10 | Stop not served | open with the stop selected | done |
| 11–13 | Ways between two stops: one, several or no fixes | replace the stretch | done |
| 14–17 | Stop areas (optional) | none | done |
| 18 | `fixme:relation=order members` | sort | done |
| 19 | Sorting closes some gaps | sort | done |
| 20 | One way missing | add it | done |
| 21 | `from` and `to` differ from the stop names | none | done |
| 22 | First or last stop not on the first or last way | open the route | done |
| 23 | `route_ref` differs from the routes | none | done |
| 24–26 | Comparison with a GPX track (phase 5) | mark as false positive (25) | – |
| 27–29 | Comparison with a GTFS variant (phase 8) | add or review stops | – |
| 30 | Gap in a bicycle, foot or horse route (optional) | none | done |
| 31 | Duplicate bicycle, foot or horse route | none | done |
| 32 | Way of the first or last stop not in the route | add it | done |
| 33 | One or two ways too many at a gap | remove them | done |
| 34 | Stops not in travel order | order the stops | done |
| 35 | Stop position and platform apart | order the stops | done |
| 36 | Ways run the wrong way past stops | none | done |
| 37 | Route in the route master of another line | none | done |

## Everything else

| Phase | Function | Status |
| ---: | --- | --- |
| 2 | "Ways and Stops": stops beside their ways, gap count, previous and next gap | done |
| 2 | Relation editor tab "Ways and Stops": roles, sort, sort below, reverse, add the selection per column | done, as the route editor |
| 2 | Relation editor: buttons for the first and the last stop, and opening at the end where the ways are wrong | done |
| 2 | Add the ways next to the stops, from the loaded ways (download: phase 5) | part |
| 2 | Check a file from the command line (not in the plugin) | done |
| 2 | Compare lines, `ref` and mode of a route with its route master | part |
| 3 | Style: validation and direction | – |
| 3 | Style: network levels | – |
| 3 | Style: legs between the stops | part |
| 3 | Style: spider diagram | – |
| 3 | Stop shading, platform triangles, opacity, labels, scale limits, names from tags | – |
| 3 | Route explorer by way, leg or stretch | – |
| 4 | Sort route members, convert to version 2, fix name, from and to ([PTTOOLS.md](PTTOOLS.md)) | part |
| 4 | Create the opposite direction and the route master | done |
| 4 | Add missing stops (the operator's choice of platforms or stop positions with phase 7) | part |
| 4 | Extract into a new relation | – |
| 4 | Entry-only and exit-only roles | – |
| 4 | Distance between stops | – |
| 4 | Add stop position | done |
| 4 | Edge selection | done |
| 4 | Double split | done |
| 4 | Split roundabout | done |
| 4 | Customize stop, transfer details to the platform node | done |
| 4 | Stop areas, settings for an area, `mapping-areas.json` | – |
| 5 | Download incomplete members, around stops, around gaps, along a track | – |
| 5 | Choice of Overpass server, OSM API as fallback | – |
| 5 | Link GPX tracks, compare routes with GPX, remove and reroute ways | – |
| 6 | Helper: connect the stops, ways the stops don't need | – |
| 6 | Helper: walk the route, with the plugin's keys | – |
| 6 | Helper: loops, spoons, crossing ways, splits, oneway exceptions | – |
| 6 | Helper: follow the GPX track, download on the fly, log | – |
| 6 | Helper: compare with other routes, repair shared stretches, review related routes | – |
| 6 | Helper: bicycle routes | – |
| 7 | GTFS feeds: zip, text folder, Parquet folder, recent feeds | – |
| 7 | Variants, shorter variants, terminus bays, temporary and uncommon trips | – |
| 7 | Operator profile with name rules, import and export | – |
| 8 | GTFS browser: variants, stop sequences, schedules, timeline, raw tables | – |
| 8 | Load and apply: routes, route masters, tracks, reference layer | – |
| 8 | Update stops from GTFS, stop changes, trip changes | – |
| 8 | Look up a stop reference, name rule from a stop and a street, conflicts | – |
| 8 | List of objects to look at | – |
| 9 | OSM cache, learned hops, update for the area of a feed | – |
| 9 | Reports, route health | – |
| 9 | Cached network on the map, line diagrams | – |
| 10 | Feed setup and first-use wizards, settings | – |

## Not taken over

Only what belongs to JOSM itself: installing JOSM plugins, JOSM's toolbar and its error layer.

## Plugin changes after the baseline

None noted yet.
