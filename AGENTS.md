# AGENTS.md

This file provides guidance to Codex when working with code in this repository.

## User Preferences

- Never add `Co-Authored-By` or similar Codex/AI attribution lines anywhere:
  commit messages, PR descriptions, code comments, or other output.
- Prefer fast-fail error handling over defensive layers that swallow or hide
  the real issue.

## Project Overview

Kairos is a sidecar AI secretary: a desktop app that runs alongside
Outlook/Gmail, reads emails to understand the user's agenda, and writes
events/tasks back to native calendars. It is not an email client replacement.

## Tech Stack

- Desktop shell: Tauri v2
- Backend: Rust, tokio, sqlx, SQLite
- Frontend: SvelteKit, Svelte 5, adapter-static SPA mode, TypeScript strict,
  Tailwind CSS v4
- AI: Claude API is planned for email parsing and scheduling intelligence
- Auth: OAuth 2.0 with PKCE for Google and Microsoft is planned; tokens must
  live in the OS keychain

## Build And Run Commands

```bash
pnpm install
pnpm tauri dev
pnpm tauri build

cargo clippy --manifest-path src-tauri/Cargo.toml -- -D warnings
cargo test --manifest-path src-tauri/Cargo.toml

pnpm run check
pnpm test
pnpm run build
```

## Current Architecture

The frontend is a SvelteKit SPA. Routing uses `src/routes/` with
`+page.svelte` and `+layout.svelte` conventions. Tailwind v4 is loaded via the
`@tailwindcss/vite` plugin and `@import "tailwindcss"` in `src/app.css`.

```text
src/                     SvelteKit frontend
src-tauri/src/           Rust backend
  lib.rs                 App setup, tray, command registration, state wiring
  commands.rs            Tauri commands for the local MVP approval loop
  db.rs                  SQLite connection and migrations
  extractor.rs           Deterministic local scheduling signal extraction
  models.rs              Shared Rust DTOs for command responses
  state.rs               Managed Tauri application state
  oauth.rs               Placeholder for provider OAuth
  email.rs               Placeholder for provider email ingestion
  calendar.rs            Placeholder for provider calendar read/write
  ai.rs                  Placeholder for Claude-backed analysis
  scheduler.rs           Placeholder for background polling and scheduling
```

Current MVP flow:

1. Manual email intake in Svelte.
2. Tauri command sends input to Rust.
3. Deterministic extraction creates pending actions.
4. SQLite persists source emails, pending actions, and schedule items.
5. User approves or declines in the UI.

Planned provider flow:

1. Email poller ingests provider mail into SQLite.
2. Claude analysis creates pending actions.
3. User approves in UI.
4. Rust writes approved events to provider calendars.

All provider API calls, OAuth tokens, and database access should live in Rust.
The Svelte frontend should render UI and communicate through Tauri
commands/events.

## Key Conventions

- TypeScript: `strict: true`; avoid `any`.
- Rust: `cargo clippy -- -D warnings`; warnings are errors.
- Formatting: Biome with tabs for JS/TS/JSON.
- `.svelte` files are checked by `svelte-check`.
- Package manager: pnpm.
- SQLite uses `sqlx`; the DB lives in the app data directory.
- OAuth tokens must be stored in OS keychain, never in SQLite or plaintext
  files.

## Scope Boundaries

In scope:

- Email context engine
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

## Implementation Status

The project has a local MVP approval loop. Google/Microsoft OAuth, provider
sync, calendar writes, and Claude-backed analysis are planned but not yet
implemented. See `IMPLEMENTATION_PLAN.md` and `FEATURES.md` for the roadmap and
product vision.
