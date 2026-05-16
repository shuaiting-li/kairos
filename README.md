# Kairos

Kairos is an alpha-stage Tauri desktop app that turns email context into
reviewable scheduling actions. It keeps provider integrations and secrets in
the Rust backend, stores local working data in SQLite, and requires the user to
approve calendar writes.

Latest prerelease:
[v0.5.0-alpha.1](https://github.com/shuaiting-li/kairos/releases/tag/v0.5.0-alpha.1)

Current development focus: hardening Gemini analysis reliability and review UX
for the next alpha prerelease.

Kairos is not production-ready. The current build is intended for local
development, security review, and early product validation.

## What Works

- Manual local email intake with deterministic event/task extraction.
- Pending action review with edit-before-approve, approve, decline, and
  conflict override flows.
- Local SQLite persistence for source emails, synced provider email, calendar
  context, pending actions, and approved schedule items.
- Google OAuth account connection with Authorization Code + PKCE loopback flow.
- Secure Google OAuth token storage in the OS keychain.
- Gmail readonly ingestion with manual sync and background Inbox polling.
- Gmail `historyId` incremental sync after the initial bounded sync.
- Local Gmail body, header, label, and attachment-metadata storage for analysis.
- Google Calendar sync for a rolling local context window.
- Approved event actions can be written to selected writable Google calendars.
- Calendar writes are tracked in local provider write operation rows so failed
  or mismatched writes are visible for repair.
- Manual Gemini analysis of newest unprocessed synced Gmail rows.
- Gemini-created pending actions link back to provider email rows.

## Not Yet Implemented

- Outlook or Microsoft account connection.
- Gmail archiving or inbox mutation. This requires a future Gmail modify scope.
- Automatic/background LLM analysis.
- Attachment content download or document parsing.
- Native notifications, tray badges, autostart, code signing, notarisation, or
  auto-update.
- Production OAuth consent-screen verification work.

## Privacy And Security

- OAuth tokens live in the OS keychain.
- OAuth tokens are not stored in SQLite, frontend state, logs, command
  responses, or committed files.
- SQLite stores non-secret account metadata, synced Gmail content needed for
  local analysis, calendar metadata/events, sync state, analysis metadata, and
  calendar write operation status.
- Gmail attachment bytes, raw Gmail API responses, raw RFC822 messages, and
  provider tokens are not stored.
- The Gemini API key is read from the environment by the Rust backend only.
- Raw Gemini prompts and raw model responses are not stored.
- Disconnecting a Google account removes the local account row and deletes the
  associated keychain token.

On macOS, Keychain may prompt before Kairos can read stored OAuth credentials.
Choosing "Always Allow" for the local app binary reduces repeated prompts during
development.

## Development Setup

Prerequisites:

- Rust, installed with [rustup](https://rustup.rs/)
- Node.js 22 or newer
- pnpm 11.0.4, as pinned by `packageManager`
- Xcode Command Line Tools on macOS

Install dependencies:

```bash
pnpm install --frozen-lockfile
```

## Local Configuration

Create a Google OAuth client with application type `Desktop app`, then keep the
credentials in an ignored local env file such as `.env`:

```bash
KAIROS_GOOGLE_CLIENT_ID=your-client-id.apps.googleusercontent.com
KAIROS_GOOGLE_CLIENT_SECRET=your-desktop-client-secret-if-required
GEMINI_API_KEY=your-gemini-api-key
KAIROS_GEMINI_MODEL=gemini-2.5-flash-lite
KAIROS_GEMINI_DEBUG_OUTPUT=0
```

`KAIROS_GEMINI_MODEL` is optional. If omitted, Kairos uses
the backend default in `src-tauri/src/ai.rs`, currently
`gemini-2.5-flash-lite`. Review Google's Gemini model documentation before
changing this default for a release.

Set `KAIROS_GEMINI_DEBUG_OUTPUT=1` only for local debugging. It prints parsed
Gemini analysis JSON and token usage to the backend console after each
successful email request. The log does not include prompts, API keys, OAuth
tokens, or raw provider responses, but it can include model-generated action
titles and source excerpts derived from email content.

Load local env vars before starting the app:

```bash
set -a
source .env
set +a
pnpm tauri dev
```

Requested Google scopes:

- `openid`
- `email`
- `profile`
- `https://www.googleapis.com/auth/gmail.readonly`
- `https://www.googleapis.com/auth/calendar.calendarlist.readonly`
- `https://www.googleapis.com/auth/calendar.events`

If an older connected Google account is missing a required scope, reconnect the
account from the dashboard.

Never commit `.env`, real OAuth credentials, Gemini API keys, access tokens,
refresh tokens, or keychain payloads.

## Common Commands

Run the desktop app:

```bash
pnpm tauri dev
```

Run frontend checks:

```bash
pnpm run check
pnpm test
pnpm run build
```

Run Rust checks:

```bash
cargo fmt --manifest-path src-tauri/Cargo.toml -- --check
cargo clippy --manifest-path src-tauri/Cargo.toml -- -D warnings
cargo test --manifest-path src-tauri/Cargo.toml
```

## Backend Debug CLI

Kairos includes a Rust CLI for testing backend flows without launching the
Tauri webview. It uses the real app SQLite database and OS keychain by default,
so commands can exercise the same OAuth, Gmail, Gemini, Calendar, and approval
paths as the desktop app.

Show help:

```bash
cargo run --manifest-path src-tauri/Cargo.toml --bin kairos-debug -- --help
```

Use `--json` for agent-friendly output:

```bash
cargo run --manifest-path src-tauri/Cargo.toml --bin kairos-debug -- db summary --json
cargo run --manifest-path src-tauri/Cargo.toml --bin kairos-debug -- accounts list --json
```

Load `.env` before commands that need Google or Gemini credentials:

```bash
set -a && source .env && set +a
cargo run --manifest-path src-tauri/Cargo.toml --bin kairos-debug -- accounts check-token --account-id <account-id> --json
cargo run --manifest-path src-tauri/Cargo.toml --bin kairos-debug -- gmail sync --account-id <account-id> --scope inbox --json
cargo run --manifest-path src-tauri/Cargo.toml --bin kairos-debug -- gmail analyze --account-id <account-id> --limit 5 --json
cargo run --manifest-path src-tauri/Cargo.toml --bin kairos-debug -- calendar sync --account-id <account-id> --json
```

Use an isolated database instead of the real app DB with either `--db-path` or
`KAIROS_DB_PATH`:

```bash
cargo run --manifest-path src-tauri/Cargo.toml --bin kairos-debug -- --db-path /tmp/kairos-debug.db db summary --json
```

Write actions are guarded. Disconnecting accounts, approving pending actions,
or declining pending actions requires `--yes`:

```bash
cargo run --manifest-path src-tauri/Cargo.toml --bin kairos-debug -- pending list --json
cargo run --manifest-path src-tauri/Cargo.toml --bin kairos-debug -- pending approve --action-id <task-action-id> --yes --json
cargo run --manifest-path src-tauri/Cargo.toml --bin kairos-debug -- pending approve --action-id <event-action-id> --calendar-target <account-id>::<calendar-id> --yes --json
cargo run --manifest-path src-tauri/Cargo.toml --bin kairos-debug -- pending approve --action-id <event-action-id> --title "Edited title" --start 2026-05-06T14:00:00Z --end 2026-05-06T15:00:00Z --location "Room 1" --calendar-target <account-id>::<calendar-id> --allow-conflicts --yes --json
```

The CLI must never print OAuth tokens, refresh tokens, keychain payloads,
Gemini API keys, raw prompts, or raw provider API payloads.

Build the desktop app:

```bash
pnpm tauri build
```

On macOS, build output is written under
`src-tauri/target/release/bundle/`.

## Architecture

Kairos uses Tauri to keep provider API calls, SQLite access, background work,
Gemini calls, and secure token handling in Rust. The Svelte frontend renders the
dashboard and calls Rust commands through Tauri.

```text
src/                     SvelteKit frontend
src/routes/+page.svelte  Main dashboard
src-tauri/src/           Rust backend
src-tauri/src/ai.rs      Gemini analysis client and Gmail analysis pipeline
src-tauri/src/calendar.rs
                         Google Calendar sync, writes, and conflict checks
src-tauri/src/commands.rs
                         Tauri command handlers
src-tauri/src/db.rs      SQLite setup and migrations
src-tauri/src/email.rs   Gmail sync, MIME parsing, and provider email storage
src-tauri/src/oauth.rs   Google OAuth, keychain storage, token refresh
src-tauri/src/scheduler.rs
                         Background Gmail polling
```

SQLite data is stored in the platform app-data directory for
`com.shuaiting.kairos`.

Calendar approval writes are recorded in `provider_write_operations` before the
Google write is attempted. Successful writes store the provider event id/link;
failed writes store a short error message and leave the pending action
reviewable.

## Manual Smoke Test

1. Load `.env` and start the app with `pnpm tauri dev`.
2. Connect or reconnect Google so Gmail and Calendar scopes are granted.
3. Sync Gmail and confirm recent messages appear.
4. Sync calendars and confirm local calendar context appears.
5. Click **Analyze Gmail**.
6. Confirm scheduling email creates pending actions and newsletters/noise are
   skipped.
7. Edit a pending event title, start/end time, location, and calendar target,
   then approve it into a writable Google Calendar and verify the edited values
   appear in Google Calendar.
8. Create or pick a pending event that overlaps synced calendar context. Confirm
   the first approval attempt is blocked by a conflict warning, then choose the
   explicit approve-anyway path and verify the event is written.
9. Inspect SQLite only if needed to confirm secrets, raw model responses, raw
   provider responses, and attachment bytes are absent.

## Release Process

The project currently uses alpha prereleases. Before merging or tagging a
release, run:

```bash
pnpm install --frozen-lockfile
cargo fmt --manifest-path src-tauri/Cargo.toml -- --check
cargo clippy --manifest-path src-tauri/Cargo.toml -- -D warnings
cargo test --manifest-path src-tauri/Cargo.toml
pnpm run check
pnpm test
pnpm run build
pnpm tauri build
```

After validation, bump versions in:

- `package.json`
- `src-tauri/Cargo.toml`
- `src-tauri/Cargo.lock`
- `src-tauri/tauri.conf.json`

Then tag and publish a GitHub prerelease with the generated DMG attached.

## Roadmap

Near-term work:

- Harden Gemini Gmail analysis prompts, canonicalization, and live progress
  feedback.
- Add explicit retry/reprocess controls for failed analysis rows.
- Add Gmail archiving after adding a Gmail modify scope.
- Add automatic/background LLM analysis behind an explicit user setting.
- Add Microsoft OAuth, Outlook mail sync, and Microsoft Calendar support.

Longer-term work:

- Cross-account scheduling intelligence.
- Time-slot suggestions and user preference learning.
- Attachment deadline extraction.
- Native notifications, tray badges, autostart, signing, and notarisation.

See [IMPLEMENTATION_PLAN.md](IMPLEMENTATION_PLAN.md) and [FEATURES.md](FEATURES.md)
for the broader product plan.

## Contributing

This repository is in early solo-development mode. Keep changes small, focused,
and easy to review. Run the most relevant checks before handing off a change,
make atomic commits, and do not commit secrets or generated local credentials.

## License

MIT
