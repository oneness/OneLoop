//! Compaction: a conversation handed off to a file, off the turn's path.
//!
//! The summarizer is a function, not an agent: text in, text out, no tools and
//! no session. When the server says the context is full, the session rotates
//! immediately — the user can go on talking — and the old conversation is
//! summarized in the background into a dated handoff file. Reading that file
//! is the user's choice, not the loop's.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use anyhow::{Context, Result, bail};
use serde_json::json;

use super::Agent;
use super::metrics::{self, Metrics};
use super::turn::SUMMARIZE;
use crate::messages::{Message, UserMessage};
use crate::models::{FallbackRequests, ModelRegistry, RetryMode};
use crate::output;
use crate::prompt;
use crate::providers::ProviderRequest;

/// A payload longer than this is named rather than quoted: a tool result is
/// usually a file the next conversation will never reread, and a call's
/// arguments are the same file by another name.
const QUOTE_BYTES: usize = 2_000;

/// Rounds of chunk-and-summarize before giving up. A summary that does not
/// shrink is a model ignoring its brief, and three attempts is enough to say so.
const MAX_ROUNDS: usize = 3;

/// A conversation as the ledger measures it: how many messages, and roughly
/// what they cost. The two move apart — one message can be a file read — so a
/// handoff records both.
struct Size {
    messages: usize,
    tokens: usize,
}

/// Everything the background summarizer needs, and nothing it must borrow
/// from the live agent. The session has already rotated by the time this
/// exists, so the user can keep talking while it works.
pub(crate) struct HandoffJob {
    messages: Vec<Message>,
    system_prompt_chars: usize,
    session_id: String,
    errors_log: Option<PathBuf>,
    metrics: Metrics,
    models: Arc<ModelRegistry>,
    /// Pinned at overflow: a `/model` while the job runs must not change which
    /// model summarizes the old conversation.
    model: String,
    context_window: Option<u64>,
    history: PathBuf,
    handoff_path: PathBuf,
}

impl Agent {
    /// Ends a full conversation and starts a fresh one, returning the work
    /// the background task still has to do. Nothing here calls a model.
    ///
    /// `None` means there was no file to hand off from — a one-shot keeps no
    /// session, so it simply stops instead of writing a trace nobody asked for.
    pub(crate) fn begin_handoff(&mut self) -> Result<Option<HandoffJob>> {
        if self.session.messages().is_empty() {
            bail!("nothing to hand off: this conversation is empty");
        }
        if self.session.root().is_none() {
            return Ok(None);
        }

        let history = self.session.path().to_path_buf();
        let handoff_path = handoff_path(&history);
        let messages = self.session.messages().to_vec();
        let job = HandoffJob {
            messages,
            system_prompt_chars: self.system_prompt_chars(),
            session_id: self.session.id(),
            errors_log: self.errors_log.clone(),
            metrics: self.metrics.clone(),
            models: Arc::clone(&self.models),
            model: self.models.active().alias.clone(),
            context_window: self.models.active().context_window,
            history,
            handoff_path: handoff_path.clone(),
        };

        // Rotate before saying anything: the next prompt belongs to the new
        // file, and the old one is now fixed for the summarizer to read.
        self.clear_session()?;
        let (line, aside) = handoff_started_notice(self.session.path(), &handoff_path);
        output::step(&line);
        output::note(&aside);

        Ok(Some(job))
    }
}

impl HandoffJob {
    /// The conversation this handoff summarizes, named in a failure notice
    /// because it stays on disk whether or not the summary succeeds.
    pub(crate) fn transcript(&self) -> &Path {
        &self.history
    }

    /// The file this job writes, known before it runs because it is written
    /// either way — a terminal reporting the outcome can name it without
    /// waiting for one.
    pub(crate) fn file(&self) -> &Path {
        &self.handoff_path
    }

    /// The alias the summarizer was asked to use: the model the conversation
    /// belonged to when it rotated. The status line names the job under this,
    /// which is why it is read from the job rather than from the registry —
    /// the prompt may be on another model by the time anyone looks.
    pub(crate) fn model(&self) -> &str {
        &self.model
    }

