//! The system prompt: what the model is told before the conversation.
//!
//! Kept apart from `config` so the one place that decides which instruction
//! files a run loads is also the one place that names them.

use std::{env, fs, io::ErrorKind, path::Path};

use crate::output;

/// A project instruction file folded into the system prompt. Named so the
/// prompt and the `/help` summary read the same list and cannot drift.
pub struct Instruction {
    pub name: &'static str,
    pub body: String,
}

/// The instruction files this project loads, in order. Empty when there are
/// none — which is what a one-shot passes to `system_prompt`.
pub fn instructions(cwd: &Path) -> Vec<Instruction> {
    [load_instruction("AGENTS.md", cwd)]
        .into_iter()
        .flatten()
        .collect()
}

/// The system prompt for a run: what the model needs to call tools correctly,
/// then the standards that hold everywhere, then whatever instructions the
/// project was given.
pub fn system_prompt(cwd: &Path, tool_names: &[&str], instructions: &[Instruction]) -> String {
    let environment = environment_block(cwd);
    let mut sections = vec![
        tool_calls_block(),
        engineering_block(),
        environment.as_str(),
    ];
    sections.extend(
        instructions
            .iter()
            .map(|instruction| instruction.body.as_str()),
    );
    format!("{}\n\n{}", tool_preamble(tool_names), sections.join("\n\n"))
}

/// How to send tool calls, in every repo including one without `AGENTS.md`.
/// The rule is one the model acts on, so it is an instruction rather than a
/// tenet: send everything already known in one response, and the calls that
/// name one file will land in the order sent — so there is no reason to wait
/// for a result between them.
fn tool_calls_block() -> &'static str {
    "\
## Tool calls

- Send every tool call you already know in **one response**, not one per turn.
- Several changes to one file: one call per change, sent together in that file's \
  order. They apply in the order sent, each against what the previous one wrote.
- If a formatter or shell command changes a file you already read, re-read it \
  before copying text from it into another tool call.
- Wait for a result only when you need what it says to write the next call."
}

/// The standards that hold in any repository. A checkout without an `AGENTS.md`
/// loads nothing else, so these are the only rules that travel with the binary.
///
/// They are deliberately the ones no check can enforce. Anything a lint, a test
/// or a type can catch belongs there instead — that is what keeps this list
/// short enough to be read rather than skimmed.
fn engineering_block() -> &'static str {
    "\
## Engineering Tenets

They hold on every task; where no check can, they decide.

- **Choose correct over simple, and simple over fast.** Where they conflict,
  that order holds.
- **Look it up; don't recall it.** Use tools to read the API, the path, and the
  behavior. Memory is the last resort — say so when you fall back on it.
- **Show your work.** Verify before you claim success, and explain why rather
  than what.
- **Do each thing one way.** Take the smallest change that works; don't add a
  second mechanism beside the first.
- **Don't break what you don't own.** Understand existing code before changing
  it, and never delete or overwrite work you cannot recover without asking."
}

/// What a conversation is compressed into, for the agent that continues it.
///
/// This is a whole system prompt, not a section of the coding agent's: a
/// summarizer is not an agent with tenets and an environment to obey, it is a
/// transformation, and everything it is told is about the transformation. It
/// says the tool set is nonexistent rather than limited — there is no registry
/// behind this prompt at all — so a model that decides it should go and read
/// the repository has been told, in the only place that can tell it, that it
/// cannot.
pub const SUMMARIZER: &str = "\
You compress a conversation between a user and a coding agent into a briefing
for an agent that will continue the work with none of the history.

Write it in this order, and stop:

## What we are working on
## Decisions, and why
## What remains
## Open questions

- Name files and symbols exactly as the conversation did. Never invent a path.
- Say what was tried and failed. A repetition is worse than a gap.
- Leave out what was read and not concluded: a tool result that changed nothing
  is not part of the state.
- Prefer short lines to paragraphs. The whole briefing is one screen.
- If the conversation disagrees with itself, say so rather than picking a side.

You have no tools and no access to the repository. If the conversation does not
contain something, it is not there — say it is unknown rather than guessing.";

fn load_instruction(name: &'static str, cwd: &Path) -> Option<Instruction> {
    match load_file(&cwd.join(name)) {
        Ok(Some(body)) => Some(Instruction { name, body }),
        Ok(None) => None,
        // A file that is there but cannot be read must not disappear without a
        // word: the model would run without instructions nobody asked to drop.
        Err(reason) => {
            output::warn(&format!("{name} not loaded: {reason}"));
            None
        }
    }
}

/// Runtime facts the model cannot observe on its own. Without them it invents
/// a home directory — `/Users/runner`, straight out of CI logs in training
/// data — and hands the read tool an absolute path that never existed here.
fn environment_block(cwd: &Path) -> String {
    let home = env::var("HOME").unwrap_or_else(|_| "<unknown>".to_string());
    format!(
        "## Environment\n\n\
         - Working directory: {}\n\
         - Home directory: {home}\n\
         - Platform: {}\n\n\
         A path beginning with `/` or `~` is already anchored: pass it to a \
         tool exactly as written, and never prefix the working directory onto \
         it. Only a path with no such prefix is relative, and those resolve \
         against the working directory. `~` is expanded for you. Never invent \
         an absolute path from any root other than the two above — the \
         working directory is often not the home directory.",
        cwd.display(),
        env::consts::OS,
    )
}

/// Inoculate loaded project instructions: AGENTS.md files are often written
/// for other agents and name CLI helpers in ways models mistake for tools.
fn tool_preamble(tool_names: &[&str]) -> String {
    format!(
        "Your only tools are: {}. Any other command or capability mentioned \
         in the instructions below is a CLI program — run it with the bash \
         tool, never as a tool call.",
        tool_names.join(", ")
    )
}

