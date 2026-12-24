# Phase 10e · Line

A line is what passengers know under one number: a `type=route_master`
relation with its route variants. The design question was which evidence
groups variants when route masters are missing or inconsistent.

**Only direct membership in a live route master groups routes.** Two routes with
the same `ref`, name, operator or stops are not merged, because different
networks reuse numbers. Routes in no route master are listed as unassigned
for a mapper to look at. RustGIS does not guess a line for them.

Variants keep the order and the slots of the route master. A member that is
missing from the copy, deleted or not a `type=route` relation stays in the list
with the reason. A nested route master is not followed.

| Issue | Meaning |
| --- | --- |
| `Repeated` | The route is a member of this master more than once |
| `SharedRoute` | The route also belongs to another route master |
| `ModeDiffers` | `route` differs from the master's `route_master` |
| `RefDiffers` | `ref` differs from the master's |

A tag present on one side only is incomplete, not a contradiction, and gives
no issue. A copy may hold a route without its master: OpenStreetMap downloads
do not always include parent relations, so *unassigned* means unassigned in
this copy.

Call `pt::line(&snapshot, master_id)` for one line, `pt::lines` for all of
them with the unassigned routes, and `pt::masters` for the masters of a route.
