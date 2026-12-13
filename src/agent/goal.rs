//! EXPERIMENTAL: `/goal` — work until the goal is met, rather than until the
//! model stops talking.
//!
//! The turn loop ends the moment a reply asks for no tools, which means an
//! answer that *describes* the next three steps ends the work and waits for a
//! human to say "do that one". This loop is that same turn, repeated: when a
//! reply does not say the goal is met, the recommendation it just made is sent
//! straight back to it as work. What the user would have typed is [`CONTINUE`].
//!
//! A reply that asks for a human — an approval, a design review, a decision — is
//! answered rather than obeyed: the round after it is [`PROCEED`], which says the
//! decision is the model's to make because the work is reviewed after the goal is
//! met, not before. That is the point of the loop. A stop for permission is the
//! one answer it must never give, or it has only moved the interruption.
//!
//! Nothing here judges the goal. The model reports `GOAL MET:` as its answer,
//! printed like any other, and the trace above that line already shows which
//! command ran and how long it took — so a false claim is visible on the same
//! screen, which is cheaper than a verifier and catches more of them. For the
//! same reason nothing here repeats the model's words: the loop prints only its
//! own decisions, one line each, and the answer above carries the evidence.
//!
//! What ends it is the goal, or a loop unwell in a way only a human can cure: no
//! answer from the provider, a context that filled, or two rounds that did
//! nothing new. There is no round limit — a loop still making progress on round
//! forty is a loop that is working.
//!
//! Removing the feature: delete this file and `mod goal;` in `agent.rs`, the
//! `goal` field on [`Agent`], `TurnOutcome::Refused` (one variant in `turn.rs`
//! and one arm at each of its callers), and `parse_goal` with `run_goal_turn` in
//! `app.rs`. Nothing else knows this exists.

use anyhow::Result;
use serde_json::Value;

use super::Agent;
use super::TurnOutcome;
use crate::messages::Message;
use crate::output;

/// What the user would otherwise type, and the whole of what this module adds
/// to a turn. It names the one reply the loop reads, so a model that never
/// writes it spins until the stall check catches it — which is the diagnosis
/// this loop wants, rather than a quiet stop nobody can explain.
///
/// It offers no way out. A model asked whether it may proceed will ask whether
/// it may proceed, and every one of those questions is the stop this loop
/// exists to remove.
pub(crate) const CONTINUE: &str = "\
Continue. Do the highest-value recommendation from your last message yourself, \
with tools, now — do not describe it and do not ask which one to prefer, and do \
not wait for anyone's approval: decide, and proceed.

When the goal is met, reply with nothing but `GOAL MET: <the evidence you \
observed, with its number>`.

Otherwise keep working.";

/// What is sent when a reply asks for a human anyway.
///
/// The premise of the loop is that this work is reviewed *after* the goal is
/// met, in a session where there is time to look at it — so a decision made now,
/// however it turns out, is cheaper than the stop it replaces. An approval, a
/// design review and an unanswered question are all the same thing here, so they
/// get the same answer.
pub(crate) const PROCEED: &str = "\
You are not blocked. Nothing is waiting on me: there is no approval step, no \
design review and no unanswered question between you and the goal.

- Decide. Take the option you would defend for this repository, and do it with \
tools in this turn.
- If it could reasonably have gone another way, say which one you took and why \
in one line, and keep going. I will read it when the goal is met.
- Continue until the goal is met. What stops this loop is the provider, the \
context, or a round that changed nothing — not a question.";

/// What the model said about the goal, in the two spellings the loop reads.
///
/// The words after the marker are deliberately not kept. They have already been
/// printed as the answer, and a loop that quoted them back would put the same
/// sentence on screen twice — so the loop names what it decided, never the text
/// it decided about.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Said {
    /// The goal holds.
    Met,
    /// The model asked for a human. The loop does not accept this — it answers
    /// it — so it is a reason to change the next prompt, not a reason to stop.
    AsksForHuman,
}

