//! One line of process state, aimed at the status line rather than the
//! stream. The spinner stays silent in comint; these reports replace it
//! as the busy heartbeat.
//!
//! Three facts, three writers. The *title* is the registry's active alias and
//! is announced from `ModelRegistry` the moment it changes — nowhere else, so
//! it cannot drift from the model requests actually use. The *state* belongs
//! to a turn, so a [`TurnStatus`] guard owns it: `working` while the turn
//! waits on the model, `tooling` while it waits on a batch of tool calls,
//! `idle` with no turn at all. The *work* is what a background handoff is
//! doing, and how it ended: the mode line says `compacting...` beside the
//! model the conversation belonged to, and `handoff failed...` if the summary
//! gave up, so the outcome is on screen without waiting for the user to type.
//! Outside comint there is no mode line at all, and `app` prints one line at
//! the next prompt instead.
//!
//! The title and the work are separate subjects because a handoff outlives the
//! prompt that started it: `/model` moves the title to another model while the
//! summarizer is still running under the old one, and the user can put a
//! prompt to the new model while both are true. A report names both, so the
//! mode line can say `kat: computing, compacting...` or, once the models
//! differ, `kat: computing...  opus: compacting...`. Every report repeats the
//! title, so the mode line keeps naming the model through idle as well as
//! working.
//!
//! [`State`] holds the facts and renders them; the free functions below are
//! the locking, terminal-aware shell around it, which is what keeps the
//! rendering testable without a terminal or a lock.

use std::sync::Mutex;

use base64::{Engine as _, engine::general_purpose::STANDARD};

use crate::output;

/// The sequence number a Program Status Protocol report travels on.
const STATUS_SEQUENCE: u16 = 7501;

/// OSC 7501, the Program Status Protocol: a program reports its own state to
/// the terminal as `key=value` pairs. Emacs does not act on it, but a small
/// filter can lift the state and the model alias into the buffer's mode line.
///
/// The state vocabulary is `idle`/`working`/`tooling`/`done`/`blocked`/`error`;
/// `clear` removes the record. `app` is required on every report because a
/// report replaces its record whole. `title` carries the current model alias —
/// the only place the alias belongs, since `id` addresses a record rather than
/// naming a value. `msg` names the background work a report is about — what a
/// running handoff is doing, or what one failed at — one line, base64 like the
/// title, and it stays absent when there is no background work to name:
/// `working` on its own is the whole truth of a turn.
///
/// `msg_title` and `msg_state` say that work is not the prompt's: the alias it
/// belongs to and the state it is in. Both are omitted when they would only
/// repeat `title` and `state`, which is what a handoff started from the model
/// still at the prompt looks like — so a report stays as short as the facts in
/// it. `msg_state` is a bare word like `state`, not base64: it is protocol
/// vocabulary rather than text.
///
/// What the fields say is this function's to decide; the framing around them,
/// `ESC ] 7501 ;` and the ST terminator, is [`output::osc`]'s.
fn report(state: &str, title: &str, work: Option<&Work<'_>>) -> String {
    let mut body = format!("state={state}:app=oneloop:title={}", STANDARD.encode(title));
    if let Some(work) = work {
        body.push_str(&format!(":msg={}", STANDARD.encode(work.word)));
        if work.model != title {
            body.push_str(&format!(":msg_title={}", STANDARD.encode(work.model)));
        }
        if work.state != state {
            body.push_str(&format!(":msg_state={}", work.state));
        }
    }
    output::osc(STATUS_SEQUENCE, &body)
}

/// Background work a report names beside the prompt's model.
///
/// A report has up to two subjects: the model at the prompt, and the handoff
/// summarizing the conversation that rotated out. They are usually the same
/// model, and then the mode line says one name with both words. They are not
/// the same once `/model` has moved the prompt on, and then the handoff keeps
/// the name it started under — which model is summarizing is a fact about the
/// job, not about what the user is typing at now.
struct Work<'a> {
    model: &'a str,
    state: &'a str,
    word: &'a str,
}

