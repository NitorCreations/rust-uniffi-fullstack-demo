---
description: Commit message format and prefix conventions
trigger: model_decision
alwaysApply: false
---

# Commit messages

- Use an applicable area prefix, followed by a colon and a concise imperative summary.
  Examples include `backend:`, `core:`, `web:`, `ios:`, `android:`, `infra:`, `api-types:`, `docs:`, `ci:`, and `build:`.
  Use the directory name, not a longer package name.
- Use `cargo update` as the whole message for a plain Rust lockfile refresh commit.
- Choose the most specific applicable area. Omit a prefix when none of the established areas fits naturally.
- Never use `feat:` or `chore:`, and never use scoped forms such as `feat(area):` or `refactor(area):`.
- Write the body in the semantic line break style used by the project prose.
- Keep each commit focused on one logical unit of work.