/// Reads a marker off a reply.
///
/// The marker has to start a line and end at the colon, so a reply that merely
/// mentions `GOAL MET:` — quoting these instructions back, say — is not a
/// verdict. That is the one guard worth having here: the model is told the
/// spelling, and a model that echoes an instruction must not be believed.
pub(crate) fn said(reply: &str) -> Option<Said> {
    reply.lines().find_map(|line| {
        let line = line.trim();
        if line.starts_with("GOAL MET:") {
            return Some(Said::Met);
        }
        line.starts_with("BLOCKED:").then_some(Said::AsksForHuman)
    })
}

/// Whether a round repeated the one before it, which is how a loop spins
/// without saying so: no tools at all is thinking out loud, and the same tools
/// with the same arguments is the same action expecting a different result.
fn repeated(did: &[(String, Value)], previous: &[(String, Value)]) -> bool {
    did.is_empty() || did == previous
}

impl Agent {
    /// Works until the goal is met, or until the loop is unwell in a way only a
    /// human can cure.
    ///
    /// `goal` replaces the armed one; `None` resumes what is already there, so a
    /// loop a dead network paused is one `/goal` away once it comes back. The
    /// goal is kept in this process and not on disk: it belongs to the
    /// conversation, and the conversation is already the durable thing.
    pub(crate) async fn run_goal(&mut self, goal: Option<String>) -> Result<TurnOutcome> {
        if let Some(goal) = goal {
            self.goal = Some(goal);
        }
        let Some(goal) = self.goal.clone() else {
            output::note("no goal is set: `/goal <goal>` starts one");
            return Ok(TurnOutcome::Finished);
        };
        output::step(&format!("working toward: {goal}"));

        // Round one is the goal itself: it is a prompt like any other, and
        // sending it is what puts the target in the transcript the model reads.
        let mut next = goal;
        // What the last round called, so the round after it can be compared
        // with the one before: a repeat is how a loop spins without saying so.
        let mut previous: Vec<(String, Value)> = Vec::new();
        let mut stalled = 0;
        let mut round = 0;

        loop {
            round += 1;
            if round > 1 {
                output::step(&format!("round {round}"));
            }

            // Everything the round appends lands after this mark, so what it
            // did is read off the session instead of plumbed back out of a
            // turn that knows nothing about goals.
            let mark = self.messages().len();
            match self.run_once_with_model(next, None).await? {
                TurnOutcome::Finished => {}
                // A refusal and a handoff are both a stop for a human, and both
                // have already said why. The goal stays armed.
                stop => return Ok(stop),
            }

            // A claim is read, never obeyed. It changes what the next round is
            // told and nothing else, so the only thing that can stop this loop
            // is the goal or the loop being unwell.
            //
            // Every line printed here names a decision the reply itself does not
            // contain. The reply was printed as the answer a moment ago, so
            // echoing its own sentence back would report the same event twice.
            let claim = match said(self.last_assistant().unwrap_or_default()) {
                Some(Said::Met) => {
                    self.goal = None;
                    return Ok(TurnOutcome::Finished);
                }
                Some(Said::AsksForHuman) => true,
                None => false,
            };

            // A round that called nothing was thinking out loud, and a round
            // that called what the last one called learned nothing. Either is
            // survivable once: the round after it gets different instructions,
            // which is why a claim is not the end. Only a round that repeats
            // after that is a stall.
            let did = self.calls_since(mark);
            stalled = if repeated(&did, &previous) {
                stalled + 1
            } else {
                0
            };
            if stalled >= 2 {
                output::fail(if claim {
                    "still asking for a human"
                } else {
                    "the loop is repeating itself"
                });
                output::note(
                    "the goal is still set: `/goal` continues, `/goal <goal>` replaces it",
                );
                return Ok(TurnOutcome::Finished);
            }

            previous = did;
            next = if claim {
                output::note("asked for a human — deciding without");
                PROCEED.to_string()
            } else {
                CONTINUE.to_string()
            };
        }
    }

