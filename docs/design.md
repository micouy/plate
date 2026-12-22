# Plate: nothing falls off your plate

A small local app that shows one person the tasks only they can do, grouped by the project
they belong to.

It is a **tracker, not an agent system**. It knows nothing about agents, chats or harnesses. Two kinds of
actor use it, and they are different things, not different names. **Agents** (or scripts) add and manage cards
and projects through the CLI, each under an opaque label it picks (`from: "helper"`). **The person** answers
through the web UI: send back, defer and messages to a project are theirs alone, so the CLI doesn't offer
them.

In the log an agent's actor is its label, the person's is `@person` and the daemon's own is `@plate`. A label
is 1 to 80 characters on one line: letters and digits of any script, spaces and punctuation, with no control,
bidi or zero-width characters, and not starting with `@`. Over HTTP an agent sends it percent-encoded in
`X-Plate-Actor`.

The person's endpoints (send back, defer, messages, images) refuse a request that carries `X-Plate-Actor`, so
an agent that tries one by mistake is told. Nothing stops a local process from calling them without it (any of
them could read the database anyway); the boundary keeps honest agents on their side.

**Whose is what.** A card is changed (edited, cancelled, replied on, its watchers changed) only by whoever
added it or watches it; a project (renamed, archived, unarchived, its watchers changed) only by whoever
created it or watches it. Following is not the card's content, so its watchers change in any state: a
sent-back or cancelled card can still be followed or dropped. Anyone else gets a 403 (CLI: exit 1) naming who can. The exception is withdrawing a
card: any agent may cancel one it didn't add by saying so (`not_mine`, CLI `--not-mine`), so a card whose
agent is gone doesn't stay on the plate. Nobody but the person answers a card. Adding a card to any live
project is open to every agent.

**What text may hold.** Tasks, replies, responses, notes, reasons and messages may hold line breaks and tabs,
but no other control characters, no bidi overrides or isolates (U+202A–202E, U+2066–2069) and no zero-width
characters (U+200B–200D, U+2060, U+FEFF): they could hide or reorder what the person reads. Names, labels and
links are also one line. Such text is refused when it is written (400); the CLI also prints everything without
control characters. The team's tracker (Linear, Jira, GitHub issues) stays the durable record of work.

## Parts

- **Daemon**: a loopback HTTP API on `127.0.0.1:4340` (`$PLATE_PORT`) with an SQLite database at
  `~/.plate/plate.db` (`$PLATE_DB`); a set but empty or invalid variable is refused, never replaced by the
  default. It refuses non-loopback Host/Origin, and no other site may frame the page (`X-Frame-Options: DENY`,
  CSP `frame-ancestors 'none'`). Daemon, CLI and UI are one Rust binary. `plate start` runs it in the
  background (logging to `daemon.log` next to the database) unless it runs already; `plate stop` ends it
  (SIGTERM, like Ctrl-C, shuts it down cleanly, giving open connections two seconds). One daemon per database:
  it holds `plate.db.lock` (its pid and port), and a second one exits with an error that names the port of the
  first. The lock is how the client, `start` and `stop` agree: `stop` stops the daemon of `$PLATE_DB` on
  whatever port it runs, `start` refuses to start a second one on another port, and a command that finds
  nothing on `$PLATE_PORT` says which port the database's daemon runs on. `GET /api/config` names the database
  a daemon serves; with `PLATE_DB` set, the CLI refuses (exit 2) to talk to a daemon on `$PLATE_PORT` that
  serves another one. The database's directory, if Plate creates it, and the database are readable by their
  owner only.
- **CLI** (`plate`): a thin client for the API, used by agents through bash. `--json` for machine output. The
  agent's label comes from `--as` or `$PLATE_ACTOR`, and anything that changes the plate needs it (exit 2
  without); only the commands that change or follow the plate take `--as`, and only those that print take
  `--json`. `plate help COMMAND` shows a command's options. Exit codes: 0 ok, 1 rejected by the daemon, 2 a
  usage mistake, 3 Plate isn't running: no connection, and only then ("Plate isn't running on port 4340: run
  `plate start`"; `PLATE_DEBUG=1` adds why). `events --follow` reconnects while the daemon restarts, and exits
  with 3 if it stays away for 30 seconds. `events --limit` is 1 to 1000 (the newest, default 200) and doesn't
  go with `--follow`. A multi-line task or response stays in its column in `plate` and `plate events`.