    /// Summarizes the captured conversation and writes the handoff file.
    ///
    /// A summary that never arrives still writes one: the file is the single
    /// artifact the handoff skill reads, so a failure has to say why and name
    /// the transcript — that is what lets a later session report the failed
    /// compaction and reconstruct from the conversation itself. The error is
    /// returned as well, because the status line reports it where the user is
    /// already looking.
    pub(crate) async fn write(self, fallbacks: &FallbackRequests) -> Result<()> {
        let started = Instant::now();
        let before = Size {
            messages: self.messages.len(),
            tokens: metrics::estimate_tokens(&self.messages, self.system_prompt_chars),
        };
        let mut requests = 0;

        let summary = match self.summarize(&mut requests, fallbacks).await {
            Ok(summary) => summary,
            Err(e) => {
                let reason = format!("{e:#}");
                let body = failed_briefing(&reason, &self.history);
                // The summarizer's error is the one worth returning: a file
                // that also could not be written is already in the ledger.
                let _ = write_handoff(
                    &self.handoff_path,
                    &body,
                    &self.metrics,
                    started,
                    before,
                    requests,
                    Some(&reason),
                );
                return Err(e);
            }
        };

        let body = format!("# Handoff\n\n{}", briefing(&summary, Some(&self.history)));
        write_handoff(
            &self.handoff_path,
            &body,
            &self.metrics,
            started,
            before,
            requests,
            None,
        )
    }

    async fn summarize(
        &self,
        requests: &mut usize,
        fallbacks: &FallbackRequests,
    ) -> Result<String> {
        let budget = chunk_budget(self.context_window);
        let mut text = render(&self.messages);

        for _ in 0..MAX_ROUNDS {
            let parts = chunk(&text, budget);
            if parts.len() <= 1 {
                *requests += 1;
                return self.summarize_one(text.trim(), fallbacks).await;
            }

            let mut summaries = Vec::with_capacity(parts.len());
            for (index, part) in parts.iter().enumerate() {
                let framed = format!("{}{part}", part_frame(index + 1, parts.len()));
                *requests += 1;
                summaries.push(self.summarize_one(&framed, fallbacks).await?);
            }
            text = summaries.join("\n\n");
        }

        bail!(
            "the conversation did not compress into one request after {MAX_ROUNDS} passes; \
             switch to a model with a larger window or start a new conversation"
        )
    }

    /// One request, one summary. Quiet by construction: retries say nothing,
    /// because this runs while the REPL owns stdin. A fallback is still the
    /// user's choice — `fallbacks` lets the REPL put the picker on screen at
    /// the next prompt boundary. The ledger names whatever answered.
    async fn summarize_one(&self, text: &str, fallbacks: &FallbackRequests) -> Result<String> {
        let requested_model = self.model.clone();
        let messages = vec![Message::User(UserMessage {
            content: text.to_string(),
        })];
        let tokens_estimated = metrics::estimate_tokens(&messages, prompt::SUMMARIZER.len());
        let request = ProviderRequest {
            system_prompt: Some(prompt::SUMMARIZER.to_string()),
            session_id: self.session_id.clone(),
            messages,
            tools: Vec::new(),
            errors_log: self.errors_log.clone(),
        };

        let api_start = Instant::now();
        let (used_model, response) = match self
            .models
            .complete_with_retry(
                Some(&self.model),
                request,
                None,
                None,
                RetryMode::Silent,
                Some(fallbacks),
            )
            .await
        {
            Ok(answered) => answered,
            Err(e) => {
                log_api_call(
                    &self.metrics,
                    &self.models,
                    &requested_model,
                    api_start,
                    tokens_estimated,
                    None,
                    false,
                );
                return Err(e);
            }
        };
        log_api_call(
            &self.metrics,
            &self.models,
            &used_model,
            api_start,
            tokens_estimated,
            response.input_tokens,
            true,
        );

        let summary = response.content.trim().to_string();
        if summary.is_empty() {
            bail!("the summarizer returned nothing");
        }
        Ok(summary)
    }
}