    /// The last thing the agent said, which is the only place a verdict can be.
    /// Scanned from the end because the reply that just arrived is the one the
    /// loop is asking about.
    fn last_assistant(&self) -> Option<&str> {
        self.messages()
            .iter()
            .rev()
            .find_map(|message| match message {
                Message::Assistant(said) => Some(said.content.as_str()),
                _ => None,
            })
    }

    /// The calls one round made, in order, taken from the transcript. Two rounds
    /// that called the same tools with the same arguments did the same thing
    /// twice, whatever each of them said about it.
    fn calls_since(&self, mark: usize) -> Vec<(String, Value)> {
        self.messages()
            .get(mark..)
            .unwrap_or_default()
            .iter()
            .filter_map(|message| match message {
                Message::ToolCall(call) => Some((call.name.clone(), call.arguments.clone())),
                _ => None,
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Both markers are read at the start of a line, and neither keeps the words
    /// after it: the reply was already printed as the answer, so there is nothing
    /// here worth printing a second time.
    #[test]
    fn a_marker_is_read_from_the_start_of_a_line() {
        assert_eq!(
            said("GOAL MET: tests run in 92s, target 100s"),
            Some(Said::Met)
        );
        assert_eq!(
            said("Some prose.\n\nBLOCKED: the API key is expired, ask the user"),
            Some(Said::AsksForHuman)
        );
    }

    /// A reply that argues about the goal is not a verdict about it: the marker
    /// has to be the start of a line, or the model's commentary on the
    /// instructions would end the loop.
    #[test]
    fn a_mention_of_the_marker_is_not_a_verdict() {
        assert_eq!(
            said("I will reply GOAL MET: when the suite is under 100s"),
            None
        );
        assert_eq!(said("`GOAL MET: 92s`"), None);
        assert_eq!(said("BLOCKED until the build finishes"), None);
        assert_eq!(said(""), None);
    }

    /// The continuing prompt is the only place the model is told the spelling, so
    /// it carries the marker — and it offers no way out, because an offered way
    /// out is the question this loop exists to stop asking.
    #[test]
    fn the_continue_prompt_asks_for_work_and_offers_no_exit() {
        assert!(CONTINUE.contains("GOAL MET:"), "{CONTINUE}");
        assert!(
            CONTINUE.contains("do not ask which one to prefer"),
            "{CONTINUE}"
        );
        assert!(
            CONTINUE.contains("not wait for anyone's approval"),
            "{CONTINUE}"
        );
        assert!(!CONTINUE.contains("BLOCKED:"), "{CONTINUE}");
    }

    /// A claim of being blocked is answered, not obeyed: the next round is told
    /// the decision is the model's, and why — the review comes after the goal.
    #[test]
    fn the_proceed_prompt_denies_the_block() {
        assert!(PROCEED.contains("You are not blocked"), "{PROCEED}");
        assert!(PROCEED.contains("no approval step"), "{PROCEED}");
        assert!(
            PROCEED.contains("Continue until the goal is met"),
            "{PROCEED}"
        );
    }

    fn call(name: &str, argument: &str) -> Vec<(String, Value)> {
        vec![(name.to_string(), serde_json::json!({ "path": argument }))]
    }

    /// A round that talked instead of working is a stall, and so is a round that
    /// did exactly what the last one did. Change is the only thing that counts
    /// as progress, because change is the only thing that can reach a goal.
    #[test]
    fn only_a_round_that_did_something_new_is_progress() {
        assert!(repeated(&[], &call("read", "src/app.rs")), "thought only");
        assert!(
            repeated(&call("read", "src/app.rs"), &call("read", "src/app.rs")),
            "the same call again"
        );
        assert!(!repeated(
            &call("read", "src/agent.rs"),
            &call("read", "src/app.rs")
        ));
        assert!(!repeated(&call("read", "src/app.rs"), &[]), "a first round");
    }
}
