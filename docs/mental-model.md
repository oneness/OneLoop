# OneLoop — mental model

OneLoop is a loop around one model. `app` reads a line, `agent::turn` sends it,
tools run, their results go back, and the loop ends when the model asks for
nothing more. When the server says the context is full, the turn ends without
answering that message: the session rotates at once so the next prompt is
fresh, and the old conversation is summarized off the turn's path into a dated
handoff file. Resend the message that overflowed. The notice names the fresh
session file and the handoff to come; the mode line says the model's alias and
`compacting...` until the summarizer finishes, then `idle`. A compaction names
the model it started under, so it keeps that name if `/model` moves the prompt
elsewhere — the two are separate pairs, and the line shows both while you keep
working. A plain terminal, which has no mode line, gets that outcome as one
line at its next prompt. If
the summarizer's model keeps failing, the handoff asks the REPL for a choice
and the user picks one at the next prompt boundary. A summary that never
happens at all says `handoff failed...` on the mode line instead, and the file
it still writes holds the reason and the transcript the failure left intact.
<!-- module: app --> <!-- module: agent::turn --> <!-- module: agent::compact -->

## The flow

```text
 input
   |
   v
+------------------------------------------------------------------+
| app          read a line: prompt, /command, or ! shell line        |
|              drain handoff notices and model choices each prompt   |
+-------------------------------+----------------------------------+
                                |
                                v
+------------------------------------------------------------------+
| agent        assemble spec, session, metrics, models, prompt      |
+-------------------------------+----------------------------------+
                                |
                                v
+------------------------------------------------------------------+
| turn         one request; keep answer; ask for tools or end       |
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
| files        sessions/*.jsonl, metrics ledger, *-handoff.md       |
+------------------------------------------------------------------+
```

Session, metrics, and handoff files live under `.oneloop/`; the answer goes to
stdout, the trace to stderr.
<!-- module: agent --> <!-- module: agent::session --> <!-- module: agent::metrics -->
<!-- module: agent::batch --> <!-- module: tools --> <!-- module: providers -->
<!-- module: models --> <!-- module: output --> <!-- module: status -->
<!-- edge: app>agent --> <!-- edge: agent>agent::session --> <!-- edge: agent>agent::metrics -->
<!-- edge: agent::turn>agent::batch --> <!-- edge: agent::batch>tools --> <!-- edge: agent::turn>providers -->
<!-- edge: agent::turn>agent::compact --> <!-- edge: agent::compact>agent::turn -->
<!-- edge: agent::compact>agent::metrics -->
<!-- edge: models>models::retry -->

`output` is the one place the answer is printed, and it is the only thing on
stdout. Every markdown table in it is padded to one width per column first, by
`markdown` — measured in the width the terminal draws rather than in bytes, and
spaces only, so the transcript keeps the words the model sent.
<!-- module: markdown -->
<!-- edge: output>markdown -->

An edit that misses ends in `tools::edit`: `steps` asks `matcher` for a place,
then `hint` turns the miss into a correction, using `show` to render the lines
to copy.
<!-- module: tools::edit --> <!-- module: tools::edit::steps --> <!-- module: tools::edit::matcher -->
<!-- module: tools::edit::hint --> <!-- module: tools::edit::show -->
<!-- edge: tools::edit>tools::edit::steps -->
<!-- edge: tools::edit::steps>tools::edit::matcher --> <!-- edge: tools::edit::steps>tools::edit::hint -->
<!-- edge: tools::edit::hint>tools::edit::matcher --> <!-- edge: tools::edit::hint>tools::edit::show -->

## Where to start reading

`src/main.rs` → `app.rs` → `agent.rs` → `agent/turn.rs`, then follow the one
arrow your question is about. A handoff question ends in `agent/compact.rs`.
<!-- module: main --> <!-- module: app --> <!-- module: agent --> <!-- module: agent::turn -->
