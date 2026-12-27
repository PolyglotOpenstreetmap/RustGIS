# Phase 10f · Roads a route may use, stops beside them, and paths between them

Written from the OSM wiki pages
[Access](https://wiki.openstreetmap.org/wiki/Key:access),
[Oneway](https://wiki.openstreetmap.org/wiki/Key:oneway) and
[Turn restriction](https://wiki.openstreetmap.org/wiki/Relation:restriction), and from the
documented behaviour of PT Assistant. Nothing here changes data.

## Access

`pt::passage(way, mode)` says for each direction of a way whether a vehicle of a route's mode
may use it: `Yes`, `Limited` or `No` with the reason. `Mode::of_route` reads the mode from
`route=*`.

1. **Kind.** Road modes need a carriageway, or a ferry. Footways, cycleways, paths, pedestrian streets and
   the like need an explicit permission. Rail modes need a track they run on, and trams, light
   rail, metro and trains share some.
2. **Construction.** `highway=construction` and `railway=construction` are refused as such, so
   a check can say so. `construction=minor` on a road that is open changes nothing.
3. **Access.** The most specific key wins. For a bus that is, from general to specific,
   `access`, `vehicle`, `motor_vehicle`, `psv`, `bus`. A key with `:forward` or `:backward`
   beats the same key without. In a list such as `agricultural;psv` the most permissive value
   counts, and naming the mode itself permits it.
4. **Limits.** `private`, `destination`, `delivery`, `customers` and `permit` are `Limited`: an operator
   may well have the permission, so no check complains, but a path avoids them if it can.
5. **Oneway.** `oneway`, or implied by a roundabout, a circular junction or a motorway. Again the
   most specific key wins: `oneway:bus=no` or `oneway:psv=no` opens a oneway, as do
   `busway=opposite_lane` and a `yes` in `bus:backward` or `psv:backward`. Reversible and
   alternating roads are open both ways. People on foot only follow `oneway:foot`.

| Tags | Bus forward | Bus backward |
| --- | --- | --- |
| `highway=residential` | yes | yes |
| `highway=residential` `oneway=yes` | yes | no, oneway |
| the same with `oneway:bus=no` | yes | yes |
| `highway=pedestrian` | no, kind | no, kind |
| `highway=pedestrian` `bus=yes` | yes | yes |
| `highway=service` `access=no` `motor_vehicle=yes` | yes | yes |
| `highway=service` `access=private` | limited | limited |

Conditional access (`*:conditional`), widths, heights and lane tags aren't read. A key given
twice is read as absent.

## Placement

`pt::places(snapshot, route)` finds the ways of the route each visit is at. Every candidate
keeps the member slot, the point on the way, the distance and why it was chosen. The first rule that
finds any way ends the search.

1. The visit's own stop position is a node of the way.
2. A stop position in the same `stop_area` as the platform is a node of the way.
3. Another stop position within 30 m of the platform is a node of the way.
4. The way passes within 100 m of the platform. The nearest is taken, with all others less than 5 m
   further away, since those can't be told apart.

A route that passes a stop twice gives two candidates, one for each member slot. Which visit belongs to
which pass is for the caller to decide from the order. A visit without candidates isn't served by the route.
Ways the mode may not use still count: the route has them, and another check reports them.

`pt::roads_near(snapshot, target, mode, metres)` finds loaded roads the mode may use near a
stop, whether or not the route has them.

## Paths

`pt::path(snapshot, mode, from, to, limits, go)` finds the cheapest way to drive from one point to
another over the loaded roads. The cost is the length, three times as much on limited roads. Oneways and
turn restrictions with a via node are respected, including `except=*` and restrictions for one mode only.
Turning round on the same way isn't proposed.

- A restriction whose via is a way isn't used in the search. If the path found breaks one, its ID is
  returned with the path, so a caller can say so.
- Only loaded data is searched. A path that isn't found may exist outside it.
- The search ends at the length and the number of road pieces given, and says which it was.

The result lists each way with its direction and the first and last node index used. A way used in
part needs a split before it can be a route member.
