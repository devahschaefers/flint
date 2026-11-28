# Flint

A native desktop email client for Gmail and iCloud Mail, written in Rust with
[GPUI](https://www.gpui.rs/). Your mail lives in a local SQLite database at
`~/Library/Application Support/flint/mail.db`. Attachments are downloaded only when you
open one (or a message shows one inline), into `~/Library/Caches/flint/attachments`.

- `crates/flint-core`: the mail store, Gmail and IMAP (iCloud) sync, and the outbox
- `crates/flint`: the UI
- `crates/flint-html`: renders HTML mail with Blitz

Only one copy runs at a time, since two outbox workers on one database could send twice.

## Development

```bash
cargo run -p flint --release                     # the app, on your real mailbox (debug builds render mail slowly)
cargo test -p flint-core -p flint-html -p flint  # tests never touch the real mailbox

# Look at the UI on made-up mail instead of yours
python3 crates/flint/dev/seed_demo.py /tmp/flint-demo.db
FLINT_DB=/tmp/flint-demo.db cargo run -p flint

# Debug builds: open a screen at start, and save a frame without screen-recording permission
FLINT_DB=/tmp/flint-demo.db FLINT_OPEN=thread:0 FLINT_SHOT=/tmp/shot.png \
  cargo run -p flint --features screenshots
```

No Xcode needed: Metal shaders compile at runtime.

### IMAP / iCloud without Apple

A local GreenMail server stands in for iCloud (synthetic mail only, any password works):

```bash
docker run -d --rm --name flint-greenmail \
  -e GREENMAIL_OPTS='-Dgreenmail.setup.test.smtp -Dgreenmail.setup.test.imap -Dgreenmail.hostname=0.0.0.0 -Dgreenmail.auth.disabled -Dgreenmail.users.login=email' \
  -p 127.0.0.1:3025:3025 -p 127.0.0.1:3143:3143 greenmail/standalone:2.1.3

# End-to-end test: add account, backfill, flag/archive/trash, drafts, send, reply, deltas
FLINT_IMAP_TEST=127.0.0.1:3143:3025 cargo test -p flint-core imap_live

# Debug builds: "Add iCloud account" talks to the local server instead of Apple
FLINT_DB=/tmp/flint-demo.db FLINT_IMAP_OVERRIDE=127.0.0.1:3143:3025 cargo run -p flint
```
