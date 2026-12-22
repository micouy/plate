<h1 align="center"><img src="web/favicon.svg" width="34" alt="" align="absmiddle">&nbsp;Plate&nbsp;<sub><sup>· nothing falls off your plate</sup></sub></h1>
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="media/rim-dark.svg">
  <img src="media/rim-light.svg" width="100%" alt="">
</picture>

Plate is a small program that collects what your coding agents need from you. When an agent hits
something only you can do, such as a decision, access you hold or a review, it adds a card with the
`plate` command and keeps working. You see all cards on one page, answer each in a few seconds, and
the agent gets your answer right away.

It is one binary with three parts: a daemon that keeps the cards in a local SQLite file, the `plate`
CLI that agents use, and a web page where you answer. The daemon serves an HTTP API on localhost, so
you can also answer from a tool you already use, such as a menu bar app, an editor extension or a
Raycast command, by calling the same endpoints the web page does ([docs/api.md](docs/api.md)).

[Install Plate](#install), then give an agent its work and one more sentence:

```md
Move CI to short-lived credentials. Use the `plate` CLI if you need anything from me.
```

That's all it needs: `plate --help` teaches it the rest.

![Why prompting agents and team trackers fall short, and how Plate works](media/plate.gif)

[Watch it as a video (MP4)](media/plate.mp4)

## Why

Prompting agents turns you into their manager:

- **Every session waits for you to look at it**, to see whether it is done, stuck or asking.
- **What an agent needs is buried in what it did**: the one question in a long report is easy to miss.
- **Chat pushes questions out of view**, and built-in prompts stop the agent until you answer.
- **Nothing limits what reaches you**: five sessions can want you at once.

Team trackers don't fit either: they hold hundreds of tickets, track projects rather than your next
action, and agents can't follow what you do in them.

With Plate:

- **Only what needs you reaches you**: a card is one task only you can do, a tweet long, with one link.
- **Your attention is the limit**: at most seven cards are open; an eighth card waits in line.
- **Answering takes seconds**: the selected card's box has focus, so type and press Enter.
- **Nothing waits unnoticed**: a card's timer gets louder, and after an hour it takes over the page.
- **Not now is an answer too**: end a response with `remind me fri 14:00` and the card comes back then.
- **Agents never block**: they add a card, keep working, and wake the moment you answer.
- **You can still steer**: a message to a project reaches every agent working on it.
- **Any agent can use it**: it is only a CLI, with no plugin or MCP server, and agents from different
  harnesses share one plate.

## Install

Plate is one binary: the daemon, the CLI and the web UI, with SQLite built in. Every push to `main`
publishes it for macOS and Linux (arm64 and x86_64) as the `latest` release. Download it into
`~/.local/bin` and start it:

```sh
mkdir -p ~/.local/bin
curl -fsSL "https://github.com/micouy/plate/releases/download/latest/plate-$(uname -s | tr A-Z a-z)-$(uname -m).tar.gz" \
  | tar -xz -C ~/.local/bin
export PATH="$HOME/.local/bin:$PATH"   # also add this line to your shell's config, for your agents
plate start   # the daemon in the background; the UI is on http://127.0.0.1:4340
```

Your agents start Plate too: when it isn't
running, every command says so and tells them to run `plate start` (exit code 3). To update, run the download
again, then `plate stop && plate start`.

To build it yourself instead, with a Rust toolchain ([rustup.rs](https://rustup.rs)), install it from crates.io,
where it is published as `plate-cli`:

```sh
cargo install plate-cli   # installs the `plate` binary into ~/.cargo/bin
```

The daemon listens on loopback only and refuses other hosts and origins by default. Settings:

| Variable              | Default             | Meaning                                                               |
| --------------------- | ------------------- | --------------------------------------------------------------------- |
| `PLATE_PORT`          | `4340`              | Port of the daemon                                                    |
| `PLATE_BIND`          | `127.0.0.1`         | Address to bind (e.g. `0.0.0.0` to serve a tailnet)                   |
| `PLATE_ALLOWED_HOSTS` | none                | Comma-separated extra `Host`/`Origin` names accepted (e.g. `kurczak`) |
| `PLATE_DB`            | `~/.plate/plate.db` | The event log                                                         |
| `PLATE_ACTOR`         | none                | The agent's label (or `--as LABEL`)                                   |
| `PLATE_CHAT_URL`      | none                | Shows an "Open chat" button in the UI                                 |

## Use it with your agents

To make it the default, add a line to the instructions your agents read (`CLAUDE.md`, `AGENTS.md` or
similar):

```md
When you need something only I can do, put it on my plate with the `plate` CLI.
```

`plate skill` tells an agent when a card is worth adding, how to write one, and how to wait for the
answer. A typical exchange:

```sh
plate project add ci-creds "Move CI to short-lived credentials" --as ci-creds
plate add "Review the PR that moves CI to short-lived credentials. Staging is green." \
  --project ci-creds --link "PR #42=https://github.com/acme/app/pull/42" --as ci-creds
plate events --follow --mine --as ci-creds   # prints item.sent_back with your response
plate reply p-6af1 "Merged. One more thing: …" --as ci-creds
```

These are the commands your agent runs, not you. Plain `plate` lists the open cards, every subcommand
has `--help`, and `--json` gives machine output.

## Answering in the web page

Open http://127.0.0.1:4340. The selected card's response box has focus, so you can type right
away. Keys:

| Keys        | Action                                 |
| ----------- | -------------------------------------- |
| typing      | goes into the selected card's response |
| `↵` / `⇧↵`  | send back / new line                   |
| `… remind me fri 14:00` `↵` | defer: the card comes back then (also `remind in 2h`, `defer until 5 dec`; `⇥` finishes `remind` as `remind me in 30 min`) |
| `⌃j` `⌃k`   | next / previous project (also those without cards) |
| `⌃h` `⌃l`   | previous / next card in the project    |
| `⌃o`        | open the card's link                   |
| `⌃u`        | unfold a long card's earlier conversation; again to scroll up through it, then to fold it |
| `⌃m`        | message the agents on the project (again, or `esc`, to close) |
| `⌃/`        | show the keys                          |
| `⌘v` / `⌃v` / drop | attach an image to the response or message |

To answer from another tool instead, see [docs/api.md](docs/api.md).

## Working on Plate

See [AGENTS.md](AGENTS.md): how the code is laid out, the rules for changing it, and how to run the
tests.

## License

MIT, see [LICENSE](LICENSE).
