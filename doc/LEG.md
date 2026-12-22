# Phase 10c · Legs between the stops

A leg connects consecutive visits in one route, including visits that
cannot yet be placed. The index of a leg is its departure visit index.
Read directed bundle steps in original relation slot order. Keep the
way ID, slot, direction and original node-pair index for every edge.
Split the path at every break, even if the endpoints happen to match.

Locate stop positions by node identity. Count a junction once. When a
node occurs repeatedly, match in order only if the visit and path counts
agree. Withhold a leg if either end is unplaced, the order is reversed,
or it would cross a break. Never skip an intermediate platform-only visit.
No implicit wrap at the end of a route.

The selected route view follows the behaviour described in
[PT Assistant #160](https://github.com/JOSM/pt_assistant/pull/160).
Colour each resolved leg by departure visit. Draw each stored way edge
once using the mean RGB of distinct legs using it, including reverse
traversals. Keep other geometry muted and the selected member highlighted.
