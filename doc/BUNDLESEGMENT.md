# Phase 10b · BundleSegment

[PT Assistant #125](https://github.com/JOSM/pt_assistant/pull/125) describes
a bundle segment as a maximal run of directed ways travelled by exactly
the same set of routes. [#126](https://github.com/JOSM/pt_assistant/pull/126)
confirms that sharing is directional. This specification uses only those
published behaviors and native OSM identities. The conservative handling of
incomplete paths below is a RustGIS design choice.

## Scope and evidence

Supply a snapshot and the signed IDs of the route relations being compared.
The set is relative to that selection. Never substitute a ref, route master
or line for a relation. Traverse each route's direct way members in order,
excluding stop and platform evidence. Keep every original zero-based slot.
A stop is not a segment boundary. A missing, deleted, degenerate, nested or
unsupported path member interrupts a run and contributes a diagnostic.

Orient a way in stored node order or its reverse. Honor explicit forward
and backward roles. For unmarked ways constrain both possibilities using
neighbor endpoints. Only identical node IDs connect. Missing node coordinates
do not destroy topology. Equal coordinates on distinct nodes do not connect.
Keep a diagnostic for every unresolved direction or break. No implicit
routing across gaps, roundabout arcs or one-way legality checks.

## Maximal runs

The key is a way ID and direction. A run can extend from A to B only if
every occurrence of A continues to B and every occurrence of B comes from
A. This enforces the same route set and splits at forks, joins, gaps and
route boundaries. Each step retains its node sequence, direction and
source occurrences. Repeated traversals contribute multiple slots but a
single route ID. Reverse travel has its own key. Rebuild after edits.

## Examples

- R1 walks A B C D and R2 walks X B C Y. The shared run is B C.
  A, D, X and Y each have their own route set or boundary.
- R3 walks reverse C then reverse B. Its two-step run stays separate.
- A B A B in one route yields one A B segment with two occurrences per
  step when directions are explicit. The end of the route breaks the cycle.
- A, missing way, B never forms a two-step run, even if endpoints match.
- An isolated unmarked way has two possible directions. Report its slot
  and withhold it from directed sharing until evidence becomes available.

## Stop placement

For each route and stop node, retain all matching positions on resolved
ways in travel order. At a shared endpoint combine the arriving and
departing member slots. Either side can be absent at a boundary. A loop
can supply multiple candidates. Do not assign a visit to one of them
arbitrarily or snap a platform to a nearby road.

## Route checks

Source © [OpenStreetMap contributors](https://www.openstreetmap.org/copyright)
(ODbL). These are observations from individual downloads. Relation versions
alone do not pin the versions of their members.

| Relation | Version | Visits | Pairs | Directed way occurrences | Segments | Break diagnostics | Distinct placed stop nodes |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| [3930279](https://www.openstreetmap.org/relation/3930279) | 12 | 7 | 1 | 26 | 1 | 0 | 7 |
| [5199887](https://www.openstreetmap.org/relation/5199887) | 64 | 28 | 0 | 169 | 1 | 0 | 0 |
| [7190393](https://www.openstreetmap.org/relation/7190393) | 737 | 12 | 9 | 2873 | 8 | 2 | 10 |
| [7190394](https://www.openstreetmap.org/relation/7190394) | 691 | 12 | 9 | 2792 | 5 | 2 | 10 |

Read each OSM API `/api/0.6/relation/{id}/full` response with `osm::xml::read`.
Run `pt::route_stops` and `pt::bundles` on each snapshot separately. Verify
that visits plus pairs plus other members equals the source member count.
Each other member has a directed occurrence or an unresolved diagnostic.
A disconnection marks a boundary and does not consume another member.
The two N831 relations each had one disconnection and one ambiguous way.
Line 86 had platforms only. A full route response need not contain parent
stop areas, so additional local data may change pairing evidence.

Combining by typed object ID after checking version agreement and calling
`bundles` with all four IDs gave 47 segments, including 11 shared runs.
These counts check coverage and illustrate the effect of route selection.
They do not certify every pairing or direction as correct on the ground.

For an offline repeat, save the four responses as `{id}.osm` in a directory
and run the following. The check compares source slots and reports counts
without treating mutable OSM data as a fixed fixture.

```sh
RUSTGIS_PT_ROUTES=/path/to/responses cargo test -p rustgis-data --test pt_routes -- --ignored --nocapture
```