/// What `msg` says while a conversation is being summarized: the word the mode
/// line puts where it would otherwise say `computing...`.
const COMPACTING: &str = "compacting";

/// What `msg` says when a handoff gave up. The state is `error` rather than
/// `working`, so a filter can colour it without reading the words.
const FAILED: &str = "handoff failed";

/// What `state` says while a turn waits on its tool calls instead of on the
/// model: a batch of bash calls is running, and the mode line says so. The
/// word it is shown as belongs to the filter that reads the report.
const TOOLING: &str = "tooling";

/// What the mode line shows: the model it names, whether a turn runs, which
/// handoff is summarizing and under which model, whether one of them failed,
/// and whether some other worker has borrowed the title for the duration of a
/// turn (see [`TurnStatus::named`]).
#[derive(Default)]
struct State {
    title: String,
    busy: bool,
    borrowed_title: Option<String>,
    /// Whether the turn is waiting on its tools rather than on the model. The
    /// wait is the reason this exists: a batch of bash calls can run for
    /// minutes, and the mode line should say what the wait is rather than
    /// calling it computing.
    tooling: bool,
    /// The aliases of the models whose handoffs are in flight, oldest first. A
    /// list rather than a flag, so two overlapping jobs go idle only when the
    /// last one finishes, and each keeps the name it started under even after
    /// the prompt has moved to another model. A turn does not outrank it: the
    /// user can talk to a model while the conversation it replaced is
    /// summarized, and both are worth a word.
    compacting: Vec<String>,
    /// The alias of the handoff that gave up, kept until something newer
    /// happens — the next turn or the next handoff — so it is still on the
    /// line for a user who looks a moment later.
    failed: Option<String>,
}

impl State {
    /// The record for the state as it stands. `borrowed_title` wins because a
    /// borrowed turn is the thing running right now. The state is the turn's —
    /// `working` while it waits on the model, `tooling` while it waits on its
    /// tools, `idle` otherwise — and the background work is the report's
    /// second subject: the newest handoff still running, or one that failed,
    /// which outranks a running one because it is the thing the user has to
    /// act on.
    fn render(&self) -> String {
        let title = self.borrowed_title.as_deref().unwrap_or(&self.title);
        let state = match (self.busy, self.tooling) {
            (false, _) => "idle",
            (true, true) => TOOLING,
            (true, false) => "working",
        };
        let work = match self.failed.as_deref() {
            Some(model) => Some(Work {
                model,
                state: "error",
                word: FAILED,
            }),
            None => self.compacting.last().map(|model| Work {
                model,
                state: "working",
                word: COMPACTING,
            }),
        };
        report(state, title, work.as_ref())
    }

    /// Point the title at `alias`; true when it actually moved. Repeated for
    /// the same alias — every response commits the model that answered — and
    /// returning false lets the caller skip a report it need not send.
    fn set_title(&mut self, alias: &str) -> bool {
        if self.title == alias {
            return false;
        }
        self.title = alias.to_string();
        true
    }

    /// Whether the turn is waiting on its tools; true when that actually
    /// changed, so a batch that said nothing new sends nothing.
    fn set_tooling(&mut self, on: bool) -> bool {
        if self.tooling == on {
            return false;
        }
        self.tooling = on;
        true
    }

    fn begin_turn(&mut self, borrowed: Option<&str>) {
        self.busy = true;
        self.borrowed_title = borrowed.map(str::to_string);
        // The user is back at the prompt, and a turn is newer than the handoff
        // that failed: the failure has had its moment on the line. A turn that
        // starts is waiting on the model, not on a batch of its own.
        self.failed = None;
        self.tooling = false;
    }

    fn end_turn(&mut self) {
        self.busy = false;
        self.borrowed_title = None;
        // A stopped turn is waiting on nothing, whatever it was doing when it
        // stopped: the next turn must not inherit the word.
        self.tooling = false;
    }

    fn begin_compaction(&mut self, alias: &str) {
        self.compacting.push(alias.to_string());
        self.failed = None;
    }

