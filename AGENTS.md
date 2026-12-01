# Working on Plate

This is the guide for anyone changing Plate, people and coding agents alike (`CLAUDE.md` links here).
What Plate is and how to use it is in [README.md](README.md).

- Plate is a Rust crate with one binary:
  - `src/model.rs` holds the rules and the pure reducer over events.
  - `src/when.rs` reads when a deferred card comes back.
  - `src/store.rs` keeps the SQLite log and the tables derived from it.
  - `src/presence.rs` tracks when you were present (a page open, the machine awake and its display
    on), which decides when a long-waiting card takes over the page.
  - `src/server.rs` serves the HTTP API and the event stream.
  - `src/cli.rs` is the CLI, and `src/skill.md` the agent instructions it prints.
- The UI in `web/` is plain HTML, CSS and JavaScript modules without a build step. Release builds
  embed it in the binary.
- The web UI shows only what helps you act on a card, and nothing by accident. Every element on the
  page is there by decision: what you need to answer or move on, the signals that tell you what to do
  next, and the plate's intentional decoration. Anything else, however true or easy to show (when a
  card arrived, ids, a second clock), stays off the page; the CLI and the API carry it. Before
  adding something, say what action it makes faster; when in doubt, leave it out, and prefer hover
  for what is only sometimes useful.
- Change [DESIGN.md](DESIGN.md), [STREAM.md](STREAM.md), [API.md](API.md), [README.md](README.md) and `src/skill.md` together
  with the behavior they describe.
- Never edit a live database by hand; go through the API.
- `.github/workflows/release.yml` runs the tests on every push to `main`, then builds the binaries and
  replaces the `latest` release with them.
- Run the tests (temporary databases, an injected clock, and the real binary for the CLI):

  ```sh
  cargo test
  ```

- A debug build reads `web/` from disk, so `cargo run -- serve` hot-reloads the UI: a stylesheet
  change is swapped in place, and any other change reloads open pages with their drafts and focus
  kept. Rust changes need a rebuild and a restart.
