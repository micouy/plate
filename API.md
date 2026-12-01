# Plate API

The daemon serves this HTTP API on `127.0.0.1:$PLATE_PORT` (4340 by default). The CLI and the web
page both use it.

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
PATCH /api/items/:id                   task, link, project, from, watchers (cards still waiting; yours or watched)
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
GET   /api/config                      {chat_url, db}: the database this daemon serves
GET   /api/events?since=ID&limit=N     the newest N events after ID, oldest first, as the stream's envelopes
GET   /api/stream?since=N&as=LABEL     server-sent events (`page`: the web UI), see STREAM.md
GET   /api/ui?since=HASH               the web page's own file hashes, for reloading it (not needed by other UIs)
```

[DESIGN.md](DESIGN.md) is the full specification, and [STREAM.md](STREAM.md) is the contract of the
event stream and watchers.
