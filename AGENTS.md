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
- The UI in `web/` is plain HTML, CSS and JavaScript modules without a build step or dependencies.
  Release builds embed it in the binary, and `src/server.rs` lists each file it serves (a test fails when
  a file in `web/` isn't served). `app.js` fetches the plate, keeps the selection on something that is
  there, renders and moves the selection; the page's state is one object in `state.js`, and `render()`
  only draws it. The other modules each hold one feature: `markup.js` (the cards as markup), `keys.js`,
  `defer.js`, `say.js` (messages to a project), `images.js`, `lock.js`, `alerts.js`, `hot.js`. Every file
  starts with `// @ts-check` and types its functions with JSDoc, so `tsc` (see `jsconfig.json`) checks
  them without compiling anything.
- The web UI shows only what helps you act on a card, and nothing by accident. Every element on the
  page is there by decision: what you need to answer or move on, the signals that tell you what to do
  next, and the plate's intentional decoration. Anything else, however true or easy to show (when a
  card arrived, ids, a second clock), stays off the page; the CLI and the API carry it. Before
  adding something, say what action it makes faster; when in doubt, leave it out, and prefer hover
  for what is only sometimes useful.
- Change [docs/design.md](docs/design.md), [docs/api.md](docs/api.md), [README.md](README.md) and `src/skill.md` together
  with the behavior they describe.
- Never edit a live database by hand; go through the API.
- Every change goes through a pull request: `main` takes no direct or force pushes, and the `test`, `audit` and
  `typecheck` checks (`.github/workflows/test.yml`: the tests, `cargo audit` against the RustSec advisories,
  and the web UI's JSDoc types) must pass.
- `test.yml` runs on pull requests. `release.yml` runs the same checks on every push to `main` and every
  version tag, then builds the binaries and replaces the `latest` release with them. To
  release a version, raise `version` in `Cargo.toml` and push a matching tag (`v0.2.0`): the binaries also go
  to a `v0.2.0` release, and the crate to crates.io as `plate-cli`, through trusted publishing set up in the
  crate's settings there.
- Run the tests (temporary databases, an injected clock, and the real binary for the CLI):

  ```sh
  cargo test
  npx --package typescript@5.9.3 tsc -p jsconfig.json   # the web UI's types
  ```

- A debug build reads `web/` from disk, so `cargo run -- serve` hot-reloads the UI: a stylesheet
  change is swapped in place, and any other change reloads open pages with their drafts and focus
  kept. Rust changes need a rebuild and a restart.
