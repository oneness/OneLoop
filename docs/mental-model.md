# OneLoop — mental model

OneLoop is a loop around one model. `app` reads a line, `agent::turn` sends it,
tools run, their results go back, and the loop ends when the model asks for
nothing more. When the server says the context is full the turn ends
unanswered: the session rotates at once and the old conversation is summarized
off the turn's path into a dated handoff file — resend the message that
overflowed. The notice names the fresh session and the handoff to come; the
mode line shows the alias and `compacting...` until the summarizer finishes,
then `idle`, and a compaction keeps the model it started under even after
`/model` moves the prompt elsewhere. A terminal with no mode line gets that
outcome as one line at its next prompt. If the summarizer keeps failing, the
handoff asks the REPL for a choice at the next prompt boundary; a summary that
never happens says `handoff failed...`, and the file it writes holds the reason
and the transcript the failure left.

`/goal <goal>` is an experimental rule for when the turn ends: the goal is
stored on the agent, round one is the goal itself, and a reply that does not
say `GOAL MET:` sends its own top recommendation back to itself as work. A
reply asking for a human is answered rather than obeyed — the next round says
the decision is the model's, because review comes after the goal — so only the
goal, a refused provider, a filled context or two stalled rounds end it, and
the goal survives each. `/goal` alone resumes it. Deleting the mechanism
removes one module, one field, one turn outcome and one prefix.
<!-- module: app --><!-- module: agent::turn --><!-- module: agent::compact -->
<!-- module: agent::goal --><!-- fact: agent::goal::CONTINUE --> <!-- fact: agent::goal::PROCEED -->

## The flow

```text
+------------------------------------------------------------------+
| app          read a line: prompt, /command, /goal, or ! shell    |
|              drain handoff notices and model choices each prompt |
+-------------------------------+----------------------------------+
                                |
                                v
+------------------------------------------------------------------+
| agent        assemble spec, session, metrics, models, prompt     |
+-------------------------------+----------------------------------+
                                |
                                v
+------------------------------------------------------------------+
| goal         /goal: turn, read, turn again until GOAL MET:; a    |
| (experimental) claim of being blocked is answered, not obeyed;   |
|              a refused provider, full context or stall ends it.  |
+-------------------------------+----------------------------------+
                                |
                                v
+------------------------------------------------------------------+
| turn         one request; keep answer; ask for tools or end      |
+------+-----------------------+-------------------------------+----+
       |                       |                               |
       | context full          v                               v
       v          +------------------------+   +------------------------+
+------+-------+  | batch -> tools         |   | providers -> models    |
| compact      |  | parallel, but one      |   | transport, config,     |
| rotate now,  |  | file at a time         |   | retry                  |
| summarize in |  +-----------+------------+   +-----------+------------+
| background   |              |                            |
+------+-------+   results go back to turn <----------------+
       |
       | writes handoff; mode line: `<model>: compacting`, then idle or failed
       v
+------------------------------------------------------------------+
| files        sessions/*.jsonl, metrics ledger, *-handoff.md      |
+------------------------------------------------------------------+
```

Session, metrics, and handoff files live under `.oneloop/`; the answer goes to
stdout, the trace to stderr.
<!-- module: agent --><!-- module: agent::session --><!-- module: agent::metrics -->
<!-- module: agent::batch --><!-- module: tools --><!-- module: providers -->
<!-- module: models --><!-- module: output --><!-- module: status -->
<!-- edge: app>agent --><!-- edge: agent>agent::session --><!-- edge: agent>agent::metrics -->
<!-- edge: agent>agent::goal --><!-- edge: agent::goal>agent -->
<!-- edge: agent::turn>agent::batch --><!-- edge: agent::batch>tools -->
<!-- edge: agent::turn>providers --><!-- edge: agent::turn>agent::compact -->
<!-- edge: agent::compact>agent::turn --><!-- edge: agent::compact>agent::metrics -->
<!-- edge: models>models::retry -->

`output` is the one place the answer is printed, and it is the only thing on
stdout. Every markdown table in it is padded to one width per column first, by
`markdown` — in the width the terminal draws, spaces only, so the transcript
keeps the words the model sent.
<!-- module: markdown --><!-- edge: output>markdown -->

An edit that misses ends in `tools::edit`: `steps` asks `matcher` for a place,
then `hint` turns the miss into a correction, using `show` to render the lines
to copy.
<!-- module: tools::edit --><!-- module: tools::edit::steps -->
<!-- module: tools::edit::matcher --><!-- module: tools::edit::hint -->
<!-- module: tools::edit::show --><!-- edge: tools::edit>tools::edit::steps -->
<!-- edge: tools::edit::steps>tools::edit::matcher -->
<!-- edge: tools::edit::steps>tools::edit::hint -->
<!-- edge: tools::edit::hint>tools::edit::matcher -->
<!-- edge: tools::edit::hint>tools::edit::show -->

## Where to start reading

`src/main.rs` → `app.rs` → `agent.rs` → `agent/turn.rs`, then follow the one
arrow your question is about. A handoff question ends in `agent/compact.rs`,
and a goal question in `agent/goal.rs`.
<!-- module: main --><!-- module: app --><!-- module: agent --><!-- module: agent::turn -->
