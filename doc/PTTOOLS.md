# Tools for routes and stops

What the tools in **Route tools** of the route editor, **Add stop position**, **Edge selection**, **Double split**, **Split roundabout** and **Customize stop** do. They come from the
public description of the JOSM plugin PT Assistant and are written new; see
[PT-ORIGIN.md](PT-ORIGIN.md). Code: `crates/transit/src/edge.rs`, `line.rs`, `missing.rs`, `piece.rs`, `position.rs`, `roundabout.rs` and `stop.rs`.

Rules for all of them:
- Each is one undo step, all of it or nothing, and changes only the working copy.
- They look at what is loaded. An opposite direction or a route master that is on OpenStreetMap but
  isn't loaded can't be seen, and would be made a second time.
- They refuse a route with members that aren't loaded where these would be needed.
- What they leave out or can't tell is counted in the message.

## Convert to version 2

- Stops first in their order, then the ways. What is a stop is told by its role or its tags. A stop
  position gets the role `stop` and a platform or a `highway=bus_stop` the role `platform`, with
  `_entry_only` and `_exit_only` kept.
- Sets `public_transport:version=2`, and `from` and `to` from the first and the last stop where they
  are missing. A name without an arrow becomes `Bus 7: A => B`, with the word for the vehicle the name
  had and the arrow that most loaded routes have.
- A route with `forward` and `backward` roles has both directions in one relation. It keeps the way out
  and a second relation is made for the way back, in the same route master. Where the directions run
  apart, the ways of each are followed from where they part to where they meet. Ways neither passes,
  and stops without a direction, go in both and are counted.
- A way keeps any other role it has, such as `hail_and_ride`, and these are counted.

## Create the opposite direction

- `from`, `to` and `via` are turned round, and the name with them. Tags about one direction (notes,
  `gtfs:*`, distance, names in other languages) aren't copied.
- For each stop the nearest of the same name within 200 m, on the other side of the route, that the route
  doesn't have. Where the side isn't known, the name decides and the stop is counted. A stop without
  one is left out and counted; the first and the last stop are used for both directions then.
- The ways in reverse. Oneway roads that can't be driven back are left out, so that the checks show a
  gap there.
- A stop the route passes twice is passed twice the other way too.
- Refused when a route with these ends, by its tags or its first and last stop, is loaded already, of the same mode and `ref` and no different
  `network` or `operator`.

## Put the line in a route master

- Routes of one line have the same mode and `ref`, no different `network` or `operator`, and at least one
  of those two the same.
- The loaded route master of the line is used, or one is made with the tags all the routes share.
  Refused when several are loaded.

## Add the stops it passes

- Stops within 20 m of a way of the route, unless another road is nearer. Platforms, stop positions or
  both, as the route has them. A stop tagged for other vehicles only is left out.
- Only on the side where one gets on. The side vehicles drive on is told by the platforms of the route,
  and of the other loaded routes when it has too few. Where the direction isn't known both sides are
  added and counted.
- An object with the name of a stop the route has within 60 m, or one without a name within 20 m, is
  taken for that stop.
- The other half of a stop gets the `_entry_only` or `_exit_only` of the half the route has.
- Those added are chosen in the list. A route may pass a stop without serving it, so they need a look.

Measured on two De Lijn files: with all stops but the first and the last taken out of 90 complete
routes, 98% came back (2,960 of 3,026). It also added 229 that weren't in them.

## Add stop position

- Ctrl+Shift+K or the toolbar. A click makes the nearest node of a road or a track a stop position, or adds
  a node there. Other ways are passed over, whatever Snap is set to. The tool stays for the next stop;
  Esc goes back to selecting.
- It gets `public_transport=stop_position` and the vehicle of the route in the route editor, while that is
  open, when that can use the road, else what runs on the road: `bus` or the kind of track. A node that says which
  vehicles stop there keeps that when no route is open. A platform is refused.
- Where a loaded public transport route of a vehicle that stops there starts or ends on that road, the road is
  split there and the route keeps the part it uses. Routes that go on keep both parts, and so do other relations.
- It isn't split where the route still needs the rest: its end stop is on another way or over 60 m along
  the road, or it has another stop over 30 m beyond.
- Nor where it isn't known which part the route uses, because the next way doesn't join it or its end stop
  isn't at any of its ways. PT Assistant splits it then too, and keeps both parts. Here those routes are
  counted.