    /// Dropping the newest is enough: nothing here can tell two handoffs apart,
    /// and the newest is the one the line names. Empty is a no-op, so a report
    /// that arrives without its start cannot leave the line working forever.
    fn end_compaction(&mut self) {
        self.compacting.pop();
    }

    /// A handoff that gave up stops being work in flight and becomes the
    /// failure the line reports, under the name it started with. A failure with
    /// no start behind it — a job this process never spawned — is named after
    /// the model at the prompt rather than dropped: a failed summary has to be
    /// visible more than it has to be precisely attributed.
    fn fail_compaction(&mut self) {
        let model = self.compacting.pop().unwrap_or_else(|| self.title.clone());
        self.failed = Some(model);
    }
}

/// One process has one terminal, so one instance; the `Mutex` is for the
/// writers that are not the same task — a turn, a model change, and a handoff
/// running beside them. A poisoned lock means a panic mid-report, and a stale
/// status line is never worth panicking the agent over: every writer takes the
/// lock leniently and gives up quietly instead.
static STATE: Mutex<State> = Mutex::new(State {
    title: String::new(),
    busy: false,
    borrowed_title: None,
    tooling: false,
    compacting: Vec::new(),
    failed: None,
});

/// Send the record. Outside comint no one reads it, and a report would just
/// be stray bytes in a pipe.
fn emit(state: &State) {
    if output::comint() {
        eprint!("{}", state.render());
    }
}

/// Name `alias` on the status line, keeping the current state.
///
/// The registry calls this whenever the active model moves, so the title is
/// never set from anywhere else. Callers that move the active model announce
/// through here rather than by hand, which is what keeps the title from
/// drifting away from the model requests actually use.
pub(crate) fn model_changed(alias: &str) {
    let Ok(mut state) = STATE.lock() else { return };
    if state.set_title(alias) {
        emit(&state);
    }
}

/// Report a background handoff starting under `alias` — the model the
/// conversation belonged to when it rotated. That name stays on the line for
/// as long as the summarizer runs, whatever the prompt moves to.
pub(crate) fn compacting(alias: &str) {
    let Ok(mut state) = STATE.lock() else { return };
    state.begin_compaction(alias);
    emit(&state);
}

/// Report a handoff finishing. The line returns to idle only when the last one
/// is done, and a turn running beside it keeps its own word.
pub(crate) fn idle() {
    let Ok(mut state) = STATE.lock() else { return };
    state.end_compaction();
    emit(&state);
}

/// Report the turn waiting on its tools: a batch of tool calls is running, not
/// the model. Nothing is printed in the buffer for it — the mode line says
/// `tool calling...` for as long as the batch runs, which is where a wait the
/// reader has to sit through belongs. Outside comint there is no mode line, and
/// this is a no-op.
pub(crate) fn tool_calling() {
    let Ok(mut state) = STATE.lock() else { return };
    if state.set_tooling(true) {
        emit(&state);
    }
}

/// Report the batch returned and the turn is computing again. Named for the
/// state it restores: the trace reads as what is happening now.
pub(crate) fn computing() {
    let Ok(mut state) = STATE.lock() else { return };
    if state.set_tooling(false) {
        emit(&state);
    }
}

/// Report a handoff that did not finish. Its file says why and names the
/// transcript, and the ledger has the numbers, but the mode line is the only
/// one of the three the user sees without being told to look.
pub(crate) fn failed() {
    let Ok(mut state) = STATE.lock() else { return };
    state.fail_compaction();
    emit(&state);
}

/// Marks a turn as busy for as long as it lives. A no-op outside comint,
/// where the spinner already shows the state. `Drop` runs on every exit path
/// — return, break, `?`, or unwind — so a turn can never leave the status
/// line working after it has stopped.
pub(crate) struct TurnStatus;

impl TurnStatus {
    /// Begins a model turn, reporting `working`. The title is whatever the
    /// registry last announced; a model turn never names a model of its own.
    pub fn new() -> Self {
        Self::begin(None)
    }

