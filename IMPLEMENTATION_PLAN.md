# Kairos Implementation Plan

Updated: 2026-05-08

## Current Status

Latest prerelease: `v0.5.0-alpha.1`.

Active branch: `feature/gemini-llm-engine`, targeting `v0.6.0-alpha.1`.

Kairos is an alpha desktop sidecar that turns email context into reviewable
scheduling actions. The current foundation is Google-first:

1. Manual local email intake can create deterministic pending actions.
2. Google accounts can be connected with OAuth 2.0 + PKCE.
3. OAuth tokens are stored in the OS keychain, not SQLite.
4. Gmail can sync readonly data into local SQLite, including parsed bodies,
   headers, labels, sync state, and attachment metadata.
5. Google Calendar can sync local context and receive approved event writes.
6. The active Gemini iteration analyzes synced Gmail rows into pending actions.

Still out of scope for the current alpha:

- Outlook and Microsoft Graph.
- Gmail archiving or inbox mutation.
- Automatic/background LLM analysis.
- Attachment content download or document parsing.
- Production OAuth verification, code signing, notarisation, and auto-update.

## Product Rule

Kairos may prepare actions, but the user stays in control. Provider calendar
writes require explicit approval unless a future settings/rules iteration adds
opt-in automation.

## Technical Principles

- Keep provider API calls, token refresh, secure storage, SQLite writes,
  background work, calendar writes, and Gemini calls in Rust.
- Keep the Svelte frontend focused on rendering state and invoking Tauri
  commands.
- Store secrets only in the OS keychain or local environment variables.
- Do not store raw provider API responses, raw Gemini prompts, raw Gemini
  responses, OAuth tokens, refresh tokens, or API keys.
- Prefer bounded, inspectable local state over hidden background behavior.
- Make changes in small, atomic commits.

## Shipped Foundation

### Stage 1: Desktop MVP

Status: complete.

- Tauri v2 app with SvelteKit/Svelte 5 frontend and Rust backend.
- SQLite app data store via `sqlx`.
- Manual email input, deterministic extraction, pending action review, local
  approval/decline, and local schedule persistence.
- CI checks for frontend and Rust.

### Stage 2: Google Account Connection

Status: complete for Google. Microsoft remains future work.

- Google OAuth Authorization Code + PKCE loopback flow.
- Google account metadata in SQLite.
- OAuth token JSON in the OS keychain.
- Token refresh helper.
- Connect, reconnect, list, and disconnect commands.
- Account status in the dashboard.

### Stage 3: Gmail Ingestion

Status: complete for Gmail in `v0.5.0-alpha.1`. Outlook remains future work.

- Manual Gmail sync and background Inbox polling.
- Initial bounded sync plus `historyId` incremental sync.
- Stored Gmail metadata, body text, optional HTML body, headers, labels,
  internal date, size estimate, and attachment metadata.
- Cross-account deduplication by `Message-ID` when present.
- Sync state and errors surfaced in the Accounts panel.
- No attachment bytes, raw Gmail API responses, raw RFC822 messages, or inbox
  mutations.

### Stage 4: Google Calendar Integration

Status: complete for Google in `v0.4.0-alpha.1`, with safer approval UX and
write tracking added after `v0.5.0-alpha.1`. Microsoft remains future work.

- Calendar list sync using calendar-list readonly scope.
- Rolling local event sync window.
- Writable-calendar selection for event approval.
- Edit-before-approve for pending event/task actions.
- Approved event actions can create conservative Google Calendar events.
- Local conflict warnings for busy overlapping events.
- Durable `provider_write_operations` rows track pending, succeeded, and failed
  calendar create attempts without storing raw provider responses.
- No attendees, conference details, attachment data, or raw calendar API
  responses are stored.

## Active Iteration: Stage 5.1 Gemini Gmail Analysis

Target release: `v0.6.0-alpha.1`.

Default model: `gemini-2.5-flash-lite`.

Reasoning: Google currently documents `gemini-2.5-flash-lite` as the stable
Flash-Lite model with structured outputs and a 1M input token limit. The
`KAIROS_GEMINI_MODEL` override remains available for local testing of preview
models such as `gemini-3-flash-preview`.

### In Scope

- Add required `GEMINI_API_KEY`.
- Add optional `KAIROS_GEMINI_MODEL`.
- Implement a Rust Gemini REST client using `reqwest` and structured JSON
  output.
- Add per-provider-email analysis state.
- Let pending actions originate from either manual source emails or synced
  provider emails.
- Add `analyze_gmail_account(account_id, limit?) -> GmailAnalysisResult`.
- Analyze newest unprocessed Gmail rows only.
- Default and maximum analysis batch size: 25 emails.
- Include bounded Gmail content, local date/time/timezone, and local Google
  Calendar context in the prompt.
