# OneLoop — Rust Style Guide

This guide defines the coding conventions for the OneLoop project. The goal is
clean, idiomatic, functional-leaning Rust that is consistent across the codebase.

OneLoop is a binary, not a library. API-design guidance here is a strong
recommendation, not a contract: favor simplicity and directness over broad
reusability, avoid premature generalization, and solve the problem in front of
you. (After the [Google Rust style guide](https://google.github.io/styleguide/rustguide.html).)

## References

- [PRINCIPLES.md](../PRINCIPLES.md) — project soul and engineering direction
- [Apollo Rust Best Practices](https://github.com/apollographql/rust-best-practices)
- [Rust API Guidelines](https://rust-lang.github.io/api-guidelines/)
- [Rust Analyzer Style Guide](https://rust-analyzer.github.io/book/contributing/style.html)
- [Rust Design Patterns](https://rust-unofficial.github.io/patterns/)

---

## Imports

Order: `std` → external crates → `crate`/`super`. One module per `use`
statement: no `::` inside the `{...}` block (`use foo::{a, b}`, never
`use foo::{bar::Baz}`). (rustfmt's `imports_granularity = "Module"` would
enforce this, but it is nightly-only and this project pins stable, so it
stays a review convention.)

```rust
use std::io::{self, Write as IoWrite};
use std::time::Duration;

use anyhow::{bail, Context, Result};
use async_trait::async_trait;
use reqwest::header::HeaderMap;

use crate::messages::ToolCall;
use crate::providers::{ProviderRequest, ProviderResponse};
```

## Ownership & Borrowing

- **Prefer `&T` over `.clone()`** unless ownership transfer is genuinely needed.
- Use `&str` / `&[T]` in function parameters, not `String` / `Vec<T>`.
- Small `Copy` types (≤24 bytes) are fine to pass by value.
- When you do need to clone, use `.cloned()` / `.copied()` on iterators
  instead of `.map(|x| x.clone())`.

## Error Handling

- **`anyhow`** is our error type (we're a binary, not a library).
- Use `.context("...")` to add human-readable context at the call site.
- Use `?` to propagate errors — avoid verbose `match` chains.
- `bail!("...")` for early returns with a formatted error.
- **Never** use `unwrap()` / `expect()` outside tests. Use
  `let Some(x) = ... else { bail!("...") }` or `.with_context(|| ...)?`.
- `todo!()` is acceptable for stubs; `unreachable!()` when you've proven
  a branch can't be hit.

## Iterators & Functional Style

We lean **functional**. Prefer iterator chains over imperative loops:

```rust
// ✅ Preferred
let names: Vec<&str> = items.iter().filter(|i| i.active).map(|i| i.name.as_str()).collect();

// ❌ Avoid
let mut names = Vec::new();
for item in &items {
    if item.active {
        names.push(item.name.as_str());
    }
}
```

When to use `for` loops instead:
- You need `break`, `continue`, or early `return`.
- The body is mostly side-effects (I/O, logging).
- The iterator chain would be harder to read than the loop.

## Comments

Comments and docstrings follow one rule: say why, never what the code already
says. One sentence preferred, three at most. A self-explanatory name beats a
comment, and a paragraph belongs in a doc or an issue instead.

- Use `// SAFETY:`, `// PERF:`, `// CONTEXT:` prefixes for specific concerns.
- `// TODO(#42): description` — always reference an issue.

## Documentation

- `///` doc comments on all public items (functions, structs, enums, traits).
- Include `# Examples`, `# Errors`, `# Panics` sections where relevant.
- `//!` at the top of module files for module-level docs.

## Formatting

- `cargo fmt` is law. No discussion.
- Inline format args: `format!("{name}")` not `format!("{}", name)`.
- Collapse single-arm `match` into `if let` or `if` (clippy will catch this).

## Module Organization

- One concern per module. If a file exceeds ~300 lines, consider splitting.
- Name the file and its leaf module after the primary item inside
  (`providers/chat.rs` holds the Chat Completions provider, not a grab bag).
- Prefer private modules with explicit `pub use` re-exports.
- Module file structure:
  ```
  src/
    providers.rs      ← provider type, shared request/response types, error helpers
    providers/
      chat.rs         ← the Chat Completions provider
    models.rs         ← model registration and selection
    models/
      retry.rs        ← retry, then fall back to another model
  ```

### Dependency direction and cycles

Rust modules form a tree of containment; their imports and cross-module paths
form a separate dependency graph. Keep that graph acyclic, and prefer
dependencies that point from orchestration toward lower-level, more stable
responsibilities. Rust permits cycles between modules in one crate; this is a
project rule, not a compiler requirement. Cargo forbids cycles between packages.
For example, `app` may depend on `agent`, the second-opinion backends, and
shared mechanisms; those mechanisms must not depend back on `app`.

- **Avoid cycles.** If two modules need each other, move the shared contract or
  behavior to a module both can depend on, or revise the boundary. A DAG may
  have shared dependencies and multiple paths; it does not need to be a tree.
- **Allow sibling dependencies when they express a real relationship.** Prefer
  a common lower-level owner for genuinely shared behavior, but do not add a
  facade or helper solely to avoid one sibling importing another.
- **Treat `super::` as a path, not a layer rule.** It names the parent module.
  A child can use it to reach an item owned or deliberately re-exported there;
  that is not inherently an upward architectural dependency. Keep parent
  modules primarily organizational: declare submodules and re-export their
  intended interfaces, while keeping most implementation in leaf modules.
- **Put shared behavior where its concept is owned.** For example,
  `review.rs` owns the second-opinion mechanism used by both backends and
  depends on `messages` and `status`, not on its callers.

When adding a dependency, ask whether it points toward a stable lower-level
responsibility, whether it introduces a cycle, and whether a shared contract
belongs in a common module. Do not reject a dependency only because the two
modules are siblings in the filesystem or module tree.

## Environment Variables

All env-based config follows the `ONELOOP_` prefix convention:

```
ONELOOP_MODEL              model alias for this run
ONELOOP_MAX_RETRIES        retry cap (default: 10)
ONELOOP_WEB_TOOLS          OpenRouter server-side web search/fetch (default: false
                           unless a provider or model sets `web_tools`)
ONELOOP_ORIGINAL_DIR       the directory the user was in, when a wrapper changed
                           into the checkout before running (`ol`)
```

`ols` reads one of its own: `ONELOOP_MAGNITUDE_BIN`, the `magnitude` command it
starts the local engine with (default: `~/.magnitude/bin/magnitude`).

One more is read outside the binary: `ONELOOP_BIN`, which is where `install.sh`
puts it (`~/.local/bin` by default). It is an installation path, not a run-time
setting.

## Clippy

Run before every commit:

```sh
cargo clippy --all-targets -- -D warnings
```

The project's `[lints.clippy]` config in `Cargo.toml` enforces key lints.
Fix warnings, don't silence them. If you must suppress, use
`#[expect(clippy::lint_name)]` with a comment explaining why.

`unwrap_used` is a restriction lint, so it fires in tests too unless told
otherwise. `clippy.toml` sets `allow-unwrap-in-tests = true`, and that file is
the only place it can go — a `config` table beside the lint in `Cargo.toml` is
an unused manifest key, silently ignored. Tests unwrap freely: a helper that
hits an unexpected error should abort rather than pass an `Err` along and
report a misleading failure. Production code returns a `Result`; `expect()` is
denied by the same lint. Delete `clippy.toml` and the test suite goes back to
failing lint, so it belongs with the code.

`--all-targets` is not optional. Without it clippy never compiles the test
modules, so the tests holding the suite together go unchecked.

## Testing

- Test names describe behavior: `repair_closes_tool_calls_without_results()`.
- One assertion per test when practical.
- `assert_eq!(got, expected)` — expected on the right.
- Use `#[test]` unit tests in the same file via `#[cfg(test)] mod tests {}`.

## Naming

- `snake_case` for functions, variables, modules, files.
- `PascalCase` for types, traits, enums.
- `SCREAMING_SNAKE_CASE` for constants and statics.
- Booleans read as assertions: `is_empty`, `has_system`, `is_context_overflow`.
- Builder / constructor methods: `new`, `open`, `from_spec`, `with_builtin_tools`.