    /// Begins a turn run by something the registry does not model — Claude
    /// Code, reached by shelling out. The borrowed title lasts only as long
    /// as the guard: `Drop` restores the registry's, so a review cannot leave
    /// the mode line naming the wrong model afterwards.
    pub fn named(title: &str) -> Self {
        Self::begin(Some(title))
    }

    fn begin(title: Option<&str>) -> Self {
        if let Ok(mut state) = STATE.lock() {
            state.begin_turn(title);
            emit(&state);
        }
        Self
    }
}

impl Drop for TurnStatus {
    fn drop(&mut self) {
        // Reading the shared title rather than holding one means a fallback
        // mid-turn is named correctly: the idle report can never point at the
        // model that failed. Ending the turn before rendering is what lets a
        // handoff that outlives the turn take the line over in the same
        // report, instead of a stopped turn keeping it on `computing...`.
        let Ok(mut state) = STATE.lock() else { return };
        state.end_turn();
        emit(&state);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The report is a well-formed OSC 7501 sequence: introducer, `state`
    /// first, base64 `title`, and the ST terminator.
    #[test]
    fn report_is_a_well_formed_osc_7501_sequence() {
        let busy = report("working", "kat", None);
        assert_eq!(busy, "\x1b]7501;state=working:app=oneloop:title=a2F0\x1b\\");
        assert!(busy.starts_with("\x1b]7501;"));
        assert!(busy.ends_with("\x1b\\"));
    }

    /// The fields the mode line reads for a second subject: the work's own
    /// word, and — only when they say something the title and state do not —
    /// the model and state it belongs to.
    #[test]
    fn a_report_sends_work_under_its_own_model_and_state() {
        let other = Work {
            model: "opus",
            state: "working",
            word: COMPACTING,
        };
        assert_eq!(
            report("working", "kat", Some(&other)),
            "\x1b]7501;state=working:app=oneloop:title=a2F0:msg=Y29tcGFjdGluZw==\
             :msg_title=b3B1cw==\x1b\\"
        );

        let same_model = Work {
            model: "kat",
            state: "idle",
            word: COMPACTING,
        };
        let body = report("idle", "kat", Some(&same_model));
        assert!(
            body.ends_with(":msg=Y29tcGFjdGluZw==\x1b\\"),
            "neither field repeats the title or the state: {body}"
        );
    }

    /// A title is base64 across its bytes, so a non-ASCII alias survives the
    /// round trip the model aliases in `config.json` require.
    #[test]
    fn a_non_ascii_title_encodes_its_utf8_bytes() {
        assert_eq!(
            STANDARD.encode("ünïcode"),
            STANDARD.encode("ünïcode".as_bytes())
        );
    }

    /// `working` and `idle` differ only in the state, so a filter reads the
    /// state and keeps the same model through both.
    #[test]
    fn a_turn_toggles_the_verb_and_keeps_the_title() {
        let mut state = State::default();
        state.set_title("kat");
        assert!(state.render().contains("state=idle"));
        state.begin_turn(None);
        assert!(state.render().contains("state=working"));
        assert!(state.render().contains(":title=a2F0"));
        state.end_turn();
        assert!(state.render().contains("state=idle"));
    }

    /// A turn waiting on a batch of tool calls is not computing, and the report
    /// says which wait it is: the mode line has one word for the turn.
    #[test]
    fn a_turn_waiting_on_its_tools_says_tooling() {
        let mut state = State::default();
        state.begin_turn(None);
        state.set_tooling(true);
        assert!(state.render().contains("state=tooling"));
        state.set_tooling(false);
        assert!(state.render().contains("state=working"));
    }

    /// Two batches in one turn: only the first changes anything, so the second
    /// sends no report and the mode line is not written twice for one word.
    #[test]
    fn setting_tooling_twice_is_not_a_change() {
        let mut state = State::default();
        assert!(state.set_tooling(true));
        assert!(!state.set_tooling(true));
        assert!(state.set_tooling(false));
        assert!(!state.set_tooling(false));
    }

    /// A turn stopped mid-batch must not hand `tooling` to the turn after it.
    #[test]
    fn a_stopped_turn_forgets_the_batch_it_was_waiting_on() {
        let mut state = State::default();
        state.begin_turn(None);
        state.set_tooling(true);
        state.end_turn();
        state.begin_turn(None);
        assert!(state.render().contains("state=working"));
    }

    /// A handoff summarizing beside a tool batch keeps its own state: the turn
    /// is `tooling`, the summarizer is still `working`, and `msg_state` is what
    /// says so — the mode line shows both words, each in its own state's face.
    #[test]
    fn a_handoff_beside_a_tool_batch_keeps_its_own_state() {
        let mut state = State::default();
        state.set_title("kat");
        state.begin_turn(None);
        state.set_tooling(true);
        state.begin_compaction("kat");

        let line = state.render();

        assert!(line.contains("state=tooling"), "{line}");
        assert!(line.contains(":msg_state=working"), "{line}");
    }

    /// A repeat of the same alias is not a change: the caller gets false and
    /// skips the report, so an unchanged turn stays two writes.
    #[test]
    fn repeating_the_active_alias_is_not_a_change() {
        let mut state = State::default();
        assert!(state.set_title("kat"));
        assert!(!state.set_title("kat"));
        assert!(state.set_title("flash"));
    }

    /// The bug this design fixes: a model change mid-turn (a fallback, or
    /// `/model` at the prompt) must be named by the idle report, not the
    /// model that began the turn.
    #[test]
    fn a_model_change_during_a_turn_is_named_on_idle() {
        let mut state = State::default();
        state.set_title("kat");
        state.begin_turn(None);
        state.set_title("flash");
        assert!(state.render().contains(&STANDARD.encode("flash")));
        state.end_turn();
        assert!(state.render().contains(&STANDARD.encode("flash")));
    }

    /// A borrowed title wins while its turn runs — including over a model
    /// change during it — and the registry's title returns afterwards, so a
    /// review never leaves the mode line naming the wrong model.
    #[test]
    fn a_named_turn_borrows_the_title_and_returns_it() {
        let mut state = State::default();
        state.set_title("kat");
        state.begin_turn(Some("claude"));
        assert!(state.render().contains(&STANDARD.encode("claude")));
        state.end_turn();
        assert!(state.render().contains(&STANDARD.encode("kat")));
        assert!(state.borrowed_title.is_none());
    }

    /// Background work names itself and the model it belongs to: the state
    /// stays `idle` because the model at the prompt is not the one working.
    #[test]
    fn a_handoff_is_named_on_the_mode_line_while_no_turn_runs() {
        let mut state = State::default();
        state.set_title("kat");
        state.begin_compaction("kat");

        let line = state.render();

        assert!(line.contains("state=idle"), "{line}");
        assert!(line.contains(":msg=Y29tcGFjdGluZw=="), "{line}");
    }

    /// The bug this design fixes: `/model` moves the title while a handoff is
    /// still summarizing, and the handoff has to stay under the name it
    /// started with. Naming it after the model at the prompt would say the
    /// wrong model was working.
    #[test]
    fn a_handoff_keeps_the_model_it_started_under_when_the_prompt_moves() {
        let mut state = State::default();
        state.set_title("opus");
        state.begin_compaction("opus");
        state.set_title("kat");

        let line = state.render();

        assert!(line.contains(&format!(":title={}", STANDARD.encode("kat"))));
        assert!(
            line.contains(&format!(":msg_title={}", STANDARD.encode("opus"))),
            "{line}"
        );
        assert!(line.contains(":msg=Y29tcGFjdGluZw=="), "{line}");
    }

    /// The same model twice needs no second name: `title` says it, and the
    /// report stays as short as the facts in it.
    #[test]
    fn a_handoff_under_the_prompt_model_names_no_second_model() {
        let mut state = State::default();
        state.set_title("kat");
        state.begin_compaction("kat");

        assert!(!state.render().contains(":msg_title="));
    }

    /// Both words go out together: the user can prompt a model while the
    /// conversation it replaced is still being summarized, and neither fact
    /// should hide the other.
    #[test]
    fn a_turn_and_a_running_handoff_are_both_named() {
        let mut state = State::default();
        state.set_title("kat");
        state.begin_compaction("kat");
        state.begin_turn(None);

        let line = state.render();

        assert!(line.contains("state=working"), "{line}");
        assert!(line.contains(":msg=Y29tcGFjdGluZw=="), "{line}");
    }

    /// The last handoff finishing ends the work, and a report that replaces its
    /// record whole leaves no `msg` behind to keep saying `compacting...`.
    #[test]
    fn the_last_handoff_finishing_leaves_the_line_idle() {
        let mut state = State::default();
        state.set_title("kat");
        state.begin_compaction("kat");
        state.end_compaction();

        let line = state.render();

        assert!(line.contains("state=idle"), "{line}");
        assert!(!line.contains("msg="), "{line}");
    }

    /// The bug this design fixes: a turn ending while the summarizer still runs
    /// must hand the line to the handoff, not leave it on a turn that stopped.
    #[test]
    fn a_handoff_that_outlasts_the_turn_keeps_the_line_compacting() {
        let mut state = State::default();
        state.set_title("kat");
        state.begin_compaction("kat");
        state.begin_turn(None);
        state.end_turn();

        let line = state.render();

        assert!(line.contains("state=idle"), "{line}");
        assert!(line.contains(":msg=Y29tcGFjdGluZw=="), "{line}");
    }

    /// And the other order: a handoff finishing mid-turn leaves the turn alone,
    /// so the line stays on `computing...` until the turn itself ends.
    #[test]
    fn a_handoff_finishing_mid_turn_leaves_the_turn_alone() {
        let mut state = State::default();
        state.set_title("kat");
        state.begin_compaction("kat");
        state.begin_turn(None);
        state.end_compaction();

        let line = state.render();

        assert!(line.contains("state=working"), "{line}");
        assert!(!line.contains("msg="), "{line}");
    }

    /// Two handoffs in flight go idle only when the last one finishes: the first
    /// must not take the name back from the second.
    #[test]
    fn overlapping_handoffs_go_idle_only_when_the_last_finishes() {
        let mut state = State::default();
        state.set_title("kat");
        state.begin_compaction("kat");
        state.begin_compaction("kat");
        state.end_compaction();

        assert!(state.render().contains(":msg=Y29tcGFjdGluZw=="));

        state.end_compaction();

        assert!(state.render().contains("state=idle"));
    }

    /// A failed handoff is `error` work under the model it belonged to, which is
    /// what colours it and what names the conversation that went unsummarized.
    #[test]
    fn a_failed_handoff_names_the_model_that_could_not_summarize() {
        let mut state = State::default();
        state.set_title("opus");
        state.begin_compaction("opus");
        state.set_title("kat");
        state.fail_compaction();

        let line = state.render();

        assert!(line.contains(":msg_state=error"), "{line}");
        assert!(
            line.contains(&format!(":msg={}", STANDARD.encode(FAILED))),
            "{line}"
        );
        assert!(
            line.contains(&format!(":msg_title={}", STANDARD.encode("opus"))),
            "{line}"
        );
    }

    /// A handoff failing while another runs leaves the failure on the line: it
    /// is the one of the two the user has to act on.
    #[test]
    fn a_failure_outranks_a_handoff_still_running() {
        let mut state = State::default();
        state.set_title("kat");
        state.begin_compaction("kat");
        state.begin_compaction("kat");
        state.fail_compaction();

        let line = state.render();

        assert!(
            line.contains(&format!(":msg={}", STANDARD.encode(FAILED))),
            "{line}"
        );
        assert!(line.contains(":msg_state=error"), "{line}");
    }

    /// The failure stands until something newer happens, so it cannot be missed
    /// by looking a moment too late — and the next turn is what ends it.
    #[test]
    fn the_next_turn_takes_the_failure_off_the_line() {
        let mut state = State::default();
        state.set_title("kat");
        state.begin_compaction("kat");
        state.fail_compaction();

        state.begin_turn(None);

        assert!(!state.render().contains(":msg_state=error"));

        state.end_turn();

        assert!(state.render().contains("state=idle"));
    }
}
