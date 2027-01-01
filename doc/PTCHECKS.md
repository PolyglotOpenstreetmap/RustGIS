# Phase 10g · Checks of public transport routes

The numbers and meanings are those of PT Assistant's published
[list of tests](https://wiki.openstreetmap.org/wiki/JOSM/Plugins/PT_Assistant). The rules are
written new from that page and from [the access, placement and path rules](PTROADS.md).
[PT-PARITY.md](PT-PARITY.md) says which tests there are.

`rustgis_transit::check::check(&snapshot, routes, go)` checks the routes given, or all loaded ones,
and changes nothing.

## Which routes

A `type=route` relation with a public transport mode and `public_transport:version=2`. These
are left out and listed in the report, never passed over in silence:

- **incomplete**: a member isn't loaded, or a way lacks a node or a node its position. A check would call
  what isn't loaded an error.
- **other version**: a public transport route without `public_transport:version=2`.
- **on demand**: `bus=on_demand`, which has no fixed way.
- **not supported**: a ferry, funicular, aerialway or minibus route.
- **too large**: a route that passes its stops more than 16384 times, all of them together, or has more
  places for them on its ways, as when a way comes by the same stop many times. No real one does,
  and comparing them would take the memory and the time of a much larger file.

A route that is too large, or can't be read, is also listed when it could have told how to close a gap in
another route.

## Findings

A finding has the test number, a level, the route (for 14 to 17 the stop area or stop), the member slots it is about, its message and
perhaps a fix. A test gives one finding a route with all its members, except where each has a
fix of its own.

A fix is a recipe, not a list of edits: `Fix::edits` works it out on the snapshot of the moment and
refuses when the members of the route are no longer those that were checked. The edits go through
the editor like any other, in one undo step.

## Travel

`travel::travel` follows the ways in member order and finds the direction of each. The direction of the
first way can depend on a later one. A closed way may be entered and left at any of its
nodes, so a roundabout needs no split. Where the route could run either way nothing is reported.

## Rules so far

| Test | Reported when |
| ---: | --- |
| 1 | The mode may not use the way at all, or not in the direction the route drives. `Limited` access isn't reported |
| 2 | The way is under construction |
| 3 | The route drives against a oneway |
| 5 | A stop or platform role on an object without a stop or platform tag, a platform or stop position without such a role, an unknown role that starts like one, or a node or relation member that is neither |
| 8 | A stop position is on no road or track |
| 9 | A platform node is a node of a road or track |
| 10 | [Placement](PTROADS.md#placement) finds no way of the route at the stop, or only one more than 30 m away while a road the route doesn't have is at less than half that. For the first and the last stop this is 32 |
| 4 | There are gaps and sorting closes all of them |
| 6, 7 | The first or last way has no stop position; it has one that isn't at an end of the way. Optional |
| 11 | A stretch between two stops has a gap that 4, 19, 20 and 33 don't settle, and there is one correction |
| 12 | The same with up to five to choose from |
| 13 | The same without any, or a gap before the first or after the last stop |
| 14, 15 | A stop area has no stop position, or no platform. Tags count before roles; a member that isn't loaded counts by its role. Optional |
| 16 | A stop position or platform is in no loaded stop area. Optional |
| 17 | The loaded public transport routes of the stop positions of a stop area aren't those of its platforms. Not where the routes have only the platforms, or only the stop positions, as many do. Optional |
| 18 | `fixme:relation=order members` |
| 19 | Sorting closes some of the gaps |
| 20 | Sorting doesn't help, and a loaded road the mode may drive that way joins both sides of the gap. With several there is no fix |
| 33 | The same without such a road, and there are fewer gaps without one or two ways next to it. Never the first or last way, nor the only way at a stop |
| 21 | `from` or `to` isn't the name of the first or last stop, in any language, nor contained in it or it in them |
| 22 | The first or last stop is on the route but not on its first or last way. Not beside 21, nor while the ways are unsorted |
| 23 | A stop has a `route_ref`, or one of an operator such as `route_ref:De_Lijn`, and none of them has the route's `ref`. Shown as "Other", not as a warning. A ref too many isn't reported, as the other routes may not be loaded |
| 30 | The ways of a bicycle, foot or horse route (also `mtb`, `hiking` and `walking`) don't all join; the finding names the first way of each further piece. The order of the members doesn't matter, so a way missing from a closed loop isn't found. Ways with a role such as `alternative` or `excursion` are left out. Optional |
| 31 | Two bicycle, foot or horse routes of one kind have the same members |
| 32 | As 10, for the first and the last stop. The fix adds the nearest road, by preference one that joins the route |
| 34 | The route has no gaps and passes stops in another order. A stop counts as passed on every way within 30 m; 20 m back is still in order |
| 35 | An unpaired stop position and an unpaired platform share a stop area or a name and are passed within 50 m of each other |
| 36 | As 34, but more stops would be in order were the ways driven the other way |
| 37 | `route`, `ref` or a `ref:*` differs from the route master's. A letter after the number (43b in 43) doesn't |

## Sorting

Pieces that already join are kept whole and joined to each other; if single ways give fewer gaps, those
are used. At a fork the way that comes next in the present order is taken. Of the order found and
its reverse, the one with the fewest gaps, then the fewest stops out of order, then the fewest ways
against a oneway is proposed, and only when it has fewer gaps than the route has now.

This puts back a way or a block of ways that is out of place. A route shuffled at random that crosses
or repeats itself is often sorted only in part, and test 19 says so.

## Between two stops

A stretch runs from the way of one stop to the way of the next that has one. The corrections are,
in this order:

1. The ways of loaded routes of the same mode that stop at the same stops one after the other and
   have no gap there. The same ways count once; what most routes take comes first.
   A stop where two ways meet can be on the one there and on the other here; then its own way stays.
2. Without those, the shortest [path](PTROADS.md#paths) of at most 10 km from where the route breaks off to where
   it goes on, and else from the one stop to the other.

One is only offered when the route has fewer gaps with it. A path that needs a way split first, or
that breaks a turn restriction, isn't offered.

## Ways and Stops

The Relations panel shows a public transport route as a list or in two columns: the ways as they are
listed, and each stop beside the way it is at. A stop that two ways fit goes to the one that keeps the
stops in order. Red are stops without a way or out of order, and ways before the first or after the
last stop. A stop's number has the colour of the leg that starts there. Stops without a way are after
the one they are listed after; those at the start are above the ways, those at the end below them.

"Add the ways next to the stops" takes for each stop without a way, in this order:

1. The way its stop position is on. At a junction, the one that most other loaded routes at the stop
   have; with several as many, the one nearest the platform, as a guess.
2. The way most other loaded routes of the same mode use there. With several as many, a guess.
3. The nearest road within 30 m the mode may use. A guess when another is at most 5 m further.

It goes beside a way of the route it touches between the stops before and after, else into the gap
there, else where the stop is in the order of the stops. The ways between the stops aren't added.

### The route editor

"Edit route…" in the Relations panel opens the route in a window with the same columns, its roles and
its tags. It stays with that route while other objects are selected on the map. It can also be docked
on the right or below the map. Each change is one undo step; there is no OK or Cancel.

What is selected on the map is added per column: at the start, before the first or after the last
chosen member, or at the end. When only members of the other column are chosen, it goes beside those.
A new platform or bus stop gets the role `platform`, a stop position the role `stop`.

"Sort the ways" and "Sort below" only change the order when fewer gaps are left. Chosen members are
purple on the map; a red bar in the columns marks what is selected on the map.

"First stop" and "Last stop" choose that stop, a stop position together with its platform, and show it
in the middle. When all members are loaded the editor opens at the first stop if no way gets to it or
there are ways before it, else at the last stop if it is so there. It does that once and chooses nothing.

After a click on a member the columns have the keyboard, until something else is clicked:

| Key | Does |
| --- | --- |
| Alt+↑, Alt+↓ | moves the chosen members |
| Alt+Delete, Delete | removes them from the route; the objects stay |
| Alt+End | sorts the ways |
| ↑, ↓, Home, End | chooses another member of the column, in the order shown, with Shift more of them |
| ←, → | goes to the ways or the stops |
| Ctrl+A (Cmd+A on macOS) | chooses the whole column |

## On the command line

`osm.checkRoutes` runs the same checks on an `.osm` file and answers with JSON, for scripts, Python and MCP;
the [user guide](../docs/user-guide/web-data.md#checking-public-transport-routes) shows how. It uses
the numbers above, and members count from 1. It proposes the fixes by name only: making them is
for the editor.

## Not yet

14 to 17 (stop areas), 24 to 26 (GPX), 27 to 29 (GTFS), and 30 (gaps in
bicycle, foot and horse routes).