- It isn't added to the route: it is selected, and the route editor adds what is selected.

## Edge selection

- Ctrl+K or the toolbar. A click selects the whole ways from fork to fork around the place clicked, or up to
  a stop position of the vehicle. Shift or Ctrl adds to the selection. The tool stays; Esc goes back to
  selecting. While an OSM copy is edited, Ctrl+K is this tool and not Command Search, which stays in the title
  bar.
- It takes the roads or tracks for the vehicle of the route in the route editor while that is open, else for what runs on the way
  clicked. A footpath is then no fork for a bus.
- Tracks, private roads, driveways, parking aisles and the like are no forks either, unless one of them is
  clicked. Without this most roads would end at every house.
- A fork can be halfway along a way. The way is selected whole, and the run doesn't go on beyond.
- Oneway roads that nothing can drive through one after the other are not in one run.
- The ways are selected in the order a vehicle passes them, and the route editor adds them in that order. Where
  both directions can be driven, the run goes on from the way selected last when adding, else from the last way
  of the route, else it follows the way clicked. Where part of the run was selected already, the whole run takes
  its place in that order; a run that was selected whole stays as it is.
- Only what is loaded counts, so a road can be selected past a fork that isn't. At most 2,000 are selected:
  a road that would make it more isn't added.

## Double split

- A toolbar button. Click two places on a road, a track or a waterway, then choose what is between them:
  a bridge, a tunnel, a bus bay or only the split. Z drops the first place, and so does Undo; Esc too, and a
  second time goes back to selecting. Nothing changes before the choice, and all of it is one undo step.
- A place is the nearest node, or a new one where there is none. An end of the way needs no split there, and
  between both ends the whole way gets the tags.
- A bridge gets `bridge=yes` and `layer=1`, a tunnel `tunnel=yes` and `layer=-1`. The one replaces the other.
  `bridge=viaduct` and a layer on the right side of the ground stay. A bus bay gets `bus_bay=right`, `left` or
  `both`, as seen along the direction of the way.
- Routes keep all parts, in the order they pass them. Where the ways beside it don't tell the direction, the
  route is counted, for a look. Relations that can't follow a split refuse it.
- Of a closed way the shorter part is the piece. A closed way in a relation is refused.

## Split roundabout

- A toolbar button, or the map's menu, for a selected roundabout or other closed oneway road.
- It is split where the loaded routes enter and leave it, and each route keeps only the parts it drives, in
  order. A route that goes round and out where it came in has all of them. It is one undo step, and the parts
  are selected.
- A route that starts or ends on the roundabout, has a gap there or a neighbouring way that isn't loaded
  keeps all parts there and is counted, for a look.
- Routes that aren't loaded can't be put right: download the roundabout's relations first.
- It is refused in a turn restriction or another relation that isn't a route, and where no route enters it at
  one place and leaves at another.

## Customize stop

- Key U, the map's menu or a toolbar button, for the selected node or platform. Reads old tags such as
  `highway=bus_stop` too, and writes `public_transport`, the vehicles, name, number, lines, network,
  operator and what the stop has. Other tags stay.
- An old tag counts beside a vehicle of another kind: `highway=bus_stop` with `tram=yes` is for buses too, but
  with `coach=yes` for coaches only. A vehicle that is cleared gets `no` only where
  an old tag that stays would have it read as chosen again.
- A platform node for buses gets `highway=bus_stop`. A stop position has to be on a road or a track.

## Transfer details to platform node

- Moves name, numbers, lines, network, operator, zone, `gtfs:*`, shelter, bench, bin, light and vehicles
  from the selected platform way and from the stop position to the platform node. The stop position is
  that of the stop area, or the nearest within 60 m of the same name; when several are as near, none, and they are counted. Refused when a member of
  the stop area that may be the stop position isn't loaded.
- The stop position keeps `public_transport=stop_position` and the vehicles; the way keeps surface,
  `tactile_paving` and `wheelchair`. A value the node has otherwise stays where it is and is counted.
- In public transport routes the node takes their place, once for each visit. In a stop area it is added.
- A stop position that another platform uses too, as on the other side of the road, keeps its details. Routes
  that have it beside that platform keep it, and so do those that don't tell for which platform they stop. Both
  are counted. The node then only gets the vehicles of the routes that now stop there.
