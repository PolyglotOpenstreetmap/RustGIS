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

**Open. No code or data is ported before this is filled in.** To be confirmed by Jo:

- that the commits under the names Polyglot, PolyglotOpenstreetmap, polyglot and Jo are their
  own work and contain nothing taken from others
- that the files in the table below may be used under Apache-2.0
- where the name rules in the De Lijn operator profile (`delijn.json`) come from

## Ported files

| Java file | Plugin commit | Rust file | Left out |
| --- | --- | --- | --- |
| none yet | | | |
