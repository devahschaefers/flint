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
