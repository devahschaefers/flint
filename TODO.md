# Todo

## 1. Sending UI (recipients, cc/bcc, contacts)
- Recipient fields as editable token chips: typing + comma/enter/blur commits a chip,
  backspace edits/removes, invalid input flagged.
- Contact autocomplete dropdown while typing (seed + collected contacts, ranked), keyboard
  navigable.
- Cc and Bcc rows (collapsed behind "Cc Bcc" affordances like real clients); Bcc kept as
  client-side metadata — never rendered as a visible header on the message.
- Reply composer shows/edit its recipients too (currently invisible until sent).

## 2. HTML support
Interpretation to confirm: full HTML *email rendering* — incoming mail with real HTML bodies
(newsletters, GitHub notifications with styled markup, tables, buttons, images) rendered
sanitized and dark-mode-friendly in the thread view, with mock data upgraded to include
genuine HTML messages. (Compose already produces a text/html part from its Markdown.)

## 3. Real-mail follow-ups (post Gmail sync)
Gmail read sync + action writeback landed (SQLite, PKCE OAuth, backfill + history
delta). Still open, roughly in order:
- Send-later was removed on purpose: reliable scheduling needs a server to hold and send
  the message; a local timer only fires while the app is running.
- Body compression: per-message zstd is in (codec column per row, `storage/bodies.rs`,
  background compactor for pre-v3 rows). Still later: a trained zstd dictionary shared across
  messages measured another ~30% off on real mail (256 KB dict: 10.7% of raw vs 14.5%);
  needs a training step and a `zstd-dict:<id>` codec, which the codec/compactor shape
  already leaves room for.
- HTML rendering: remote images load by default (no "Load images" click), from a disk
  cache filled ahead for mail likely to be opened (`src/images.rs`, `src/prefetch.rs`). Tracking
  pixels are dropped in flint-html (never fetched, counted in `Painted::trackers`;
  `src/trackers.rs`): on the render corpus sample, 3,167 pixels in 2,186 of 3,039 messages.
  Later, maybe: a "block remote images" setting with a per-sender override, and showing the
  tracker count.
- Mail images, soon: make the disk cache smaller. Store images at the size they are shown
  (2× for Retina) in a modern format instead of as sent (senders often send them far larger
  than shown; roughly half the bytes), and share one copy of identical images across URLs
  (content hash). A month of image-heavy mail is ~1 GB as sent; with these and the
  likely-to-open policy, estimated 200–400 MB.
- Mail images: pause background prefetch on metered or Low Data Mode connections
  (`NWPathMonitor` isExpensive/isConstrained); tune the open-chance thresholds against real
  open rates (`src/prefetch.rs`); lay out ahead on keyboard selection once the list has
  j/k navigation, and the next/previous conversation while one is open.
- Attachments: parts are skipped entirely; store metadata + on-demand download to disk.
- \Answered flag: Gmail doesn't expose it via labels; derive from own replies in-thread.
- iCloud account support: IMAP adapter + app-specific password auth behind the same
  account interface.
