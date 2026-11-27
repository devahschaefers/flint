# Vendored crates

`blitz-dom` is the crates.io release 0.3.0-beta.6 with the changes below, wired in by
`[patch.crates-io]` in the workspace `Cargo.toml`. Each change is marked `[flint]` in the
source. They are bugs any page can hit, not mail-specific behavior, so each should go
upstream to DioxusLabs/blitz; drop the vendored copy once a release has them all.

To refresh: copy the new release from `~/.cargo/registry/src/*/blitz-dom-<version>/`,
re-apply the changes below, and run `cargo test -p flint-html` plus the render corpus
(`crates/flint-html/examples/corpus.rs`) before and after.

## Changes

1. **Anonymous table cells** (`src/layout/table.rs`, `collect_table_cells`). A box inside a
   table that isn't table-internal (`display: block`, `flex`, `grid`, `table`, e.g. the very
   common `td.container { display: block }` in mail templates) was skipped, so it and
   everything in it got no layout at all. It is now laid out as its own anonymous cell,
   in an anonymous row unless its parent is a row (CSS 2.1 §17.2.1), keeping its own sizes
   and margins.
2. **Table height is a minimum** (`src/layout/table.rs`, `build_table_context`). A table's
   `height` was a fixed size, so `height: 100%` against a short containing block (mail sets
   `html, body { height: 100% }`, and the body is first laid out in a 1px viewport) cut the
   table off and everything in it was clipped away. It is now the table's min-height, as
   in CSS 2.1 §17.5.3.
3. **Percentage table heights are ignored** (same place). Inside an auto-height cell a
   percentage height doesn't resolve in browsers; resolving it against the stretched cell
   made every nested `height="100%"` table as tall as its row, stacking into thousands of
   px of empty space.