/// Puts the handoff beside the transcript and costs the whole operation,
/// success or failure. Split from [`HandoffJob::write`] so the file itself can
/// be tested without a provider to produce the summary. `reason` is what the
/// summary failed with — and when the summary was fine and the write was not,
/// the write error is used instead, because `success:false` with no reason
/// explains nothing.
fn write_handoff(
    path: &Path,
    body: &str,
    metrics: &Metrics,
    started: Instant,
    before: Size,
    requests: usize,
    reason: Option<&str>,
) -> Result<()> {
    let written = fs::write(path, body)
        .with_context(|| format!("failed to write handoff file: {}", path.display()));
    // A write that failed is a failed handoff too, and the ledger line is the
    // only place left to say why: the file it could not write is not there.
    let write_error = written.as_ref().err().map(|e| format!("{e:#}"));
    let logged = reason.or(write_error.as_deref());
    log_compact(metrics, started, before, requests, logged.is_none(), logged);
    written
}

/// One `compact` line: what the background operation cost, the size of the
/// conversation it took away, and — when it failed — why. There is no "after"
/// size: the session had already rotated when this is written, and the handoff
/// is a file rather than a conversation. The requests are `api_call` lines with
/// a `summarize` purpose.
fn log_compact(
    metrics: &Metrics,
    started: Instant,
    before: Size,
    requests: usize,
    success: bool,
    reason: Option<&str>,
) {
    metrics.log(
        "compact",
        json!({
            "duration_ms": started.elapsed().as_millis(),
            "requests": requests,
            "messages_before": before.messages,
            "tokens_before": before.tokens,
            "success": success,
            "reason": reason,
        }),
    );
}

/// One `api_call` line per summarizer request, in the same ledger as turns.
fn log_api_call(
    metrics: &Metrics,
    models: &ModelRegistry,
    model: &str,
    started: Instant,
    tokens_estimated: usize,
    input_tokens: Option<u64>,
    success: bool,
) {
    metrics.log(
        "api_call",
        json!({
            "model": model,
            "model_id": models.get(model)
                .map_or_else(|_| "?".to_string(), |m| m.id.clone()),
            "purpose": SUMMARIZE,
            "duration_ms": started.elapsed().as_millis(),
            "tokens_estimated": tokens_estimated,
            "input_tokens": input_tokens,
            "success": success,
        }),
    );
}

/// The two lines said when a full conversation rotates: what happened to the
/// session the user can keep using, and how to reach the summary once it is
/// done. Completion is reported either way — the status line under comint, one
/// line at the next prompt everywhere else — so the wording promises neither
/// one in particular. Pure so the wording is testable without a terminal.
fn handoff_started_notice(session: &Path, handoff: &Path) -> (String, String) {
    (
        format!(
            "context full — this message was not answered; compacting in the background. \
             Session cleared, new session: {}",
            session.display()
        ),
        format!(
            "we'll notify you when compaction is done; then use the handoff skill to load: {}",
            handoff.display()
        ),
    )
}

/// The handoff beside the transcript it summarizes: `2026-04-20.jsonl`
/// becomes `2026-04-20-handoff.md`, and a rotated one keeps its suffix.
fn handoff_path(session_path: &Path) -> PathBuf {
    let stem = session_path
        .file_stem()
        .and_then(|name| name.to_str())
        .unwrap_or("session");
    session_path.with_file_name(format!("{stem}-handoff.md"))
}

/// What a part of a cut conversation says about itself, above its own text. It
/// arrives as a bare user message — usually opening mid tool result — and the
/// brief asks the model to compress "a conversation", so without this it reads
/// a fragment as the whole thing and answers that the conversation starts
/// mid-sentence instead of summarizing what it was given.
fn part_frame(index: usize, total: usize) -> String {
    format!(
        "[Part {index} of {total} of a longer conversation, in order. Summarize only what \
         is in this part; the other parts are summarized separately and joined.]\n\n"
    )
}

