# Phase 10d · Trip

A trip is one route relation read in member order: its stop visits and the
leg from each visit to the next. It answers the roadmap's design question,
how an ordered traversal represents loops and partial routes without
schedules, with these rules.

- **One relation, one trip.** Nothing is taken from another route, a route
  master, a timetable or matching names. OpenStreetMap records the pattern
  of a service, so a trip has no departure time and says nothing about how
  often it runs.
- **Every visit counts.** A stop served twice makes two visits with their own
  member slots. `Trip::repeated` lists them.
- **A loop is seen, not closed.** When the first and last visit share a stop or
  a platform the shape is `Loop`. Both visits stay, and no leg is added from
  the last back to the first. Equal names or coordinates do not make a loop.
- **A partial route is its own relation.** A short working is a trip of its
  own. A trip is never cut or completed from a longer variant.
- **Gaps stay.** An unplaced, ambiguous or interrupted leg keeps its place
  with the reason. `Trip::complete` needs every leg traced and no issue on any
  member.

Call `rustgis_data::osm::pt::trip(&snapshot, relation_id)`, and derive the trip
again after an edit or an undo.

| Members | Visits | Shape | Legs |
| --- | --- | --- | --- |
| stops A B C, ways AB BC | A B C | Open | 2 traced |
| stops A B C A, ways AB BC CA | A B C A | Loop | 3 traced |
| stops A B C, ways AB, missing, BC | A B C | Open | 2, not all traced |
| stop A | A | Empty | none |