- Create validated `event` and `task` pending actions from Gemini output.
- Mark nonscheduling, newsletter, or noise messages as skipped.
- Mark malformed output or invalid action fields as failed.
- Add dashboard **Analyze Gmail** controls and analysis status.
- Keep approvals manual; existing event approvals can write to Google Calendar.

### Out Of Scope

- Gmail archiving. This requires a future Gmail modify scope.
- Automatic/background LLM processing.
- All-mailbox LLM backfill.
- Attachment content analysis.
- Smart replies, email drafting, or inbox UI.
- Microsoft/Outlook analysis.
- Raw prompt/response persistence.

### Exit Criteria

- A synced Gmail message can create a provider-linked pending action.
- Already analyzed/skipped provider emails are not reprocessed by default.
- Nonscheduling email is skipped without creating a pending action.
- Failed analysis records a visible error and creates no pending action.
- Manual local email actions still work.
- No Gemini API key, OAuth token, raw prompt, raw model response, raw provider
  response, or attachment bytes are stored.
- Rust tests, Clippy, frontend checks, frontend tests, production frontend
  build, and Tauri build pass before release.

## Next Recommended Iteration

After `v0.6.0-alpha.1`, the next useful slice is **Stage 5.2: Analysis
Reliability And Review UX**.

Suggested scope:

- Add retry/reprocess controls for failed or skipped analysis rows.
- Add richer review context for Gmail-derived actions without exposing full raw
  provider payloads.
- Add edit-before-approve for pending event/task fields.
- Add a user-visible cost/privacy setting before enabling background LLM
  analysis.
- Add Gmail archive/done support only after adding and reviewing the required
  Gmail modify scope.
- Add fixtures for real-world scheduling, newsletter, notification, and noisy
  email examples.

Do not start Outlook/Microsoft Graph until the Google-first pipeline has one
stable release with manual analysis, manual review, and calendar approval
working end to end.

## Later Stages

### Stage 6: Dashboard And Approval Polish

- Edit pending actions before approval.
- Show clearer source context for provider-derived actions.
- Add notification and tray badge support.
- Add better loading, empty, and error states.
- Add end-to-end tests around sync, analysis, review, and calendar write.

### Stage 7: Scheduling Intelligence

- Suggest time slots for tasks using local calendar context.
- Respect working hours, buffers, focus preferences, and overloaded days.
- Add daily briefing once the LLM pipeline is reliable and bounded.

### Stage 8: Preferences And Rules

- Persist working hours, default calendars, meeting durations, buffers, and
  notification preferences.
- Add explicit user rules for routing, suppressing, or auto-approving narrow
  action classes.
- Add learning only after transparent rule controls exist.

### Stage 9: Attachment And Document Intelligence

- Download attachment content only after explicit product and privacy review.
- Extract text from supported document formats.
- Analyze bounded extracted text for scheduling-relevant deadlines and events.
- Keep attachment bytes out of persistent storage unless a future design
  explicitly changes that.

### Stage 10: Packaging And Distribution

- Code signing and notarisation.
- Auto-update.
- Autostart.
- Onboarding.
- Longer-running stability and idle resource tests.
- Windows/Linux evaluation after macOS alpha stabilizes.

## Risk Register

| Risk | Impact | Mitigation |
|---|---|---|
| OAuth verification for sensitive/restricted Google scopes is slow | Blocks external testers | Keep alpha in test mode; start verification before public beta. |
| Gemini model names and preview availability change | Runtime failures or cost drift | Default to a documented stable model; keep `KAIROS_GEMINI_MODEL` override; review docs before releases. |
| LLM output is malformed or overconfident | Bad pending actions | Validate all structured output; mark failures visibly; keep approval manual. |
| LLM costs scale unexpectedly | Budget overrun | Manual-first analysis, max 25 emails per run, future account-level caps before background analysis. |
| Background Gmail sync hits provider rate limits | Missed or delayed ingestion | Use `historyId` incremental sync and bounded fallback resync. |
| Calendar writes partially succeed | Duplicate or inconsistent local state | Use deterministic provider event ids for approved actions and fail before marking local approval complete. |
| Keychain prompts interrupt development | Poor local UX | Document "Always Allow"; keep token reads centralized so prompts are explainable. |
| Stored email bodies increase local privacy risk | Sensitive local data exposure | Keep data local, avoid raw provider payloads, document storage clearly, and add retention controls before beta. |

## References

- [Gemini model guide](https://ai.google.dev/gemini-api/docs/models)
- [Gemini generateContent API](https://ai.google.dev/api/generate-content)
- [Gemini structured outputs](https://ai.google.dev/gemini-api/docs/structured-output)
- [Gmail messages API](https://developers.google.com/workspace/gmail/api/reference/rest/v1/users.messages)
- [Gmail history API](https://developers.google.com/workspace/gmail/api/reference/rest/v1/users.history/list)
- [Google Calendar API](https://developers.google.com/calendar/api/v3/reference)