/// Bytes of rendered conversation one summarizer request may carry: half the
/// declared window, because the answer has to fit beside its own input, and a
/// summary that displaces its own tail is no use. A model that declares no
/// window gets a fixed budget rather than an unbounded one.
fn chunk_budget(context_window: Option<u64>) -> usize {
    /// Roughly 16k tokens, at the same three bytes per token the estimate
    /// counts everything else in.
    const WITHOUT_A_WINDOW: usize = 48 * 1024;

    context_window.map_or(WITHOUT_A_WINDOW, |window| {
        window as usize * metrics::BYTES_PER_TOKEN / 2
    })
}

/// The conversation as text, with the bulk left out.
///
/// A tool result is usually a file the next conversation will never reread: what
/// it needs is that the read happened and what came of it, not the bytes. Eliding
/// them here is where most of the compression happens — before any model is
/// called — and it is why most sessions summarize in a single request. The one
/// result that is read rather than merely noted is a failure, which keeps both
/// its ends.
fn render(messages: &[Message]) -> String {
    let mut text = String::new();
    for message in messages {
        match message {
            Message::User(user) => {
                text.push_str(&format!("## User\n\n{}\n\n", user.content.trim()));
            }
            // Prose only: reasoning is how an answer was reached, not what was
            // concluded, and this is read for the conclusion.
            Message::Assistant(assistant) => {
                let content = assistant.content.trim();
                if !content.is_empty() {
                    text.push_str(&format!("## Assistant\n\n{content}\n\n"));
                }
            }
            Message::ToolCall(call) => {
                text.push_str(&format!(
                    "## Tool call: {}\n\n{}\n\n",
                    call.name,
                    quoted(&call.arguments.to_string())
                ));
            }
            Message::ToolResult(result) => {
                let body = if result.content.len() <= QUOTE_BYTES {
                    result.content.trim().to_string()
                } else if result.is_error {
                    // A failure is read for why it failed, and that is usually the
                    // ends: a build or test run whose verdict is the last line.
                    // Dropping both leaves the size of the mistake and no reason.
                    output::truncate_middle(&result.content, QUOTE_BYTES, output::DEFAULT_MAX_LINES)
                } else {
                    format!("[{} bytes, elided]", result.content.len())
                };
                let failed = if result.is_error { " (failed)" } else { "" };
                text.push_str(&format!(
                    "## Tool result: {}{failed}\n\n{body}\n\n",
                    result.tool_name
                ));
            }
        }
    }
    text
}

/// A payload too long to quote, cut and marked. The mark matters: a call's
/// arguments arrive as JSON, and a blob that stops mid-token without saying so
/// reads as a small file rather than as a truncated one.
fn quoted(payload: &str) -> String {
    if payload.len() <= QUOTE_BYTES {
        return payload.to_string();
    }
    format!(
        "{}… [{} bytes, elided]",
        output::truncate_at_char_boundary(payload, QUOTE_BYTES),
        payload.len()
    )
}

/// Pieces no larger than `budget`, cut between lines so no line is split. A
/// message can still straddle the cut — most parts of a long session do — and
/// [`part_frame`] is what tells the model it is reading one. A single line over
/// the budget is passed through rather than dropped: the server is the
/// authority on what fits, and losing it whole is worse.
fn chunk(text: &str, budget: usize) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    for line in text.lines() {
        if !current.is_empty() && current.len() + line.len() + 1 > budget {
            parts.push(std::mem::take(&mut current));
        }
        current.push_str(line);
        current.push('\n');
    }
    if !current.trim().is_empty() {
        parts.push(current);
    }
    parts
}

/// What the handoff opens with: the summary, then — when there is one — where
/// the rest of it is. The pointer is written here rather than by the model, so
/// it cannot be paraphrased into a path that does not resolve.
fn briefing(summary: &str, history: Option<&Path>) -> String {
    let Some(history) = history else {
        return format!(
            "{}\n\n---\nThis conversation was not written to disk, so there is no earlier \
             transcript to reread.",
            summary.trim()
        );
    };
    format!(
        "{}\n\n---\nRead the full earlier transcript if a detail is missing: {}",
        summary.trim(),
        history.display()
    )
}