- **Web UI**: static files served by the daemon (embedded in release builds): plain JavaScript modules with JSDoc
  types, no build step and no dependencies. The page's state is one object; rendering only draws it.
- **Event stream**: every change is published on `/api/stream` (see [api.md](api.md#events)).

## Data model

Everything is an **append-only event log**; current state is the replay of it.

```
events(id, ts, actor, entity_type, entity_id, type, data_json)
```

**Project**: `id` (slug), `name`, `watchers`. Nothing else. A project with no open cards can be
archived (`project.archived`): it leaves the plate and takes no new cards,
replies or messages, but nothing is deleted. `plate project show` still lists every card it had and how each
ended, so the log stays a record of decisions. Its id stays taken: adding a project with that id fails and
points at `plate project unarchive` (`project.unarchived`), which brings it back as it was.

**Card** (an item): a task only the person can do.

```
id          short id, e.g. "p-7f3a"
task        what the person needs to do: max 240 characters of plain language
link        optional {label, url}: the one place to act or check
project  required: the project it belongs to
from        opaque label of who asked (default: the creator)
watchers    opaque labels of whoever wants to hear about changes (default: the creator)
state       open | queued | deferred | sent_back | cancelled
deferred_until  while deferred: when it comes back
defer_note  the person's note when they deferred it, until the card is answered
came_back   back on the plate from a defer and not answered since
response    the person's latest answer (max 2000 characters); a send back needs a response, images, or both
thread      the conversation after the task: the person's responses and the replies to them, in order
waiting_since  when it last came onto the plate (created, or back with a reply); while queued, when it joined the queue
```

- The person's only answer is **Send back** (`item.sent_back`, by `@person`), with a response text, images or both;
  the event also carries the card's `task`, so whoever reads the stream knows which card was answered. Whoever
  asked hears it through the event stream (or by reading the card), and decides what it means.
- The asker can **cancel** a card that is no longer needed (`item.cancelled`, optional reason).
- A card is a conversation. After a send back, whoever asked can **reply** (`item.replied`, max 240
  characters; only whoever added the card or watches it): the same card comes back onto the plate (or into the
  queue, like a new card), showing the message the person answered and their response above the reply as the
  conversation happened: earlier messages as the card showed them (a little dimmer), each response as the box
  it was typed in (tinted), the newest message last. A card that gets no reply stays closed. A long
  conversation folds to what the newest message needs: the first ask (what it is all about), "N earlier", and
  the message right before the newest (what it answers). `⌃u` (or a click on "N earlier") unfolds the rest in
  place, keeping the response box where it was on the screen, so the earlier messages open upwards; `⌃u` again
  reads further up a screen at a time, and once the start shows, folds it back at the response box. Typing
  brings you back to the box at any point.
- The person can also **defer** an open card (`item.deferred`, with `deferred_until`, always later than now,
  and an optional `note`): it leaves the plate and the daemon brings it back then by itself
  (`item.resurfaced`, by `@plate`, carrying `was: "deferred"`, the `deferred_until` and the `note` again for
  its agent), so nobody has to remember it. A deferred card isn't on the page, so it can't be deferred again;
  "now" or a past time is refused. In the UI the response ends with the command: `remind me fri 14:00`,
  `remind in 2h`, `defer until 5 dec` (the words: `defer`, `remind` or `remind me`, then optionally
  for/in/until/at/on); the text before it is the note. The times read one way only (see `src/when.rs`):
  durations, a number and a unit with or without a space (`2h`, `2 hours`, `45 min`, `1.5h`, `1h30m`, `3
  days`, `one hour`: one to nine also as words), or a day and/or a time (`tomorrow`, `fri`, `5 dec`,
  `2026-12-05`, `14:00`, `9am`); a day alone means 9:00, a time alone the next one, and numeric dates such as
  `12/05` are refused. While you type, the daemon reads the draft (`POST /api/defer-command`): the command
  lights up in the box in the waiting label's orange, with an alarm clock on its corner, and the button turns
  from "Send back" into "Defer to Fri 14:00" (its width and words animate), so `↵` never does something you
  didn't see. Before that, the page finds the command being typed at the end of the draft by itself, with the
  words the daemon reads (`GET /api/config` carries them, so the page and `src/when.rs` never disagree), in
  one of two states. While what you typed starts a whole command (from its whole first word: "remind", "remind
  me", "defer"), it is suggesting: the text glimmers, the default that would finish it ("…ind me in 30 min")
  unfolds faintly after the caret with a `tab` key on its corner, and `Tab` types it in. Once you write the
  time yourself ("remind me in 5", "… 5 mi"), it is typing: it only glimmers, until the time reads and the
  alarm clock shows. The highlight is one flat orange background, a little wider than the words, that fades in
  and out; the glimmer runs through the letters you typed (the box's text is drawn by a mirror behind it
  meanwhile), and a suggestion widens from left to right. An edit that keeps the command valid (`min` to
  `mins`) keeps it shown while the daemon reads it. Typing anything else, or moving the caret away from the
  end, drops it. A deferred card doesn't count toward the 7 open cards; when it comes due on a full plate it
  waits in the daemon for a slot (see the queue below). Back on the plate it counts as new: its wait starts
  again, and it chimes like a new card. It goes to the front of its project, since the person asked for it
  now, with the note they left above its task (an alarm clock and the note, in the waiting label's orange),
  until it is answered. Its asker can still edit or cancel it; `plate` lists the deferred cards for agents.
  The page shows them only as a quiet note beside the project's name: "1 deferred · back tomorrow 09:00".
- A cancelled card never opens again. Closed cards never show in the UI.
- At most 7 cards are open at once. An eighth card, or a reply that would bring one back, **waits in line**:
  the card is `queued` (`"queued": true` on its `item.created` or `item.replied`), off the plate and out of the
  count, and its agent keeps working. Whenever a slot frees (a send back, a cancel, a defer), the daemon fills it
  at once, by itself (`item.resurfaced`, by `@plate`): first the **due reminders**, deferred cards whose time has
  come, the earliest due first, since the person already took them on; only when no reminder is due the
  **queued cards**, the longest waiting (earliest arrival) first. While any card waits in line, a new one queues
  behind it even if a slot is free. A queued card can be edited or cancelled; the person can't answer it until
  it is on the plate. `plate` lists the queue for agents; the page doesn't show it.

## Web UI

The header has the name, the sound and notification switches (Lucide icons), the keys and the connection: "live"
with a green dot, or "offline, reconnecting…" in the alert color while Plate can't be reached (its hover says to
run `plate start` if it stays). It counts nothing, since the list shows what is open. It says "locked on one card
until you send it back" only while the lock holds the plate. Toasts (what a send back or defer did, errors) show
in the bottom-right corner, beside the list rather than over the next card.

One list of every project (no limit). Each row: the name, how many of its agents listen (see messages), a tiny
line chart of the cards opened and closed so far (both cumulative) over the project's life with the two totals
as bare numbers in the lines' colors ("3 · 1", spelled out on hover), and its open cards as a stack: the
oldest card in front, the deeper ones shown as sheets on the right (not clickable; browse them with `h`/`l`).

The front card is made for a glance: the task (with a small Markdown subset: bullet and numbered lists, code,
bold and italics; anything else stays plain text), a response box, then how long it has waited beside the link
and the "Send back" button. Who asked shows only on hover. A long response scrolls inside its box past about
ten lines (at most 40% of the window or 280px), both while it is typed and once sent, so every turn of the
conversation stays in view.

The wait is the card's attended time (see the lock): how long it has been on the plate (since it was created,
or came back with a reply) while you could see it, so a card that arrived overnight starts quiet in the
morning. It is the same clock the lock counts, so the label gets loud exactly as the lock gets near. It gets
louder on a log scale that reaches full volume at 90 minutes, so the first minutes change it most: from faint
("just now") through the text color to orange, heavier and a little bigger; from 90 minutes on it is an orange
label ("waiting 2h 5m"). It shows nothing else: when the card arrived, or how long its agent has been blocked
overall, doesn't change what you do with it (the CLI shows that wall-clock wait, for agents). It updates each
minute, when the page re-fetches the plate.

A card with others queued behind it shows no count; on the selected one, the `⌃h ⌃l` keycap sits on the corner
where the queued cards peek out.

Projects with open cards come first (the one whose front card has waited longest on top); the rest follow,
most recently active first, as a single line. While the page is open, projects with cards keep their places
(new ones go last), so a send back never moves the one you are in; a reload takes the server's order again.
Updates live through `/api/stream`. Hot reload without a build step: `GET /api/ui?since=HASH` answers as soon
as a web file changes, a stylesheet change is swapped in place, and any other change reloads the page after it
saves what you were doing for the new one: the drafts (responses, messages and pasted images), the selection,
the shown card of each stack, an open message box, unfolded conversations, focus, caret and scroll.

Keyboard, typing first: the selected card's response box always has focus (and shows it), so no plain key is a
shortcut and you can start typing at any time.

`⌃j`/`⌃k` move between projects (also those without cards: their header is selected, and typing starts a
message to them) and `⌃h`/`⌃l` through the selected one's queue, wrapping around at either end (the shown card
slides in from that side and grows or shrinks to its own height; the queued cards behind it take its size);
the focus goes along, and each card keeps its draft.

`↵` sends back (it needs a response; `⇧↵` is a new line), `⌃o` opens the link and `⌃/` shows the keys. On
macOS these replace the text fields' Emacs-style `⌃h`/`⌃k`/`⌃o`.

The keys float as tilted keycaps in the top-right corner of their control on the selected card, so showing
them never resizes anything. Drafts and the caret survive live refreshes. After a send back the focus moves to
the next card in the same stack, else to the next project. The selected card scrolls to the middle of the
screen whenever the selection moves (not on a click).

Messages to a project: the person can also start the conversation. Each project's header shows how many of its
agents follow its events right now, as a radio icon and a number (green above zero; the labels on hover), and
its "Message" button (or `⌃m` for the selected card's project, whose button shows the key) opens a one-line
box under it, as wide as the cards: `↵` sends, `esc` closes, and opening it again goes on at the end of the
draft.

A message goes to everyone working on the project: its watchers (whoever created it, and labels added with
`plate watch`). Adding, replying on or watching a card doesn't subscribe an agent to its project's messages,
and a card doesn't take its project's watchers. The radio count beside a project still counts its card
watchers too (the agents on it).

A message takes no card slot and needs no answer; an agent that needs the person adds or replies on a card.
Sent messages don't stay on the page: a toast says how many agents were listening, or that the next one to
follow the project gets it.

The daemon remembers, per label, the last event its stream was sent, so an agent that starts following again
gets what it missed, and one following for the first time gets the messages to its projects that nobody has
received.

Images: pasting (or dropping) an image into a response box or a message box uploads it at once
(`POST /api/images`) and shows it as a thumbnail under the box, with × to drop it; sending takes it along as
`images` (ids) on the event, and a response's images show in the conversation, each opening full size. The daemon
keeps images in the database by content (`img-` + a hash), PNG, JPEG, GIF or WebP up to 20 MB, and never
changes or deletes them. The CLI saves the images of whatever it prints to `images/` next to the database (readable
by its owner only) and prints the paths (`image_files` in `--json`), so an agent can open them.

The lock: once a card has waited an hour while you could see it, it takes over the plate. The card comes to
the front, its border turns orange, and everything else blurs and can't be clicked; `⌃j`/`⌃k`/`⌃h`/`⌃l` and
messages do nothing (only `⌃o` and `⌃/` work), new cards arrive without a chime or notification, and the
header says "locked on one card until you send it back".

Sending it back or deferring it (or its agent cancelling it) is the only way out, and the next overdue card,
the longest attended first, takes over at once. You can't switch between overdue cards.

It never takes the page while you are busy: not while you type, nor for up to a minute while a response to
another card or a message is half written; a toast says it is coming. It can't be turned off.

The daemon keeps a `presence` table of spans when a Plate page was open, the machine awake and its display on:
the page's stream (`?page`) keeps a span open, the daemon beats every 10 s, and a beat that comes late (the
machine slept, so the daemon did too) starts a new span. A machine can also stay awake in the dark (an agent's
`caffeinate` holds off sleep): a beat while the display is off (on macOS, the main display is asleep) ends the
span, and the first beat with it on starts a new one. Each card on the plate carries `attended_secs`, how much
of the spans falls after it came onto the plate, and the lock counts that; a night asleep, a dark display or a
closed browser doesn't count. The spans sit beside the event log, like `cursors`: they are facts about the
machine, not decisions. Apart from the attended time, the lock lives in the page; the agents don't know about
it.

New cards: when a fetch finds open cards that were not there before (never on the first load), the page plays
a soft synthesized chime and, while the tab is not in front, shows a desktop notification (clicking it brings
that card to the top of its stack). The tab title shows the open count, prefixed with `● N new` for cards that
arrived while you were away, and the favicon carries the count as a badge (red while some are unseen). The
sound and notification switches in the header (a speaker and a bell, crossed out when off) are remembered in
the browser; sound starts after the first click or key press, notifications after the browser's permission
prompt.