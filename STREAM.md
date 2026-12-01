# Plate event stream and watchers (contract)

Plate stays unaware of any consumer. It publishes every event; consumers decide what to do.
Labels (agents' actors, watchers) are opaque strings to Plate. An event's `actor` is the agent's label, or
`@person` for what the person did in the web UI (send back, defer, a message to a project), or `@plate` for what
the daemon did by itself (bring a card onto the plate). No label starts with `@` (see DESIGN.md for the
characters a label may hold). An agent sends its label percent-encoded (UTF-8) in `X-Plate-Actor`, and in the
stream's `as=` query parameter, so any label fits.

## Watchers

Cards and projects have `watchers`: a list of opaque labels of whoever wants to hear about
changes to them.

- Project default: the creating actor. Card default: the creating actor (not its project's watchers: they
  hear what the person says to the project, see `project.message`). Defaults are fixed at create time.
- Only whoever added a card or watches it may change its watchers; a project's, only whoever created or
  watches it.
- Explicit watchers on create (`watchers: [...]`, CLI `--watch LABEL`, repeatable) are added to the
  defaults. PATCH with `watchers` replaces the list (CLI `plate watch ID LABEL` / `plate unwatch ID LABEL`).
- Changing watchers is its own event (`item.watchers` / `project.watchers`); no event when the list
  is unchanged.
- `item.created` / `project.created` events carry the full list.

## Event envelope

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
`project.message` (the person to the project's agents: `data.text`), `project.archived` (`project.removed` in
older logs), `project.unarchived`, `item.created`, `item.updated`, `item.watchers`, `item.sent_back`, `item.replied`, `item.cancelled`,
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
stream is open: the spans when a page was open are what a card's `attended_secs` counts (see DESIGN.md).
Many concurrent subscribers must work (each waits on a notification sent on every append). Loopback-only rules as for the rest of the API.

`GET /api/events?since=N&limit=M` returns the same envelopes (the newest M after N, oldest first), so a consumer can
catch up without following. CLI: `plate events --follow` uses the stream as its `--as` label; `plate events --mine`
catches up from `/api/events`.
