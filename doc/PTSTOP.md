# Phase 10a · PtStop functional specification

Draft for discussion. This is a read-only interpretation of the native OSM
snapshot. The inputs are the [OSM public transport tagging conventions](https://wiki.openstreetmap.org/wiki/Public_transport)
and a mapper-selected relation. No external implementation, timetable,
GTFS identifier, service frequency or real-time observation is an input.

## Question

Which stops does this route visit, in which order, and what direct evidence
supports each visit? A visit belongs to one route occurrence. It can refer
to a vehicle stopping position, a passenger platform, or both. It does not
establish a shared station identity across routes or directions.

## Source and invariants

- Take a signed relation ID. Preserve node, way and relation namespaces,
  including temporary negative IDs. The caller selects the route. Report
  absent, deleted and non-route sources explicitly.
- Walk direct members in stored order. Keep the parent relation, zero-based
  member index, typed target and exact role, including absent versus empty.
  A second visit to the same target is a second occurrence. The index is
  valid only in this snapshot. No guessed identifier survives a reorder.
- Use the existing inspector states for missing, deleted, positionless or
  out-of-range members. A platform way can be present without its geometry
  being complete. Do not recurse into nested relations.
- Distinguish ordinary, entry-only and exit-only access. Interpret the six
  exact roles formed by stop and platform with no suffix, _entry_only or
  _exit_only. Keep malformed or inconsistent evidence inspectable.
- Never alter tags or members, collapse repeated visits by ID or name, or
  infer stop identity from coordinate proximity. Every input member must
  remain traceable, including geometry members outside the stop list.
- Rebuild from the current snapshot after an edit or undo. Compare any
  future incremental implementation with a complete rebuild.

## Worked source sequence

| Slot | Target | Role | Observation |
| --- | --- | --- | --- |
| 0 | node 7 | stop_entry_only | vehicle position |
| 1 | way 7 | platform_entry_only | passenger platform, distinct namespace |
| 2 | node 8 | stop | absent from this extract |
| 3 | way 40 | empty | route geometry |
| 4 | node 7 | stop_exit_only | return visit to the same position |
| 5 | way 7 | platform_exit_only | return visit to the same platform |

The first and last visits must stay distinct. Node 8 remains an unresolved
stop occurrence between them. Way 40 cannot be silently removed from the
source sequence. Changing one role affects only that slot. Undo restores
the original interpretation.

## Provisional interpretation for review

Use an explicit supported role first. Without a role or with an empty role,
accept a unique public_transport=stop_position or public_transport=platform
tag on a live object as weaker evidence. A tag-only candidate stands alone.
A nonempty unknown role never changes meaning based on a tag. Preserve other
members separately for later geometry analysis. In particular, highway=bus_stop
alone cannot tell us whether a node is a vehicle position or a waiting place.

Pair only consecutive explicit stop then platform members with matching
access, distinct typed IDs and no conflicting evidence. Do not cross a
geometry member or group several platforms. Preserve a role referring to a
missing object, but keep the incomplete visit separate. Report duplicate or
contradictory public_transport tags, non-node stop positions, incompatible
access and reuse of the same target on both sides. A mapper can inspect
the roles and tags without the library picking a winner. The proposal does
not require a shared stop_area and does not infer a permanent physical pair.

The example yields visits [0,1], [2], [4,5] and other member [3].
Changing slot 5 to platform_entry_only yields [0,1], [2], [4], [5] and
an access mismatch. A route with only a platform at slot 0 yields [0].
A route with geometry only yields no visits and retains all other slots.