/// A missing file is the ordinary case and stays silent. A file that exists
/// but cannot be read is an error with its path, so the caller can say why the
/// instruction was dropped.
fn load_file(path: &Path) -> Result<Option<String>, String> {
    let content = match fs::read_to_string(path) {
        Ok(content) => content,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("{}: {error}", path.display())),
    };
    Ok((!content.trim().is_empty()).then_some(content))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn temp_dir(name: &str) -> PathBuf {
        crate::config::test_dir(name, None)
    }

    #[test]
    fn system_prompt_starts_with_tool_preamble() {
        let dir = temp_dir("preamble");
        fs::write(dir.join("AGENTS.md"), "Use `semble search` to find code.").unwrap();

        let prompt = system_prompt(&dir, &["read", "bash"], &instructions(&dir));

        assert!(prompt.starts_with("Your only tools are: read, bash"));
        assert!(prompt.contains("semble search"));
        let _ = fs::remove_dir_all(&dir);
    }

    /// A file that is there but cannot be read reports its path; only a
    /// genuinely absent file is the ordinary case.
    #[test]
    fn an_unreadable_instruction_file_is_an_error() {
        let dir = temp_dir("unreadable-instruction");
        fs::create_dir(dir.join("AGENTS.md")).unwrap();

        let error = load_file(&dir.join("AGENTS.md")).unwrap_err();

        assert!(error.contains("AGENTS.md"), "{error}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_missing_instruction_file_is_not_an_error() {
        let dir = temp_dir("missing-instruction");

        assert_eq!(load_file(&dir.join("AGENTS.md")).unwrap(), None);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn prompt_always_carries_environment() {
        let dir = temp_dir("empty");

        let prompt = system_prompt(&dir, &["read"], &[]);

        assert!(prompt.contains("## Environment"));
        assert!(prompt.contains(&dir.display().to_string()));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn prompt_always_carries_the_engineering_tenets() {
        let dir = temp_dir("tenets");

        let prompt = system_prompt(&dir, &["read"], &[]);

        assert!(prompt.contains("## Engineering Tenets"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn engineering_tenets_precede_the_environment() {
        let dir = temp_dir("order");

        let prompt = system_prompt(&dir, &["read"], &[]);

        let tenets = prompt.find("## Engineering Tenets").unwrap();
        let environment = prompt.find("## Environment").unwrap();
        assert!(tenets < environment);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_one_shot_prompt_carries_no_instructions() {
        let dir = temp_dir("oneshot");
        fs::write(dir.join("AGENTS.md"), "Use `semble search` to find code.").unwrap();

        let prompt = system_prompt(&dir, &["read"], &[]);

        assert!(!prompt.contains("semble search"));
        let _ = fs::remove_dir_all(&dir);
    }

    /// Four sections and three separators: a prompt with an emptied slot would
    /// carry a doubled blank line where nothing was written.
    #[test]
    fn the_prompt_has_no_emptied_section() {
        let dir = temp_dir("no-slot");

        let prompt = system_prompt(&dir, &["read"], &[]);

        let expected = format!(
            "{}\n\n{}\n\n{}\n\n{}",
            tool_preamble(&["read"]),
            tool_calls_block(),
            engineering_block(),
            environment_block(&dir)
        );
        assert_eq!(prompt, expected);
        assert!(!prompt.contains("\n\n\n"), "{prompt}");
        let _ = fs::remove_dir_all(&dir);
    }

    /// A checkout without `AGENTS.md` still knows how to send tool calls: the
    /// batching rule travels with the binary, not with the project.
    #[test]
    fn a_prompt_without_instructions_carries_the_batching_rule() {
        let dir = temp_dir("no-agents");

        let prompt = system_prompt(&dir, &["edit"], &[]);

        assert!(prompt.contains("one response"));
        assert!(prompt.contains("They apply in the order sent"));
        let _ = fs::remove_dir_all(&dir);
    }

    /// A formatter can change a file after a read; the next edit needs a fresh
    /// copy, and the prompt is where the model is told to ask for one.
    #[test]
    fn the_prompt_says_to_re_read_after_a_file_changes() {
        let dir = temp_dir("reread");

        let prompt = system_prompt(&dir, &["edit"], &[]);

        assert!(prompt.contains("re-read it"), "{prompt}");
        let _ = fs::remove_dir_all(&dir);
    }

    /// The summarizer is handed text and nothing else, so the prompt has to say
    /// so: a model that believes it can go and check the repository will invent
    /// what it finds there.
    #[test]
    fn the_summarizer_is_told_it_cannot_reach_the_repository() {
        assert!(SUMMARIZER.contains("no tools"), "{SUMMARIZER}");
        assert!(
            SUMMARIZER.contains("no access to the repository"),
            "{SUMMARIZER}"
        );
    }

    /// It produces a briefing, not a review and not a reply: the four headings
    /// are what the agent that continues the work reads first.
    #[test]
    fn the_summarizer_asks_for_the_four_sections() {
        for section in [
            "## What we are working on",
            "## Decisions, and why",
            "## What remains",
            "## Open questions",
        ] {
            assert!(SUMMARIZER.contains(section), "missing {section}");
        }
    }

    #[test]
    fn instructions_loads_agents_md_when_present() {
        let dir = temp_dir("names");
        assert!(instructions(&dir).is_empty());
        fs::write(dir.join("AGENTS.md"), "x").unwrap();
        assert_eq!(instructions(&dir).len(), 1);
        assert_eq!(instructions(&dir)[0].name, "AGENTS.md");
        let _ = fs::remove_dir_all(&dir);
    }
}
