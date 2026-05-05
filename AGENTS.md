# AGENTS.md

This file provides repository guidance for Codex and other coding agents
working on Kairos.

## User Preferences

- Never add `Co-Authored-By` or similar Codex/AI attribution lines anywhere:
  commit messages, PR descriptions, code comments, generated docs, or release
  notes.
- Prefer fast-fail error handling over defensive layers that swallow or hide the
  real issue.
- Make small, atomic commits for completed work. Each commit should contain one
  coherent change and a clear imperative message.

## Project Overview

Kairos is a sidecar AI secretary: a desktop app that runs alongside
Outlook/Gmail, reads emails to understand the user's agenda, and writes
events/tasks back to native calendars. It is not an email client replacement;
the user should not need to switch away from their existing mail and calendar
apps.

Current release line: `v0.2.0-alpha.1`.

## Tech Stack

- Desktop shell: Tauri v2
- Backend: Rust, tokio, reqwest, sqlx, SQLite
- Secure storage: OS keychain via the `keyring` crate
- Frontend: SvelteKit, Svelte 5, adapter-static SPA mode, TypeScript strict,
  Tailwind CSS v4
- Auth: Google OAuth 2.0 Authorization Code + PKCE loopback flow is implemented;
  Microsoft OAuth is planned
- AI: AI-backed extraction is planned; current scheduling extraction is
  deterministic and local

## Build And Run Commands

```bash
pnpm install
pnpm tauri dev
pnpm tauri build

cargo fmt --manifest-path src-tauri/Cargo.toml -- --check
cargo clippy --manifest-path src-tauri/Cargo.toml -- -D warnings
cargo test --manifest-path src-tauri/Cargo.toml

pnpm run check
pnpm test
pnpm run build
```

For local Google OAuth testing, keep credentials in an ignored `.env` file:

```bash
KAIROS_GOOGLE_CLIENT_ID=...
KAIROS_GOOGLE_CLIENT_SECRET=...
```

Load it before running the desktop app:

```bash
set -a
source .env
set +a
pnpm tauri dev
```

Do not commit `.env` or real OAuth credentials.

## Current Architecture

The frontend is a SvelteKit SPA. Routing uses `src/routes/` with
`+page.svelte` and `+layout.svelte` conventions. Tailwind v4 is loaded via the
`@tailwindcss/vite` plugin and `@import "tailwindcss"` in `src/app.css`.

```text
src/                     SvelteKit frontend
src-tauri/src/           Rust backend
  lib.rs                 App setup, tray, command registration, state wiring
  commands.rs            Tauri commands for the approval loop and account UI
  db.rs                  SQLite connection and migrations
  extractor.rs           Deterministic local scheduling signal extraction
  models.rs              Shared Rust DTOs for command responses
  state.rs               Managed Tauri application state
  oauth.rs               Google OAuth, account metadata, keychain token storage
  email.rs               Placeholder for provider email ingestion
  calendar.rs            Placeholder for provider calendar read/write
  ai.rs                  Placeholder for AI-backed analysis
  scheduler.rs           Placeholder for background polling and scheduling
```

Implemented flow:

1. Manual email intake in Svelte.
2. Tauri command sends input to Rust.
3. Deterministic extraction creates pending actions.
4. SQLite persists source emails, pending actions, and schedule items.
5. User approves or declines actions in the UI.
6. User can connect/disconnect a Google account from the dashboard.
7. Google OAuth tokens are stored only in OS keychain; SQLite stores account
   metadata only.

Planned provider flow:

1. Email poller ingests provider mail into SQLite.
2. AI analysis creates pending actions.
3. User approves in UI.
4. Rust writes approved events to provider calendars.

All provider API calls, OAuth tokens, database access, token refresh, and
calendar/email side effects should live in Rust. The Svelte frontend should
render UI and communicate through Tauri commands/events.

## Key Conventions

- TypeScript: `strict: true`; avoid `any`.
- Rust: `cargo clippy -- -D warnings`; warnings are errors.
- Formatting: Biome with tabs for JS/TS/JSON.
- `.svelte` files are checked by `svelte-check`.
- Package manager: pnpm.
- SQLite uses `sqlx`; the DB lives in the app data directory.
- OAuth tokens must be stored in OS keychain, never in SQLite, logs, frontend
  state, command responses, or plaintext project files.
- Google account metadata in SQLite is limited to provider, Google subject ID,
  email, display name, scopes, connected time, token expiry, and keychain lookup
  key.

## Agent Workflow

- Inspect the current repository state before editing. Prefer `rg` and targeted
  file reads.
- Protect user work: do not revert changes you did not make unless the user
  explicitly asks for that operation.
- Keep edits scoped to the task and consistent with existing patterns.
- Make atomic commits after each coherent completed slice when doing repository
  work. Do not mix unrelated refactors, generated artifacts, and behavior
  changes in one commit.
- Before committing, run the narrowest useful checks for the files changed. Run
  the full check matrix before merges or releases.
- Use feature branches for substantial changes. Direct `main` updates are only
  acceptable when the user explicitly requests them.
- Never include secrets in commits, logs, release notes, screenshots, or issue
  text. If a secret is exposed during testing, recommend rotation.

## Scope Boundaries

In scope:

- Email context engine
- Google account connection and secure local token storage
- Event/task extraction
- Proactive scheduling/time-slot suggestions
- Attachment/document intelligence for deadline extraction
- User preferences and learning

Out of scope for now:

- Smart reply or email drafting
- Unified inbox UI
- Slack/Teams integration
- Voice
- CRM integration
- Gmail sync
- Google Calendar writes
- Microsoft OAuth

## Implementation Status

Kairos has a local MVP approval loop and Google account connection foundation.
The `v0.2.0-alpha.1` release supports connecting and disconnecting a Google
account, secure keychain token storage, account metadata persistence, and an
Accounts panel in the dashboard.

Gmail ingestion, Google Calendar sync/writes, Microsoft OAuth, and AI-backed
analysis are not implemented yet. See `IMPLEMENTATION_PLAN.md` and
`FEATURES.md` for the roadmap and product vision.
