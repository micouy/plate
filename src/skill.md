# plate skill

**Never read or modify Plate's database (`~/.plate/plate.db`) or its files directly.** Everything
goes through the `plate` CLI, which talks to the daemon at http://127.0.0.1:`$PLATE_PORT`
(default 4340). The daemon keeps an append-only event log and publishes every change live;
direct edits corrupt it.

Plate shows one person **the tasks only they can do**, grouped by project. A card is one such
task. The person answers a card in the web UI, in one way only: **send back**, with a short response.

Who you are is `--as LABEL` or `$PLATE_ACTOR`: a label you pick for yourself (your project or session
name), the same every time, so you hear what happens to your cards. Every command that changes the
plate needs it. In the log, the person's actor is `{"type": "person"}`, the daemon's is `{"type": "daemon"}`, and an agent's is `{"type": "agent", "label": label}`.

Card ids let agents identify individual cards; the person never sees them. Never include an id when
writing to the person. Refer to another card in a card or thread only if the person has brought it
up.

If a command says **Plate isn't running** (exit code 3), run `plate start` and try again.

## When to add a card

Add a card only when the person can act on it right now and nobody else can: a decision that is
theirs, access they hold, someone only they can ask, a review.

Don't add a card for:

- progress or status news, or an FYI: say it in your own session's output, where your person reads
  your work; a card is for what needs them;
- something that isn't ready yet ("review the plan once it's posted"): add it when it is;
- a question you could answer yourself by looking (code, tickets, docs, logs);
- the same need twice: run `plate` first, and `plate edit` the existing card instead.

At most 7 cards are open at once, so the person isn't overwhelmed. On a full plate, `plate add`
still succeeds, but the card waits in line (state `queued`) and comes onto the plate by itself
when there is room (`item.resurfaced`); keep working meanwhile. A reply brings its card back the
same way.

## Writing a card

A card is tweet-sized. The person hasn't seen your work; write so they can act in under a minute:

- **Task** (the `TASK` argument, max 240 characters, plain words): lead with an instruction
  ("Review the PR that moves CI to short-lived credentials."). The rest says what matters: what done
  looks like, the risk, what it unblocks. Longer text is rejected: cut, don't split.
- **Formatting**: Markdown, but only bullet lists (`- `), numbered lists (`1. `), `inline code` and
  fenced code blocks, **bold** and *italics*. Anything else (headings, links, quotes) shows as plain
  text. Formatting counts toward the 240 characters; use it to make the card scannable, for example
  the options as a list, not to fit more in.
- If you need a choice, say the options and your recommendation in the task; the person answers in
  the response when sending the card back.
- **One link** at most (`--link LABEL=URL`, or just the URL): where they act.
- **Project** (`--project ID`, required): the piece of work the card belongs to. Create it
  once with `plate project add ID "NAME"`; a project is only an id and a name.
- **Secrets**: never ask for a password, token or key in the response; it would stay in the log
  for good. Ask the person to put it where you can read it (a secret store, an environment
  variable, a file only you read) and to answer "done".

## Hearing the answer

You watch the cards you add and the projects you create. Watching a project means hearing what the
person says to it (`project.message`); watching a card means hearing what happens to it. Only
whoever added a card or watches it can edit, cancel or reply on it (if a card's agent is gone and
the person asks you to clear it, `plate cancel ID --not-mine`), and only whoever created or
watches a project can rename, archive or unarchive it, or change who watches it. To let another
label hear: `--watch LABEL` (repeatable) when you add, or `plate watch ID LABEL` later; `plate
unwatch ID LABEL` stops it.

Don't poll. Start `plate events --follow --mine --as LABEL` once and keep it running in the
background with your harness's way of watching a long-running command (in Claude Code, the Monitor
tool), so each event wakes you. Don't use a job that exits after the first event: you'd miss the
ones that follow.

- It picks up where your last `--follow` (same label) stopped, so you get what you missed; the first
  time, it starts from now, after any message to your projects nobody has received yet.
- It survives a restart of the daemon. If Plate stays down for 30 seconds it exits with code 3: run
  `plate start`, then follow again.
- While it runs, the person sees you as listening on your projects.
- `--mine` keeps only changes someone else made to the cards and projects you watch.
- To catch up without following, `plate events --mine --as LABEL [--since N]` prints the same
  events; `plate show ID --json` checks one card once.

What to look for:

- `item.sent_back` (`data.response`, and `data.task` to tell which card): the person answered. Read
  the response and act on it. It may come with images (screenshots, sketches): the CLI saves them
  and prints `[image: PATH]` (`image_files` in `--json`). Open them; they are part of the answer.
- `item.deferred` (`data.deferred_until`, maybe `data.note`): the person will answer later. Don't
  ask again or remind them; keep working meanwhile.
- `item.resurfaced`: a card that waited off the plate is on it now. After a defer it carries the
  person's `deferred_until` and `note` again (`data.was` is `deferred`); read the note, it may say
  what they are waiting for. After waiting in line, `data.was` is `queued`.
- `item.cancelled` (`data.reason`, if any): withdrawn.
- `project.message` (`data.text`, maybe with images): the person is telling everyone watching the
  project something: a new instruction, a change of plan, a question. Act on it. It needs no
  answer; if you need the person, add or reply on a card.

If their response needs a follow-up (a question back, a confirmation, the next decision on the same
thing), reply on the same card instead of adding a new one: `plate reply ID "TEXT"` (same
formatting, max 240 characters). The card comes back onto their plate with your reply under their
response, so they see what it refers to, and its `thread` keeps the whole conversation. If nothing
more is needed, don't reply; the card stays closed.

If your card is no longer needed, withdraw it: `plate cancel ID --reason "..."`.

## Commands

    plate                              open cards, by project
    plate add "TASK" --project ID      add a card (--link LABEL=URL, --from, --watch)
    plate show ID [--json]             one card
    plate edit ID …                    change a card still waiting (--task, --link, --project)
    plate reply ID "TEXT"              answer their response; the card comes back
    plate cancel ID [--reason TEXT]    withdraw a card (also while deferred or queued; --not-mine for one
                                       whose agent is gone)
    plate watch ID LABEL / unwatch     who hears about changes
    plate project                      all projects
    plate project add ID "NAME"        create a project
    plate project rename ID "NAME"
    plate project archive ID           once none of its cards is open; nothing is deleted
    plate project list --archived      archived projects; `plate project unarchive ID` brings one back
    plate project show ID              every card it had, and the person's messages to it
    plate events [--since N] [--follow] [--mine]
    plate start                        start Plate when a command says it isn't running
    plate help COMMAND                 every option of a command

Sending back, deferring and messages to a project are the person's, in the web UI. Add `--json` to
any command that prints for machine-readable output. Errors exit non-zero with a message saying
what to fix: 1 rejected, 2 a usage mistake, 3 Plate isn't running.

## Example

    export PLATE_ACTOR=ci-creds
    plate project add ci-creds "Move CI to short-lived credentials"
    plate add "Review the PR that moves CI to short-lived credentials. Tests pass; merging it lets us delete the old secrets." \
          --project ci-creds --link "PR=https://example.com/pr/42"
    plate events --follow --mine       # in the background: wakes you with the answer
