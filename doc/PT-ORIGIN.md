# Where the public transport code comes from

RustGIS is Apache-2.0. The JOSM plugin [PT Assistant](https://github.com/JOSM/pt_assistant)
is GPL and has several authors, so its code can't simply be translated. These rules decide
what may be. They apply to this fork. An upstream proposal needs the maintainers' agreement.

## Rules

1. **Code Jo wrote may be ported.** An author can publish their own work under a second
   licence. Before porting a file, run `git blame -w -M -C` on it, leave out lines by anyone
   else and anything moved out of older shared code, and add a row to the table below.
2. **Everything else is written new**, from the wiki, pull request descriptions and what the
   plugin does when used. Whoever writes it doesn't open the Java file.
3. **Nothing else is taken over**: no icons, translations, long texts or test files.

| Plugin package | Lines by Jo | Rule |
| --- | ---: | --- |
| `gtfs`, `osmcache` | 97–99% | 1 |
| `editor`, `network`, `wizard`, `stoparea` | 93–98% | 1 |
| `actions/mendrelation` | 77% | 2, except single files that are Jo's, such as `StopLegConnector` |
| `data`, `routeexplorer`, `gui`, `utils`, `validation` | 54–73% | 2, except single files that are Jo's |
| `actions`, `ptl` | 33–49% | 2, except single files that are Jo's, such as `GpxRouteComparison` |
| `customizepublictransportstop` | 0% | 2 |

Shares are of the lines in `master` at `d7d9d1b8`, measured on 26 December 2026.

## Confirmation

Jo answered these questions with "yes to both" on 27 December 2026:

1. May the code Jo wrote in PT Assistant be used here under Apache-2.0?
2. Did Jo make the name rules in the De Lijn operator profile (`delijn.json`)?

This covers what `git blame` shows as written by Polyglot, PolyglotOpenstreetmap, polyglot or Jo.
It doesn't cover lines by others in the same files; rule 1 still leaves those out.

## Ported files

| Java file | Plugin commit | Rust file | Left out |
| --- | --- | --- | --- |
| `editor/StopsBesideWays` | `6ca640ac` | `crates/transit/src/beside.rs` | `import` lines by darya and Florian Schäfer; drawing of JOSM's connection column |
| `editor/StopsBesideWays`, `editor/StopsBesideWaysTab`: the first and the last stop | `1bc43ac2` | `crates/transit/src/beside.rs`, `crates/ui-egui/src/osmeditor/route.rs` | all Swing and JOSM code; the icons, which are drawn new |
| `editor/WaysAtStops` | `6ca640ac` | `crates/transit/src/beside.rs` | `import` lines by darya, Simon Legner and Florian Schäfer; GPX track and download |
| `editor/UnplacedStopWays` | `6ca640ac` | `crates/transit/src/beside.rs` | `import` lines by darya and Simon Legner |
| `editor/StopsBesideWaysTab`, `editor/EditorButton` | `6ca640ac` | `crates/ui-egui/src/osmeditor/route.rs`: the layout, the order of the buttons and what they do | `import` lines and method headers by darya and Simon Legner; all Swing and JOSM code; the icons, which are drawn new |

What these files call in other packages (`StopWayFinder`, `TrackRoads`, `PtNetwork`, `StopRoles`)
wasn't read or taken over: RustGIS's own placement and roads do that work.
