# AGENTS.md

## Repository overview

- Kairos is a Tauri v2 desktop app with a SvelteKit/Svelte 5 frontend and Rust backend.
- Frontend source lives in `src/`.
- Backend source lives in `src-tauri/src/`.
- The app data store is SQLite via `sqlx`; the database lives in the app data directory.
- OAuth tokens must live in the OS keychain, never in SQLite, logs, frontend state, command responses, or committed files.

## Setup commands

- Install dependencies with `pnpm install --frozen-lockfile`.
- Start the desktop app with `pnpm tauri dev`.
- Build the desktop app with `pnpm tauri build`.
- Run frontend checks with `pnpm run check`.
- Run frontend tests with `pnpm test`.
- Run the frontend production build with `pnpm run build`.
- Run Rust tests with `cargo test --manifest-path src-tauri/Cargo.toml`.
- Run Rust linting with `cargo clippy --manifest-path src-tauri/Cargo.toml -- -D warnings`.
- Check Rust formatting with `cargo fmt --manifest-path src-tauri/Cargo.toml -- --check`.
- Run backend debug CLI commands with `cargo run --manifest-path src-tauri/Cargo.toml --bin kairos-debug -- <command>`; prefer `--json` for agent-readable output.

## Local OAuth testing

- Keep real OAuth credentials in ignored local env files such as `.env`.
- Required Google env vars are `KAIROS_GOOGLE_CLIENT_ID` and, for some Desktop OAuth clients, `KAIROS_GOOGLE_CLIENT_SECRET`.
- Load local env vars with `set -a && source .env && set +a` before `pnpm tauri dev` or `kairos-debug` commands that call Google/Gemini.
- For backend-only smoke tests, prefer `kairos-debug` commands such as `db summary --json`, `accounts list --json`, `gmail sync`, `gmail analyze`, and `calendar sync`.
- `kairos-debug` defaults to the real app SQLite database and OS keychain; use `--db-path` or `KAIROS_DB_PATH` for isolated tests.
- `kairos-debug` write commands such as account disconnect, pending approve, and pending decline require `--yes`.
- Never commit `.env`, real OAuth credentials, access tokens, refresh tokens, or keychain payloads.

## Coding conventions

- Prefer small, focused, atomic commits.
- Never add `Co-Authored-By` or similar Codex/AI attribution lines anywhere.
- Prefer fast-fail error handling over defensive layers that swallow or hide the real issue.
- Avoid `any` unless there is a clear reason.
- Follow existing naming, file-structure, and command patterns.
- Keep provider API calls, token refresh, token storage, database access, and calendar/email side effects in Rust.
- Keep the Svelte frontend focused on rendering UI and calling Tauri commands.
- Do not reformat unrelated files.
- Do not revert user changes unless explicitly asked.

## Testing expectations

- Add or update tests when behavior changes.
- Before finishing, run the most relevant check or test command.
- For backend integration changes, use `kairos-debug` for targeted live smoke tests when credentials are available and the user has authorized side effects.
- Run the full check matrix before merges or releases: Rust tests, Clippy, frontend check, frontend tests, frontend build, and Tauri build.
- If a full suite is too slow or blocked, run targeted tests and explain what was not run.
- For OAuth/account changes, verify that tokens are not stored in SQLite or frontend state.

## Done criteria

A task is done only when:

- The requested behavior is implemented.
- Relevant tests or checks have been run.
- Secrets are not committed or exposed in logs/output.
- Changes are committed atomically when repository work was requested.
- The final response summarizes changed files, validation performed, and remaining risks.