/// What a handoff that never got a summary opens with. The handoff skill reads
/// the file expecting a summary, so the first line has to deny being one: the
/// reason and the transcript are then what the next session has to work from.
fn failed_briefing(reason: &str, history: &Path) -> String {
    format!(
        "# Handoff — failed\n\n\
         This is not a summary: the conversation could not be summarized.\n\n\
         {reason}\n\n\
         ---\n\
         Nothing was deleted. Read the conversation itself: {}",
        history.display()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::spec::AgentSpec;
    use crate::messages::{AssistantMessage, ToolCall, ToolResultMessage};
    use crate::models::ModelRegistry;
    use serde_json::json;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::Arc;

    fn user(content: &str) -> Message {
        Message::User(UserMessage {
            content: content.to_string(),
        })
    }

    #[test]
    fn a_user_message_and_an_answer_both_survive_the_render() {
        let rendered = render(&[
            user("fix the parser"),
            Message::Assistant(AssistantMessage {
                content: "the lexer drops newlines".to_string(),
                reasoning_content: Some("reasoning trace".to_string()),
            }),
        ]);

        assert!(rendered.contains("## User\n\nfix the parser"));
        assert!(rendered.contains("## Assistant\n\nthe lexer drops newlines"));
        assert!(!rendered.contains("reasoning trace"), "{rendered}");
    }

    /// The elision is the compression: a file the model read once is not state,
    /// and quoting it again would cost the summarizer the window it was sent to
    /// save.
    #[test]
    fn a_long_tool_result_is_named_rather_than_quoted() {
        let body = "x".repeat(QUOTE_BYTES + 1);

        let rendered = render(&[Message::ToolResult(ToolResultMessage {
            tool_call_id: "call-1".to_string(),
            tool_name: "read".to_string(),
            content: body.clone(),
            is_error: false,
        })]);

        assert!(rendered.contains("## Tool result: read"));
        assert!(rendered.contains("bytes, elided"), "{rendered}");
        assert!(!rendered.contains(&body), "the body was quoted anyway");
    }

    /// A failure over the cap is the payload whose text matters most and whose
    /// size is largest: a build or a test run puts the command first and the
    /// verdict last, and both are kept.
    #[test]
    fn a_failed_tool_result_over_the_cap_keeps_the_command_and_the_verdict() {
        let command = "error[E0308]: mismatched types";
        let verdict = "error: could not compile `oneloop`";
        let body = format!("{command}\n{}\n{verdict}", "x".repeat(QUOTE_BYTES));

        let rendered = render(&[Message::ToolResult(ToolResultMessage {
            tool_call_id: "call-1".to_string(),
            tool_name: "bash".to_string(),
            content: body,
            is_error: true,
        })]);

        assert!(rendered.contains(command), "{rendered}");
        assert!(rendered.contains(verdict), "{rendered}");
    }

    /// Only the two ends: the middle of a long failure is the part the next
    /// conversation would never reread, and it does not reach the summarizer.
    #[test]
    fn a_failed_tool_result_over_the_cap_drops_its_middle() {
        let filler = "x".repeat(QUOTE_BYTES);
        let body = format!("error: start\n{filler}\nwarning: end");

        let rendered = render(&[Message::ToolResult(ToolResultMessage {
            tool_call_id: "call-1".to_string(),
            tool_name: "bash".to_string(),
            content: body,
            is_error: true,
        })]);

        assert!(!rendered.contains(&filler), "{rendered}");
        assert!(rendered.contains("bytes elided"), "{rendered}");
    }

    /// A part of a cut conversation says which one it is before its text, or
    /// the summarizer reads a fragment as the whole conversation.
    #[test]
    fn a_cut_conversation_says_which_part_it_is() {
        assert_eq!(
            part_frame(2, 3),
            "[Part 2 of 3 of a longer conversation, in order. Summarize only what is in \
             this part; the other parts are summarized separately and joined.]\n\n"
        );
    }

    #[test]
    fn a_short_tool_result_is_kept_and_a_failure_is_marked() {
        let rendered = render(&[Message::ToolResult(ToolResultMessage {
            tool_call_id: "call-1".to_string(),
            tool_name: "read".to_string(),
            content: "no such file".to_string(),
            is_error: true,
        })]);

        assert!(rendered.contains("## Tool result: read (failed)"));
        assert!(rendered.contains("no such file"));
    }

    #[test]
    fn a_tool_call_is_rendered_with_its_arguments() {
        let rendered = render(&[Message::ToolCall(ToolCall {
            id: "call-1".to_string(),
            name: "read".to_string(),
            arguments: json!({"path": "src/parser.rs"}),
            parse_error: None,
        })]);

        assert!(rendered.contains("## Tool call: read"));
        assert!(rendered.contains("src/parser.rs"));
    }

    /// A call's arguments are JSON, so a cut one is indistinguishable from a
    /// short one unless the cut says so.
    #[test]
    fn a_long_tool_call_is_marked_as_cut() {
        let rendered = render(&[Message::ToolCall(ToolCall {
            id: "call-1".to_string(),
            name: "write".to_string(),
            arguments: json!({"content": "x".repeat(QUOTE_BYTES + 1)}),
            parse_error: None,
        })]);

        assert!(rendered.contains("bytes, elided"), "{rendered}");
    }

    /// The passed-through part is the point: a line over the budget still
    /// reaches the server, which is the only authority on whether it fits.
    #[test]
    fn a_line_over_the_budget_is_passed_through_not_dropped() {
        let long = "x".repeat(100);

        let parts = chunk(&long, 10);

        assert_eq!(parts.len(), 1);
        assert!(parts[0].contains(&long));
    }

    #[test]
    fn a_text_over_the_budget_is_cut_on_line_boundaries() {
        let text = "aaaa\nbbbb\ncccc\n";

        let parts = chunk(text, 10);

        assert_eq!(parts.len(), 2, "{parts:?}");
        assert_eq!(parts[0], "aaaa\nbbbb\n");
        assert_eq!(parts[1], "cccc\n");
    }

    #[test]
    fn a_text_within_the_budget_is_one_part() {
        assert_eq!(chunk("aaaa\nbbbb\n", 1_000), vec!["aaaa\nbbbb\n"]);
    }

    /// The briefing is one message the next agent reads first, so it says what
    /// it is and where the rest lives — no preamble above the summary.
    #[test]
    fn the_briefing_is_the_summary_and_a_pointer() {
        let briefing = briefing(
            "  what we are working on  ",
            Some(Path::new("/p/.oneloop/s.jsonl")),
        );

        assert!(briefing.starts_with("what we are working on\n\n---\n"));
        assert!(briefing.contains("/p/.oneloop/s.jsonl"), "{briefing}");
    }

    /// A one-shot writes no transcript, so there is no file to name — and
    /// naming the path the session would have used would send the next
    /// conversation to the project's own, which is not the one summarized.
    #[test]
    fn a_briefing_with_no_transcript_names_no_file() {
        let briefing = briefing("what we are working on", None);

        assert!(!briefing.contains(".oneloop"), "{briefing}");
    }

    /// The handoff keeps the session's date and rotation suffix, so two
    /// handoffs on the same day cannot overwrite one another.
    #[test]
    fn a_handoff_is_named_after_its_session() {
        assert_eq!(
            handoff_path(Path::new("/p/.oneloop/sessions/2026-04-20-002.jsonl")),
            Path::new("/p/.oneloop/sessions/2026-04-20-002-handoff.md")
        );
    }

    /// The turn that overflowed is not answered, but the REPL is not blocked:
    /// the start notice names the fresh session the user can keep talking in.
    #[test]
    fn a_started_handoff_says_why_the_session_was_cleared_and_where_to_continue() {
        let (line, _) = handoff_started_notice(
            Path::new("/p/.oneloop/sessions/new.jsonl"),
            Path::new("/p/.oneloop/sessions/old-handoff.md"),
        );

        assert!(
            line.contains("compacting in the background")
                && line.contains("Session cleared, new session: /p/.oneloop/sessions/new.jsonl"),
            "{line}"
        );
    }

    /// The handoff does not exist yet when this is printed, so the notice has
    /// to promise the completion message and name the skill that reads it.
    #[test]
    fn a_started_handoff_points_to_the_skill_and_the_file_it_will_load() {
        let (_, aside) = handoff_started_notice(
            Path::new("/p/.oneloop/sessions/new.jsonl"),
            Path::new("/p/.oneloop/sessions/old-handoff.md"),
        );

        assert!(
            aside.contains("notify you when compaction is done")
                && aside.contains("handoff skill")
                && aside.contains("/p/.oneloop/sessions/old-handoff.md"),
            "{aside}"
        );
    }

    /// Half the window, because the answer has to fit beside its own input.
    #[test]
    fn the_budget_is_half_the_declared_window() {
        assert_eq!(chunk_budget(Some(1_000)), 1_500);
    }

    /// A model that declares no window still gets a budget: an unbounded
    /// summarizer request would be a request the server refuses.
    #[test]
    fn a_model_without_a_window_still_gets_a_budget() {
        assert_eq!(chunk_budget(None), 48 * 1024);
    }

    fn project_dir(name: &str) -> PathBuf {
        crate::config::test_dir(name, None)
    }

    fn registry() -> ModelRegistry {
        ModelRegistry::for_test(
            r#"{"default":"main","providers":{"p":{"base_url":"http://u",
                 "api_key_env":"P_KEY","models":{"main":{"id":"main-model"}}}}}"#,
        )
        .unwrap()
    }

    /// The one line in the ledger a test reads: a single event has been logged
    /// by then, so the first file is the whole of it.
    fn ledger(dir: &Path) -> String {
        let entry = fs::read_dir(dir.join(".oneloop").join("metrics"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap();
        fs::read_to_string(entry.path()).unwrap()
    }

    fn size(messages: usize, tokens: usize) -> Size {
        Size { messages, tokens }
    }

    /// A handoff's cost is not the sum of its requests: it also renders the
    /// conversation and rotates the session. The whole span is what tells a
    /// handoff that was slow from one that was long.
    #[test]
    fn a_handoff_records_how_long_the_whole_operation_took() {
        let dir = project_dir("compact-timing");
        let agent =
            Agent::from_spec(AgentSpec::coding(&dir).unwrap(), Arc::new(registry())).unwrap();

        log_compact(
            &agent.metrics,
            Instant::now(),
            size(9, 1_206_482),
            1,
            true,
            None,
        );

        let body = ledger(&dir);
        assert!(
            body.contains(r#""event":"compact""#) && body.contains(r#""duration_ms":"#),
            "{body}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    /// The size of the conversation is the point of the line: what a reader
    /// needs is how much the handoff took out of the window. There is no
    /// "after" size, because the new session starts empty.
    #[test]
    fn a_handoff_records_what_it_took_away() {
        let dir = project_dir("compact-replaced");
        let agent =
            Agent::from_spec(AgentSpec::coding(&dir).unwrap(), Arc::new(registry())).unwrap();

        log_compact(
            &agent.metrics,
            Instant::now(),
            size(9, 1_206_482),
            1,
            true,
            None,
        );

        let body = ledger(&dir);
        assert!(body.contains(r#""messages_before":9"#), "{body}");
        assert!(body.contains(r#""tokens_before":1206482"#), "{body}");
        assert!(!body.contains("messages_after"), "{body}");
        assert!(!body.contains("tokens_after"), "{body}");
        let _ = fs::remove_dir_all(&dir);
    }

    /// Counted, not scraped: the parts a handoff had to carry are what make
    /// one slow, and the ledger has to say so on the same line as the duration.
    #[test]
    fn a_handoff_records_how_many_requests_it_made() {
        let dir = project_dir("compact-requests");
        let agent =
            Agent::from_spec(AgentSpec::coding(&dir).unwrap(), Arc::new(registry())).unwrap();

        log_compact(&agent.metrics, Instant::now(), size(9, 100), 3, true, None);

        let body = ledger(&dir);
        assert!(body.contains(r#""requests":3"#), "{body}");
        let _ = fs::remove_dir_all(&dir);
    }

    /// A handoff rotates away from the conversation it summarizes, so the
    /// next prompt starts in an empty file.
    #[test]
    fn beginning_a_handoff_leaves_a_fresh_session() {
        let dir = project_dir("handoff-rotation");
        let mut agent =
            Agent::from_spec(AgentSpec::coding(&dir).unwrap(), Arc::new(registry())).unwrap();
        agent
            .session
            .push_user("a full conversation".to_string())
            .unwrap();
        let original = agent.session.path().to_path_buf();

        let job = agent.begin_handoff().unwrap().unwrap();

        assert_eq!(job.history, original);
        assert_ne!(agent.session.path(), original);
        assert!(agent.session.messages().is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    /// The summarizer works on the conversation that overflowed, with the
    /// model that was active when it did — a later `/model` must not change
    /// either one.
    #[test]
    fn a_handoff_pins_the_model_and_the_old_transcript() {
        let dir = project_dir("handoff-pinned");
        let mut agent =
            Agent::from_spec(AgentSpec::coding(&dir).unwrap(), Arc::new(registry())).unwrap();
        agent
            .session
            .push_user("a full conversation".to_string())
            .unwrap();
        let model = agent.models.active().alias.clone();
        let history = agent.session.path().to_path_buf();

        let job = agent.begin_handoff().unwrap().unwrap();

        assert_eq!(
            (job.model.as_str(), job.history.as_path()),
            (model.as_str(), history.as_path())
        );
        let _ = fs::remove_dir_all(&dir);
    }

    /// The write is the whole point of a handoff: the summary has to land in
    /// the file beside the transcript, and the ledger has to say it succeeded.
    #[test]
    fn a_handoff_is_written_beside_the_transcript_it_summarizes() {
        let dir = project_dir("handoff-written");
        let agent =
            Agent::from_spec(AgentSpec::coding(&dir).unwrap(), Arc::new(registry())).unwrap();
        let path = handoff_path(agent.session.path());
        let body = "# Handoff\n\nA summary of the conversation.";

        write_handoff(
            &path,
            body,
            &agent.metrics,
            Instant::now(),
            size(9, 100),
            1,
            None,
        )
        .unwrap();

        assert_eq!(fs::read_to_string(&path).unwrap(), body);
        assert!(ledger(&dir).contains(r#""success":true"#));
        let _ = fs::remove_dir_all(&dir);
    }

    /// A summary that never arrives still leaves the file the handoff skill
    /// reads, and the first thing it has to say is that it is not a summary —
    /// otherwise a failed compaction reads as a thin one.
    #[test]
    fn a_failed_handoff_writes_the_reason_and_where_the_conversation_still_is() {
        let dir = project_dir("handoff-failed-write");
        let agent =
            Agent::from_spec(AgentSpec::coding(&dir).unwrap(), Arc::new(registry())).unwrap();
        let path = handoff_path(agent.session.path());
        let history = Path::new("/p/.oneloop/sessions/2026-04-20.jsonl");
        let body = failed_briefing("the summarizer returned nothing", history);

        write_handoff(
            &path,
            &body,
            &agent.metrics,
            Instant::now(),
            size(9, 100),
            1,
            Some("the summarizer returned nothing"),
        )
        .unwrap();

        let written = fs::read_to_string(&path).unwrap();
        assert!(written.starts_with("# Handoff — failed\n"), "{written}");
        assert!(written.contains("This is not a summary"), "{written}");
        assert!(
            written.contains(history.display().to_string().as_str()),
            "{written}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    /// The ledger has to explain a failed handoff on its own: the numbers say
    /// how far it got, and only the reason says why it stopped.
    #[test]
    fn a_failed_handoff_records_its_reason_in_the_ledger() {
        let dir = project_dir("handoff-failed-ledger");
        let agent =
            Agent::from_spec(AgentSpec::coding(&dir).unwrap(), Arc::new(registry())).unwrap();

        log_compact(
            &agent.metrics,
            Instant::now(),
            size(9, 100),
            1,
            false,
            Some("the summarizer returned nothing"),
        );

        let body = ledger(&dir);
        assert!(body.contains(r#""success":false"#), "{body}");
        assert!(body.contains("the summarizer returned nothing"), "{body}");
        let _ = fs::remove_dir_all(&dir);
    }
}
