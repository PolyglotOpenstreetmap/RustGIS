# Phase 10a · PtStop functional specification

Revised from the published behavior in [PT Assistant #125](https://github.com/JOSM/pt_assistant/pull/125), [#155](https://github.com/JOSM/pt_assistant/pull/155) and [#156](https://github.com/JOSM/pt_assistant/pull/156). This is a read-only interpretation of the native OSM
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
| 0 | node 7 | stop_entry_only | vehicle position named Station |
| 1 | way 7 | platform_entry_only | platform named Station, distinct namespace |
| 2 | node 8 | stop | absent from this extract |
| 3 | way 40 | empty | route geometry |
| 4 | node 7 | stop_exit_only | return visit to the same position |
| 5 | way 7 | platform_exit_only | return visit to the same platform |

The first and last visits must stay distinct. Node 8 remains an unresolved
stop occurrence between them. Way 40 cannot be silently removed from the
source sequence. Changing one role affects only that slot. Undo restores
the original interpretation.

## Grouping and provenance

Read direct members left to right. A unique public_transport=platform or
public_transport=stop_position tag identifies a candidate. Otherwise use
the stop or platform role, including the entry and exit variants, even with
an unloaded target. Retain conflicts between the two classifications as
diagnostics. Unknown role suffixes are flagged. An empty role and an absent
role are distinct in the source. Never group a deleted object.

Consume adjacent complementary candidates in either order, once per
occurrence. For loaded targets require one of the following, in priority order.

1. Direct membership in a common live public_transport=stop_area relation.
2. The same nonempty, unambiguous name after trimming outer whitespace.
3. At most 30 metres from the stop node to the platform node or a known
   segment of a platform way. Use a local tangent plane and do not bridge
   missing vertices. A relation platform needs area or name evidence.

If one or both targets are unavailable, preserve the visit by role and
label the pairing provisional. Never cross an intervening route member.
Both target IDs, roles and original slots survive even in platform-first order.
Different access roles on a supported pair yield a mixed-access diagnostic.
The inspector exposes the reason and lets the mapper select either member.

The worked example yields visits [0,1], [2], [4,5] and other member [3].
Changing slot 5 to platform_entry_only keeps the last pair with a warning.
A single platform yields one visit. A geometry-only route has none.
The model keeps unplaced stops. Arrival and departure use exact node identity
on directed route ways. Multiple possible placements remain visible rather
than choosing the closest street. Geometric projection of platform-only stops
and heuristics for legacy tags are separate follow-up work.
