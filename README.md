# Kairos

Kairos is an alpha-stage desktop sidecar for turning email context into
calendar-ready actions. It is designed to work alongside Gmail, Outlook, Google
Calendar, and Microsoft Calendar instead of replacing them.

The current alpha proves the local approval workflow and secure Google account
foundation. It can connect a Google account, manually sync recent Gmail
metadata, detect simple scheduling signals from manually entered email text, and
let the user approve or decline local schedule items.

## Current Status

Latest prerelease: [v0.3.0-alpha.1](https://github.com/shuaiting-li/kairos/releases/tag/v0.3.0-alpha.1)

Kairos is not production-ready. The current build is intended for local
development, security review, and early product validation.

Implemented:

- Manual email intake in the desktop app.
- Deterministic local extraction for basic meetings and deadlines.
- Pending action review with approve and decline flows.
- Local SQLite persistence for source emails, pending actions, and approved
  schedule items.
- Google OAuth account connection with Authorization Code + PKCE loopback flow.
- Secure Google token storage in the OS keychain.
- Manual Gmail read-only sync for connected Google accounts.
- Gmail sync source selection: Inbox by default, or All email.
- Gmail metadata/snippet storage and recent synced Gmail display.

Not implemented yet:

- Background Gmail polling.
- Outlook or Microsoft account connection.
- Gmail body ingestion, attachments, or raw API response storage.
- Claude-backed extraction from synced provider email.
- Google Calendar or Microsoft Calendar reads/writes.
- Calendar conflict detection.
- Multi-account routing or account switching in scheduling flows.

## Product Direction

The intended product is a sidecar AI secretary:

1. Read email context from connected provider accounts.
2. Identify meetings, deadlines, tasks, and scheduling intent.
3. Present suggested actions for user approval.
4. Write approved events or tasks back to native calendars.

The core rule is that Kairos should prepare actions, but the user stays in
control. Calendar writes should require approval unless the user explicitly
configures otherwise in a future version.

## Privacy And Security

Kairos currently keeps provider integrations intentionally narrow.

- OAuth tokens are stored in the OS keychain.
- Tokens are not stored in SQLite, frontend state, logs, command responses, or
  committed files.
- SQLite stores non-secret Google account metadata such as provider, Google
  subject ID, email, scopes, token expiry, and keychain lookup key.
- Gmail sync stores message metadata and snippets only:
  sender, subject, snippet, Gmail message ID, Gmail thread ID, received time,
  and sync time.
- Gmail full bodies, attachments, raw API responses, access tokens, and refresh
  tokens are not stored.
- Disconnecting a Google account removes the local account row and deletes the
  associated keychain token.

On macOS, Keychain may prompt before Kairos can read stored OAuth credentials.
Choosing "Always Allow" for the local app binary reduces repeated prompts during
development.

## Installation

For end users testing the current macOS alpha, download the DMG from the latest
GitHub prerelease:

- [Kairos releases](https://github.com/shuaiting-li/kairos/releases)

The current release asset is built for Apple Silicon macOS.

## Development Setup

### Prerequisites

- Rust, installed with [rustup](https://rustup.rs/)
- Node.js 22 or newer
- pnpm 11.0.4, as pinned by `packageManager`
- Xcode Command Line Tools on macOS

Install dependencies:

```bash
pnpm install --frozen-lockfile
```

### Google OAuth For Local Testing

Create a Google OAuth client with application type `Desktop app`, then provide
the credentials through local environment variables:

```bash
KAIROS_GOOGLE_CLIENT_ID=your-client-id.apps.googleusercontent.com
```

`KAIROS_GOOGLE_CLIENT_SECRET` is required for some Google Desktop OAuth clients.
Add it to your local `.env` with the client secret value when your client
requires it. Keep these values in an ignored local file such as `.env`; never
commit real OAuth credentials.

Before running the app locally:

```bash
set -a
source .env
set +a
pnpm tauri dev
```

Required Google scopes are requested during connection:

- `openid`
- `email`
- `profile`
- `https://www.googleapis.com/auth/gmail.readonly`
- `https://www.googleapis.com/auth/calendar.events`

Calendar events scope is requested now so the connected account is ready for the
future calendar-write iteration. The current alpha does not write calendar
events.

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

Build the desktop app:

```bash
pnpm tauri build
```

On macOS, the build outputs an `.app` bundle and `.dmg` installer under
`src-tauri/target/release/bundle/`.

## Architecture

Kairos uses Tauri to keep provider API calls, SQLite access, and secure token
handling in Rust. The Svelte frontend renders the dashboard and calls Rust
commands through Tauri.

```text
src/                     SvelteKit frontend
src/routes/+page.svelte  Main dashboard
src-tauri/src/           Rust backend
src-tauri/src/commands.rs
                         Tauri command handlers
src-tauri/src/db.rs      SQLite setup and migrations
src-tauri/src/oauth.rs   Google OAuth, keychain token storage, token refresh
src-tauri/src/email.rs   Gmail metadata sync and provider email persistence
src-tauri/src/extractor.rs
                         Local deterministic scheduling extraction
```

SQLite data is stored in the platform app-data directory for
`com.shuaiting.kairos`.

## Release Process

The project currently uses alpha prereleases:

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

- Pagination or expanded browsing for synced Gmail rows.
- Background Gmail polling with explicit sync state.
- Claude-backed extraction from synced email metadata and selected content.
- Calendar read/write integration after approval.
- Microsoft OAuth and Graph support.

Longer-term work:

- Cross-account scheduling intelligence.
- Conflict detection and time-slot suggestions.
- Attachment deadline extraction.
- User preference learning.

See [IMPLEMENTATION_PLAN.md](IMPLEMENTATION_PLAN.md) and [FEATURES.md](FEATURES.md)
for the broader product plan.

## Contributing

This repository is in early solo-development mode. Keep changes small, focused,
and easy to review. Run the most relevant checks before handing off a change, and
do not commit secrets or generated local credentials.

## License

MIT
