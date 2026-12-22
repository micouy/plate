# Plate API

The daemon serves this HTTP API on `127.0.0.1:$PLATE_PORT` (4340 by default). The CLI and the web
page both use it. It has two halves: requests that read and change cards and projects, and the events every
change publishes, on a stream or for catching up. [design.md](design.md) is the full specification.

## Who is calling

An agent's request says who it is in the `X-Plate-Actor` header: its label, percent-encoded UTF-8.
The endpoints marked `person:` below are the person's, and the web page calls them. They record
`@person` and refuse a request that carries `X-Plate-Actor`. Nothing stops a local process from
calling them without the header; the boundary keeps honest agents on their side.

## Errors

A broken rule is a 400 with a message that says what to fix (the CLI exits 1). Changing a card or
project that isn't yours is a 403, an unknown id is a 404, and acting on a closed card is a 409.

## Your own UI

To answer from your own UI, call the *person* endpoints and follow `GET /api/stream?page` (no `as`):
it sends every change, and while it is open you count as present. The daemon accepts requests only
from loopback, and refuses any with a browser `Origin` other than its own page, so a page served
from another address can't call it; a native app, an extension's backend, a script or a bot can.

## Endpoints

```
GET   /api/plate                       {projects: [...], open, queued, deferred, last_event_id, now}; cards carry attended_secs
POST  /api/items                       {task, project, link?, from?, watchers?}; on a full plate the card is queued
GET   /api/items/:id
PATCH /api/items/:id                   task, link, project, from, watchers (yours or watched; content only while
                                       the card waits for the person, watchers in any state)
POST  /api/items/:id/send-back         person: {response?, images?}: text, images or both
POST  /api/items/:id/reply             {text}
POST  /api/items/:id/cancel            {reason?, not_mine?}
POST  /api/items/:id/defer             person: {when, note?}: off the plate until `when` ("2h", "until fri 14:00")
POST  /api/defer-command               {text} -> {defer: {note, command, when, deferred_until} | null}
GET   /api/projects?archived=1         live projects (or the archived ones) with their cards
POST  /api/projects                    {id, name, watchers?}
GET   /api/projects/:id                archived too, with every card it had
PATCH /api/projects/:id                name, watchers
POST  /api/projects/:id/archive        only once none of its cards is open; nothing is deleted
POST  /api/projects/:id/unarchive
POST  /api/projects/:id/messages       person: {text?, images?}: to the project's watchers
POST  /api/images                      person: raw PNG, JPEG, GIF or WebP bytes -> {image: {id, url}}
GET   /api/images/:id
GET   /api/config                      {chat_url, db, defer}: db is the database this daemon serves; defer holds
                                       the words of a defer command: {keywords, time_words, completions}
GET   /api/events?since=ID&limit=N     the newest N events after ID, oldest first, as the stream's envelopes
GET   /api/stream?since=N&as=LABEL     server-sent events (`page`: the web UI), see Stream below
GET   /api/ui?since=HASH               the web page's own file hashes, for reloading it (not needed by other UIs)
```

## Events

Plate stays unaware of any consumer. It publishes every event; consumers decide what to do.
Labels (agents' actors, watchers) are opaque strings to Plate. An event's `actor` is the agent's label, or
`@person` for what the person did in the web UI (send back, defer, a message to a project), or `@plate` for what
the daemon did by itself (bring a card onto the plate). No label starts with `@` (see [design.md](design.md) for the
characters a label may hold). An agent sends its label percent-encoded (UTF-8) in `X-Plate-Actor`, and in the
stream's `as=` query parameter, so any label fits.

### Watchers

Cards and projects have `watchers`: a list of opaque labels of whoever wants to hear about
changes to them.

- Project default: the creating actor. Card default: the creating actor (not its project's watchers: they
  hear what the person says to the project, see `project.message`). Defaults are fixed at create time.
- Only whoever added a card or watches it may change its watchers; a project's, only whoever created or
  watches it. Watchers change in any card state: a sent-back or cancelled card can still be followed or
  dropped, because following is not the card's content.
- Explicit watchers on create (`watchers: [...]`, CLI `--watch LABEL`, repeatable) are added to the
  defaults. PATCH with `watchers` replaces the list (CLI `plate watch ID LABEL` / `plate unwatch ID LABEL`).
- Changing watchers is its own event (`item.watchers` / `project.watchers`); no event when the list
  is unchanged.
- `item.created` / `project.created` events carry the full list.

### Envelope

Every event in the log is published as:

```json
{"id": 123, "ts": "2026-11-23T13:39:20.123Z", "type": "item.sent_back",
 "entity": "item", "entity_id": "p-1a2b", "actor": "@person", "watchers": ["helper", "ci-creds"],
 "data": {"response": "Merged it, thanks."}}
```

`watchers` says whom the event is for: the entity's watcher list *after* the event; for `item.watchers` and
`project.watchers`, only the labels the change added or removed (nobody else needs to wake for it); for
`project.message`, the project's watchers (not the watchers of its cards). `--mine` keeps the events whose
`watchers` hold your label and whose `actor` isn't you. `data` is what the event changed, as stored
in the log: an `item.sent_back` carries the person's `response` and the card's `task`, an `item.cancelled` its
`reason` (if one was given), an `item.deferred` when the card comes back (`deferred_until`) and maybe a `note` from
the person. An `item.sent_back` or `project.message` may also carry `images`, a list of image ids: fetch each from
`GET /api/images/:id` (the CLI saves them and prints their paths).
For the whole entity, fetch it (`GET /api/items/:id`, `/api/projects/:id`, `/api/plate`).

Event types: `project.created`, `project.updated` (renamed), `project.watchers`,
`project.message` (the person to the project's agents: `data.text`), `project.archived`, `project.unarchived`, `item.created`, `item.updated`, `item.watchers`, `item.sent_back`, `item.replied`, `item.cancelled`,
`item.deferred` (the person took the card off the plate until `data.deferred_until`) and `item.resurfaced` (a card
that waited off the plate is on it now; its actor is `@plate`, the daemon; `data.was` is `deferred`, with the
`deferred_until` and `note` again, or `queued`). An `item.created` or
`item.replied` with `"queued": true` in its data put the card in line because the plate was full.

## Stream

`GET /api/stream?since=<id>` — Server-Sent Events. Also honors the `Last-Event-ID` header (takes
precedence when present). First replays every event with `id > since` (in order), then pushes new
events as they are appended, each as:

```
id: 123
event: plate
data: {...envelope...}

```

A comment line `: ping` every 15 s keeps the connection alive. `since` omitted = only new events.

`as=LABEL` makes it the stream of that label. While it is open, the label counts as listening (the plate
view lists who is listening per project; a closed connection is noticed at the next ping). The daemon
remembers the last event each label's stream was sent, so without `since` or `Last-Event-ID` the stream
resumes after it. A label it has never seen starts from now, after the `project.message` events addressed
to it that no one has been sent yet. Without `as` (the web UI), the stream also sends

```
event: presence
data: {}

```

whenever who is listening changes. `page` (the web UI sends it) counts the person as present while the
stream is open: the spans when a page was open are what a card's `attended_secs` counts (see [design.md](design.md)).
Many concurrent subscribers must work (each waits on a notification sent on every append). Loopback-only rules as for the rest of the API.

`GET /api/events?since=N&limit=M` returns the same envelopes (the newest M after N, oldest first), so a consumer can
catch up without following. CLI: `plate events --follow` uses the stream as its `--as` label; `plate events --mine`
catches up from `/api/events`.
