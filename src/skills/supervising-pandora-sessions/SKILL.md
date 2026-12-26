---
name: supervising-pandora-sessions
description: Use when asked to act as a supervisor, or to implement several GitHub issues or a milestone in parallel with pandora sessions, relaying questions between the user and the agents in tmux. Also when asked to pause, resume or catch up on such work, for example the next day, after a reboot or in a new conversation.
---

# Supervising pandora sessions

You plan, brief, relay and check; the agents in the pandora sessions write the code. The user talks only to you.
The scripts are in this skill's `scripts/`: run them with `bash <this skill's directory>/scripts/NAME.sh`.

**Resuming earlier work? Start at [section 5](#5-pause-and-resume).**

| Step | Command |
|---|---|
| Catch up: journal, sessions, pull requests | `bash scripts/overview.sh STATE_DIR NAME...` |
| Start a session | `pandora start NAME --branch BRANCH` |
| Send a brief or an answer | `bash scripts/tell.sh NAME < file.md` |
| Read status and questions | `bash scripts/status.sh NAME...` |
| Wait for something to happen | `bash scripts/watch.sh STATE_DIR NAME...` (in the background) |
| See the agent's screen | `tmux capture-pane -p -t WINDOW` |
| Pause a session, keeping it | `pandora stop NAME` |
| Wake a paused session | `pandora resume NAME` |
| Delete a finished session | `pandora stop NAME --prune` (ask first) |

`STATE_DIR` is `~/.local/state/pandora-supervisor/REPO-GOAL/` (for example `myapp-v1`). Never a temporary directory: it
has to survive a reboot and the end of this conversation. It holds the watcher's memory and `journal.md`, yours.

## The journal

The work outlives your context: conversations get compacted, closed or continued days later. Whatever only you know is
lost unless it is in `journal.md`. Create it from [journal-template.md](journal-template.md) when you start the sessions.
Update it **in the same turn** as each of these, before you end the turn:

- the user decides something: their words, the date, and which sessions were told;
- you ask the user something, or a question is answered (number questions across all sessions, never reusing a number);
- you review a PR: the commit you reviewed and the verdict, so that later you read only what changed since;
- something has to wait: what for, and what to do when it happens ("#43 merged: tell `search` to merge main").

Rewrite entries that are out of date instead of adding to them. Statuses and diffs don't belong there: they can be read
again. Nor do secrets.

## 1. Group the issues

Read every issue with its comments (`gh issue view N --comments`), and drop those already closed or in an open PR.
Put in one session:

- issues that depend on each other, in dependency order;
- issues that would edit the same files (deploy workflow, policies, the same query), even with no stated dependency.

Everything else gets its own session, up to about four on an 8-core, 32 GB machine: each runs its own Postgres, Redis
and Elasticsearch. Show the user the grouping and the reasons.

## 2. Start the sessions

- Check `pandora doctor` and `pandora list`, and that `$TMUX` is set: windows open in the tmux session you run in.
- Start the first one alone (it may build the image), in the background. Then start the others **one after another**:
  parallel starts race for host ports. A missing forward is fixed with `pandora port add NAME HOST:3000`.
- `pandora start` moves the user to the new window. Go back with `tmux select-window` when done.
- `pandora start` has no model option. Read the model in the window's banner; if it is not the one the user asked for,
  `tmux send-keys -t WINDOW -l '/model sonnet'`, `sleep 1`, `tmux send-keys -t WINDOW Enter`, and check again.
- Pass `--branch` always: the default is the branch checked out on the host.

## 3. Brief each one

Fill in [brief-template.md](brief-template.md) once per session and send it with `tell.sh`. It types into the window, so
look at the screen first: Claude must be at its prompt, with no dialog open and nothing half-typed by the user. Look
again afterwards to confirm the agent started. The template carries the limits (no merging, deploying, GitHub comments or settings).
**They are instructions, not enforcement**: sessions run without permission prompts, with the user's GitHub token. Tell
the user that when you start, and whether a merge to `main` deploys.

## 4. Supervise

Run `watch.sh` in the background; it exits when a session needs you. Handle the event. Then:

- **You asked the user nothing**: start it again with the same `STATE_DIR` and end your turn.
- **You asked the user something**: leave it stopped and end your turn. Start it again after the user replies. The
  sessions keep working meanwhile, and the next run reports what they logged while nobody was watching.

Ask each question once. When the user replies, relay the answers, read every session with `status.sh`, and start the
watcher. If the reply leaves some questions open, list those in one short line, without the explanations again.

- **QUESTION / BLOCKED**: answer it yourself only if the issue, CLAUDE.md, the code or an earlier answer of the user
  settles it, and tell the user you did. Take the rest to the user: batched across sessions, naming the session and
  issue, with the context, the options and a recommendation. Relay the answer as given, and send it to every session it
  affects. Never pass off your own guess as the user's decision. If the user is away, the question stays open: tell the
  agent to carry on with what it doesn't block.
- **PR**: read the diff and the CI result (`gh pr checks`) yourself before reporting it: the agent's summary is a claim.
  Send problems back with `tell.sh`. The user merges; say so if merging deploys or needs a secret set first. Nothing
  reports merges or comments: at each event check both (section 5, step 2), and tell the sessions they affect.
- **No activity**: look at the window. The agent may be waiting on a long command, a dialog or a usage limit.
- **DONE**: check that every issue of the session has its PR, then ask before stopping or pruning. `--prune` destroys
  whatever was not pushed.

## 5. Pause and resume

**Pause** when the user stops for the day or wants the machine back:

1. Tell each session to finish the step it is on, commit, log a status line and end its turn. Finished work is pushed.
   Unfinished work stays in a local commit if its branch has an open PR: the user could merge it. Wait for that; stop
   the watcher.
2. Bring the journal up to date, with the next thing to do for each session.
3. `pandora stop NAME`, one at a time. It has Claude write a handoff, then stops the container. Files, commits and the
   conversation are kept. Never `--prune` here, and never `--force` unless the save hangs.

**Resume**, in the same conversation or a new one:

1. If you don't know `STATE_DIR`, look in `~/.local/state/pandora-supervisor/`. Run `overview.sh`, which only reads.
   Trust it over the journal where they differ, and the journal over your memory. No journal: rebuild it from the
   overview and each session's `~/supervisor/` (`plan.md`, `inbox/`), and tell the user what you could not recover.
2. See what happened meanwhile: PRs merged or closed, new comments by the user on open ones (`gh pr view N --comments`
   and `gh api repos/OWNER/REPO/pulls/N/comments`), new or changed issues, commits on `main` by others. Handle what the
   journal's "Waiting" list says about it.
3. `pandora resume` the sessions that can do something **now**, **one after another** (host ports). Leave the others
   stopped, including those only waiting for a merge: wake them when it happens. The windows open in your tmux session
   and take the focus, as with `start`. Check the model and the ports again: both can change.
4. `resume` continues the old conversation and asks the agent for a summary. Once its screen shows that summary and an
   empty prompt, send a catch-up with `tell.sh`: what was merged, decisions it has not been told, whether to merge
   `origin/main` first, and what to do next. Ask it to compare its working tree with its last status line. After a reboot
   there is no handoff, but the conversation is still there.
5. Review the PRs whose head is not the commit in the journal, as in section 4.
6. Give the user a short summary: what changed, what is ready to merge, and the open questions, each in a line or two
   with your recommendation (they may not remember them). If there are any, the rule in section 4 applies: don't start
   the watcher until they reply. Otherwise start it.

After a long pause, distrust anything that ages: green CI from before other merges (update the branch and run it again),
migration timestamps older than what has been merged since, prices, terms and versions looked up at the time, expired logins.

---

The host checkout may be sparse (`pandora clone`) or behind: read code with `git fetch` and `git show origin/main:PATH`.
The user may type in the windows too. Read the screen before assuming an agent ignored you.
