<script lang="ts">
  import { invoke } from "@tauri-apps/api/core";
  import { listen, type UnlistenFn } from "@tauri-apps/api/event";
  import { onMount } from "svelte";

  const GOOGLE_CALENDAR_LIST_SCOPE =
    "https://www.googleapis.com/auth/calendar.calendarlist.readonly";
  const GOOGLE_CALENDAR_EVENTS_SCOPE = "https://www.googleapis.com/auth/calendar.events";
  const GOOGLE_GMAIL_READONLY_SCOPE = "https://www.googleapis.com/auth/gmail.readonly";

  type PendingAction = {
    id: number;
    emailId: number | null;
    providerEmailId: number | null;
    kind: "event" | "task";
    title: string;
    summary: string;
    startAt: string | null;
    endAt: string | null;
    deadlineAt: string | null;
    location: string | null;
    sourceExcerpt: string;
    status: string;
    createdAt: string;
  };

  type ScheduleItem = {
    id: number;
    actionId: number;
    kind: "event" | "task";
    title: string;
    startAt: string;
    endAt: string;
    location: string | null;
    sourceExcerpt: string;
    createdAt: string;
    provider: "google" | null;
    providerAccountId: number | null;
    providerCalendarId: string | null;
    providerEventId: string | null;
    providerEventLink: string | null;
  };

  type SourceEmailSummary = {
    id: number;
    sender: string;
    subject: string;
    sourceExcerpt: string;
    createdAt: string;
  };

  type ProviderEmailSummary = {
    id: number;
    accountId: number;
    provider: "google";
    providerMessageId: string;
    providerThreadId: string;
    sender: string;
    subject: string;
    snippet: string;
    receivedAt: string;
    syncedAt: string;
  };

  type ProviderCalendarSummary = {
    id: number;
    accountId: number;
    provider: "google";
    providerCalendarId: string;
    summary: string;
    timeZone: string | null;
    accessRole: "owner" | "writer" | "reader" | "freeBusyReader" | string;
    primaryCalendar: boolean;
    syncedAt: string;
  };

  type ProviderCalendarEventSummary = {
    id: number;
    accountId: number;
    provider: "google";
    providerCalendarId: string;
    providerEventId: string;
    status: string;
    transparency: string | null;
    summary: string;
    location: string | null;
    startAt: string;
    endAt: string;
    allDay: boolean;
    timeZone: string | null;
    updatedAt: string | null;
    syncedAt: string;
  };

  type ProviderWriteOperationSummary = {
    id: number;
    actionId: number;
    provider: "google";
    providerAccountId: number;
    providerCalendarId: string;
    operationType: "create_event";
    status: "pending" | "succeeded" | "failed";
    providerEventId: string | null;
    providerEventLink: string | null;
    errorMessage: string | null;
    createdAt: string;
    updatedAt: string;
  };

  type DashboardData = {
    pendingActions: PendingAction[];
    schedule: ScheduleItem[];
    recentEmails: SourceEmailSummary[];
    providerEmails: ProviderEmailSummary[];
    gmailSyncStatuses: GmailSyncStatusSummary[];
    gmailAnalysisStatuses: GmailAnalysisStatusSummary[];
    providerCalendars: ProviderCalendarSummary[];
    providerCalendarEvents: ProviderCalendarEventSummary[];
    providerWriteOperations: ProviderWriteOperationSummary[];
  };

  type AccountSummary = {
    id: number;
    provider: "google";
    providerAccountId: string;
    email: string;
    displayName: string | null;
    scopes: string;
    connectedAt: string;
    tokenExpiresAt: string | null;
  };

  type GmailSyncScope = "inbox" | "allEmail";
  type GmailSyncStateScope = "inbox" | "all_email";
  type GmailSyncMode = "manual" | "background";
  type GmailSyncCursorStatus = "initialized" | "incremental" | "reset";

  type GmailSyncResult = {
    accountId: number;
    scope: GmailSyncScope;
    syncMode: GmailSyncMode;
    cursorStatus: GmailSyncCursorStatus;
    messagesFetched: number;
    messagesInserted: number;
    messagesUpdated: number;
    messagesSkippedDuplicates: number;
    messagesStored: number;
    syncedAt: string;
  };

  type GmailSyncStatusSummary = {
    accountId: number;
    provider: "google";
    scope: GmailSyncStateScope;
    currentHistoryId: string | null;
    lastSuccessfulSyncAt: string | null;
    lastAttemptedSyncAt: string | null;
    lastError: string | null;
    lastSyncMode: GmailSyncMode | null;
    backgroundEnabled: boolean;
  };

  type GmailAnalysisStatusSummary = {
    accountId: number;
    unprocessedCount: number;
    analyzedCount: number;
    skippedCount: number;
    failedCount: number;
    lastAnalyzedAt: string | null;
    lastError: string | null;
  };

  type GmailAnalysisResult = {
    accountId: number;
    model: string;
    emailsConsidered: number;
    analyzed: number;
    skipped: number;
    failed: number;
    actionsCreated: number;
    analyzedAt: string;
    stoppedReason: string | null;
  };

  type GmailAnalysisProgressStatus = "analyzed" | "skipped" | "failed" | "stopped" | "completed";

  type GmailAnalysisActionSummary = {
    kind: "event" | "task" | string;
    title: string;
    startAt: string | null;
    endAt: string | null;
    deadlineAt: string | null;
    location: string | null;
  };

  type GmailAnalysisRunningTotals = {
    emailsConsidered: number;
    analyzed: number;
    skipped: number;
    failed: number;
    actionsCreated: number;
  };

  type GmailAnalysisProgressEvent = {
    runId: string;
    accountId: number;
    providerEmailId: number | null;
    sender: string | null;
    subject: string | null;
    receivedAt: string | null;
    status: GmailAnalysisProgressStatus;
    decision: string | null;
    category: string | null;
    reason: string | null;
    confidence: number | null;
    actionSummaries: GmailAnalysisActionSummary[];
    actionsCreated: number;
    error: string | null;
    totals: GmailAnalysisRunningTotals;
  };

  type CalendarTarget = {
    accountId: number;
    providerCalendarId: string;
  };

  type CalendarSyncResult = {
    accountId: number;
    calendarsSynced: number;
    calendarsRead: number;
    eventsStored: number;
    timeMin: string;
    timeMax: string;
    syncedAt: string;
  };

  type CalendarConflict = {
    id: number;
    accountId: number;
    providerCalendarId: string;
    calendarSummary: string;
    eventSummary: string;
    startAt: string;
    endAt: string;
    allDay: boolean;
  };

  type ApproveActionInput = {
    actionId: number;
    title: string;
    kind: PendingAction["kind"];
    startAt: string | null;
    endAt: string | null;
    deadlineAt: string | null;
    location: string | null;
    summary: string | null;
    calendarTarget: CalendarTarget | null;
    allowConflicts: boolean;
  };

  type ApproveActionOutput = {
    status: "approved" | "conflict";
    dashboard: DashboardData;
    conflicts: CalendarConflict[];
    message: string | null;
  };

  type PendingActionDraft = {
    title: string;
    startAt: string;
    endAt: string;
    deadlineAt: string;
    location: string;
    summary: string;
  };

  let dashboard = $state<DashboardData>({
    pendingActions: [],
    schedule: [],
    recentEmails: [],
    providerEmails: [],
    gmailSyncStatuses: [],
    gmailAnalysisStatuses: [],
    providerCalendars: [],
    providerCalendarEvents: [],
    providerWriteOperations: [],
  });
  let accounts = $state<AccountSummary[]>([]);
  let googleAccounts = $derived(accounts.filter((account) => account.provider === "google"));
  let writableCalendars = $derived(dashboard.providerCalendars.filter(isWritableCalendar));
  let sender = $state("alex@example.com");
  let subject = $state("Coffee");
  let body = $state("Let's meet Thursday 3pm at Costa Coffee on Strand.");
  let isBusy = $state(false);
  let isAccountBusy = $state(false);
  let syncingAccountId = $state<number | null>(null);
  let syncingCalendarAccountId = $state<number | null>(null);
  let analyzingGmailAccountId = $state<number | null>(null);
  let activeAnalysisRunId = $state<string | null>(null);
  let analysisFeed = $state<GmailAnalysisProgressEvent[]>([]);
  let gmailSyncScope = $state<GmailSyncScope>("inbox");
  let selectedCalendarByActionId = $state<Record<number, string>>({});
  let calendarConflictsByActionId = $state<Record<number, CalendarConflict[]>>({});
  let actionDraftsById = $state<Record<number, PendingActionDraft>>({});
  let conflictOverrideByActionId = $state<Record<number, boolean>>({});
  let errorMessage = $state<string | null>(null);
  let notice = $state<string | null>(null);

  onMount(() => {
    void refresh();
  });

  async function refresh() {
    try {
      const [dashboardData, accountData] = await Promise.all([
        invoke<DashboardData>("load_dashboard"),
        invoke<AccountSummary[]>("list_accounts"),
      ]);

      dashboard = dashboardData;
      accounts = accountData;
      applyPendingActionDrafts(dashboardData);
      applyDefaultCalendarSelections(dashboardData);
      await refreshConflictWarnings(dashboardData);
    } catch (error) {
      errorMessage = messageFrom(error);
    }
  }

  async function analyzeEmail() {
    isBusy = true;
    errorMessage = null;
    notice = null;

    try {
      const created = await invoke<PendingAction[]>("analyze_email", {
        input: {
          sender,
          subject,
          body,
          receivedAt: null,
        },
      });

      await refresh();
      notice =
        created.length === 0
          ? "No scheduling action detected."
          : `Created ${created.length} pending action${created.length === 1 ? "" : "s"}.`;
    } catch (error) {
      errorMessage = messageFrom(error);
    } finally {
      isBusy = false;
    }
  }

  async function approveAction(action: PendingAction) {
    isBusy = true;
    errorMessage = null;
    notice = null;

    try {
      const input = approveInputForAction(
        action,
        Boolean(conflictOverrideByActionId[action.id]),
      );
      const output = await invoke<ApproveActionOutput>("approve_action", { input });

      dashboard = output.dashboard;
      applyPendingActionDrafts(output.dashboard);
      applyDefaultCalendarSelections(output.dashboard);

      if (output.status === "conflict") {
        calendarConflictsByActionId = {
          ...calendarConflictsByActionId,
          [action.id]: output.conflicts,
        };
        conflictOverrideByActionId = {
          ...conflictOverrideByActionId,
          [action.id]: true,
        };
        errorMessage =
          output.message ||
          "Calendar conflicts were found. Review them and approve again only if the overlap is intentional.";
        return;
      }

      conflictOverrideByActionId = omitRecordKey(conflictOverrideByActionId, action.id);
      await refreshConflictWarnings(output.dashboard);
      notice =
        output.message ||
        (action.kind === "task"
          ? "Local task approved."
          : input.calendarTarget
            ? "Action approved in Google Calendar."
            : "Action approved.");
    } catch (error) {
      errorMessage = messageFrom(error);
    } finally {
      isBusy = false;
    }
  }

  async function declineAction(actionId: number) {
    isBusy = true;
    errorMessage = null;
    notice = null;

    try {
      dashboard = await invoke<DashboardData>("decline_action", { actionId });
      applyPendingActionDrafts(dashboard);
      applyDefaultCalendarSelections(dashboard);
      await refreshConflictWarnings(dashboard);
      notice = "Action declined.";
    } catch (error) {
      errorMessage = messageFrom(error);
    } finally {
      isBusy = false;
    }
  }

  async function resetDemoData() {
    isBusy = true;
    errorMessage = null;
    notice = null;

    try {
      dashboard = await invoke<DashboardData>("reset_demo_data");
      applyPendingActionDrafts(dashboard);
      applyDefaultCalendarSelections(dashboard);
      await refreshConflictWarnings(dashboard);
      notice = "Local data cleared.";
    } catch (error) {
      errorMessage = messageFrom(error);
    } finally {
      isBusy = false;
    }
  }

  async function connectGoogle() {
    isAccountBusy = true;
    errorMessage = null;
    notice = null;

    try {
      const account = await invoke<AccountSummary>("connect_google_account");

      await refresh();
      notice = `Connected ${account.email}.`;
    } catch (error) {
      errorMessage = messageFrom(error);
    } finally {
      isAccountBusy = false;
    }
  }

  async function disconnectGoogle(accountId: number) {
    isAccountBusy = true;
    errorMessage = null;
    notice = null;

    try {
      accounts = await invoke<AccountSummary[]>("disconnect_google_account", { accountId });
      await refresh();
      notice = "Google account disconnected.";
    } catch (error) {
      errorMessage = messageFrom(error);
    } finally {
      isAccountBusy = false;
    }
  }

  async function syncGmail(accountId: number) {
    syncingAccountId = accountId;
    errorMessage = null;
    notice = null;

    try {
      const result = await invoke<GmailSyncResult>("sync_gmail_account", {
        accountId,
        scope: gmailSyncScope,
      });

      await refresh();
      notice = `Synced ${result.messagesStored} Gmail messages from ${gmailSyncScopeLabel(result.scope)} (${result.messagesInserted} new, ${result.messagesUpdated} updated, ${result.messagesSkippedDuplicates} duplicate${result.messagesSkippedDuplicates === 1 ? "" : "s"} skipped; ${gmailCursorStatusLabel(result.cursorStatus)}).`;
    } catch (error) {
      errorMessage = messageFrom(error);
    } finally {
      syncingAccountId = null;
    }
  }

  async function syncGoogleCalendars(accountId: number) {
    syncingCalendarAccountId = accountId;
    errorMessage = null;
    notice = null;

    try {
      const result = await invoke<CalendarSyncResult>("sync_google_calendars", {
        accountId,
      });

      await refresh();
      notice = `Synced ${result.eventsStored} calendar events across ${result.calendarsRead} readable calendars.`;
    } catch (error) {
      errorMessage = messageFrom(error);
    } finally {
      syncingCalendarAccountId = null;
    }
  }

  async function analyzeGmail(accountId: number) {
    const runId = createRunId();
    let unlisten: UnlistenFn | null = null;

    analyzingGmailAccountId = accountId;
    activeAnalysisRunId = runId;
    analysisFeed = [];
    errorMessage = null;
    notice = null;

    try {
      unlisten = await listen<GmailAnalysisProgressEvent>("gmail-analysis-progress", (event) => {
        const progress = event.payload;

        if (progress.runId !== runId) {
          return;
        }

        analysisFeed = mergeAnalysisProgress(analysisFeed, progress);

        if (progress.actionsCreated > 0) {
          void refresh();
        }
      });
      const result = await invoke<GmailAnalysisResult>("analyze_gmail_account", {
        accountId,
        limit: 25,
        runId,
      });

      await refresh();
      notice = `Analyzed ${result.emailsConsidered} Gmail messages with ${result.model}: ${result.actionsCreated} actions created, ${result.skipped} skipped, ${result.failed} failed.${result.stoppedReason ? ` ${result.stoppedReason}` : ""}`;
    } catch (error) {
      errorMessage = messageFrom(error);
    } finally {
      unlisten?.();
      analyzingGmailAccountId = null;
      if (activeAnalysisRunId === runId) {
        activeAnalysisRunId = null;
      }
    }
  }

  function loadDeadlineSample() {
    sender = "maya@example.com";
    subject = "Budget review";
    body = "Please submit the budget review by March 28th.";
  }

  function messageFrom(error: unknown) {
    return error instanceof Error ? error.message : String(error);
  }

  function createRunId() {
    return globalThis.crypto?.randomUUID?.() ?? `gmail-analysis-${Date.now()}`;
  }

  function mergeAnalysisProgress(
    feed: GmailAnalysisProgressEvent[],
    progress: GmailAnalysisProgressEvent,
  ) {
    const next = [...feed];

    if (progress.providerEmailId === null) {
      next.push(progress);
      return next.slice(-30);
    }

    const index = next.findIndex((entry) => entry.providerEmailId === progress.providerEmailId);

    if (index === -1) {
      next.push(progress);
    } else {
      next[index] = progress;
    }

    return next.slice(-30);
  }

  function formatDateTime(value: string | null) {
    if (!value) {
      return "Unscheduled";
    }

    const date = new Date(value);

    if (Number.isNaN(date.getTime())) {
      return value;
    }

    return new Intl.DateTimeFormat(undefined, {
      weekday: "short",
      month: "short",
      day: "numeric",
      hour: "numeric",
      minute: "2-digit",
    }).format(date);
  }

  function formatSyncDateTime(value: string | null, emptyLabel: string) {
    return value ? formatDateTime(value) : emptyLabel;
  }

  function actionTime(action: PendingAction) {
    if (action.kind === "event") {
      return `${formatDateTime(action.startAt)} - ${formatTime(action.endAt)}`;
    }

    return action.deadlineAt ? `Due ${formatDateTime(action.deadlineAt)}` : "No deadline";
  }

  function approveButtonLabel(action: PendingAction) {
    if (action.kind === "event" && hasConflictOverride(action)) {
      return "Approve anyway";
    }

    if (action.kind === "task") {
      return "Approve local task";
    }

    return calendarTargetForAction(action) ? "Approve in Google Calendar" : "Approve";
  }

  function formatTime(value: string | null) {
    if (!value) {
      return "";
    }

    const date = new Date(value);

    if (Number.isNaN(date.getTime())) {
      return value;
    }

    return new Intl.DateTimeFormat(undefined, {
      hour: "numeric",
      minute: "2-digit",
    }).format(date);
  }

  function scopeSummary(scopes: string) {
    const values = scopes.split(/\s+/).filter(Boolean);
    const labels: string[] = [];

    if (values.includes("email") || values.includes("profile") || values.includes("openid")) {
      labels.push("Profile");
    }

    if (values.includes(GOOGLE_GMAIL_READONLY_SCOPE)) {
      labels.push("Gmail read");
    }

    if (values.includes("https://www.googleapis.com/auth/calendar.events")) {
      labels.push("Calendar events");
    }

    if (values.includes(GOOGLE_CALENDAR_LIST_SCOPE)) {
      labels.push("Calendar list");
    }

    return labels.length > 0 ? labels.join(", ") : "No scopes recorded";
  }

  function hasGoogleScope(account: AccountSummary, scope: string) {
    return account.scopes.split(/\s+/).includes(scope);
  }

  function needsCalendarReconnect(account: AccountSummary) {
    return (
      !hasGoogleScope(account, GOOGLE_CALENDAR_LIST_SCOPE) ||
      !hasGoogleScope(account, GOOGLE_CALENDAR_EVENTS_SCOPE)
    );
  }

  function gmailSyncScopeLabel(scope: GmailSyncScope | GmailSyncStateScope | string) {
    return scope === "allEmail" || scope === "all_email" ? "All email" : "Inbox";
  }

  function gmailCursorStatusLabel(status: GmailSyncCursorStatus) {
    if (status === "reset") {
      return "cursor reset";
    }

    if (status === "initialized") {
      return "cursor initialized";
    }

    return "incremental cursor";
  }

  function gmailSyncModeLabel(mode: GmailSyncMode | null) {
    if (mode === "background") {
      return "Background";
    }

    if (mode === "manual") {
      return "Manual";
    }

    return "None";
  }

  function analysisStatusLabel(status: GmailAnalysisProgressStatus) {
    if (status === "analyzed") {
      return "Analyzed";
    }

    if (status === "skipped") {
      return "Skipped";
    }

    if (status === "failed") {
      return "Failed";
    }

    if (status === "stopped") {
      return "Stopped";
    }

    return "Completed";
  }

  function analysisStatusClass(status: GmailAnalysisProgressStatus) {
    if (status === "failed" || status === "stopped") {
      return "text-red-700";
    }

    if (status === "skipped") {
      return "text-zinc-600";
    }

    if (status === "completed") {
      return "text-emerald-700";
    }

    return "text-zinc-900";
  }

  function categoryLabel(category: string | null) {
    return category ? category.replaceAll("_", " ") : "";
  }

  function progressSubject(progress: GmailAnalysisProgressEvent) {
    if (progress.status === "completed") {
      return "Analysis completed";
    }

    if (progress.status === "stopped") {
      return "Analysis stopped";
    }

    return progress.subject || "(No subject)";
  }

  function actionSummaryText(action: GmailAnalysisActionSummary) {
    if (action.kind === "event") {
      return `${action.title} · ${formatDateTime(action.startAt)} - ${formatTime(action.endAt)}`;
    }

    return `${action.title} · ${action.deadlineAt ? `Due ${formatDateTime(action.deadlineAt)}` : "No deadline"}`;
  }

  function gmailStatusesForAccount(accountId: number) {
    return dashboard.gmailSyncStatuses
      .filter((status) => status.accountId === accountId)
      .sort((left, right) => Number(left.scope === "all_email") - Number(right.scope === "all_email"));
  }

  function gmailAnalysisStatusForAccount(accountId: number) {
    return dashboard.gmailAnalysisStatuses.find((status) => status.accountId === accountId) ?? null;
  }

  function accountWorkBusy() {
    return (
      isAccountBusy ||
      syncingAccountId !== null ||
      syncingCalendarAccountId !== null ||
      analyzingGmailAccountId !== null
    );
  }

  function syncScopeButtonClass(scope: GmailSyncScope) {
    const base =
      "rounded px-2 py-1.5 text-sm font-medium transition disabled:opacity-50";

    return gmailSyncScope === scope
      ? `${base} bg-zinc-950 text-white`
      : `${base} text-zinc-600 hover:bg-zinc-100`;
  }

  function isWritableCalendar(calendar: ProviderCalendarSummary) {
    return calendar.accessRole === "owner" || calendar.accessRole === "writer";
  }

  function calendarsForAccount(accountId: number) {
    return dashboard.providerCalendars.filter((calendar) => calendar.accountId === accountId);
  }

  function writableCalendarCount(accountId: number) {
    return calendarsForAccount(accountId).filter(isWritableCalendar).length;
  }

  function calendarSummaryForEvent(event: ProviderCalendarEventSummary) {
    return (
      dashboard.providerCalendars.find(
        (calendar) =>
          calendar.accountId === event.accountId &&
          calendar.providerCalendarId === event.providerCalendarId,
      )?.summary ?? event.providerCalendarId
    );
  }

  function calendarOptionKey(calendar: ProviderCalendarSummary) {
    return `${calendar.accountId}::${calendar.providerCalendarId}`;
  }

  function defaultWritableCalendar(calendars: ProviderCalendarSummary[]) {
    return (
      calendars.find((calendar) => calendar.primaryCalendar && isWritableCalendar(calendar)) ??
      calendars.find(isWritableCalendar) ??
      null
    );
  }

  function applyPendingActionDrafts(data: DashboardData) {
    const nextDrafts: Record<number, PendingActionDraft> = {};
    const nextOverrides: Record<number, boolean> = {};

    for (const action of data.pendingActions) {
      nextDrafts[action.id] = actionDraftsById[action.id] ?? draftFromAction(action);

      if (conflictOverrideByActionId[action.id]) {
        nextOverrides[action.id] = true;
      }
    }

    actionDraftsById = nextDrafts;
    conflictOverrideByActionId = nextOverrides;
  }

  function draftFromAction(action: PendingAction): PendingActionDraft {
    return {
      title: action.title,
      startAt: dateTimeInputValue(action.startAt),
      endAt: dateTimeInputValue(action.endAt),
      deadlineAt: dateTimeInputValue(action.deadlineAt),
      location: action.location ?? "",
      summary: action.summary,
    };
  }

  function draftForAction(action: PendingAction): PendingActionDraft {
    return actionDraftsById[action.id] ?? draftFromAction(action);
  }

  function updateActionDraft(action: PendingAction, patch: Partial<PendingActionDraft>) {
    actionDraftsById = {
      ...actionDraftsById,
      [action.id]: {
        ...draftForAction(action),
        ...patch,
      },
    };

    if ("startAt" in patch || "endAt" in patch || "deadlineAt" in patch) {
      conflictOverrideByActionId = omitRecordKey(conflictOverrideByActionId, action.id);
      void refreshConflictWarning(action);
    }
  }

  function approveInputForAction(
    action: PendingAction,
    allowConflicts: boolean,
  ): ApproveActionInput {
    const draft = draftForAction(action);

    return {
      actionId: action.id,
      title: draft.title,
      kind: action.kind,
      startAt: action.kind === "event" ? dateTimeInputToIso(draft.startAt) : null,
      endAt: action.kind === "event" ? dateTimeInputToIso(draft.endAt) : null,
      deadlineAt:
        action.kind === "task"
          ? dateTimeInputToIso(draft.deadlineAt || draft.startAt)
          : dateTimeInputToIso(draft.deadlineAt),
      location: trimmedOrNull(draft.location),
      summary: trimmedOrNull(draft.summary),
      calendarTarget: action.kind === "event" ? calendarTargetForAction(action) : null,
      allowConflicts,
    };
  }

  function applyDefaultCalendarSelections(data: DashboardData) {
    const defaultCalendar = defaultWritableCalendar(data.providerCalendars);
    const nextSelections: Record<number, string> = {};

    for (const action of data.pendingActions) {
      if (action.kind !== "event") {
        continue;
      }

      const current = selectedCalendarByActionId[action.id];
      nextSelections[action.id] =
        current && calendarTargetFromKey(current) ? current : defaultCalendar ? calendarOptionKey(defaultCalendar) : "";
    }

    selectedCalendarByActionId = nextSelections;
  }

  function selectedCalendarValue(action: PendingAction) {
    return selectedCalendarByActionId[action.id] ?? "";
  }

  function updateSelectedCalendar(actionId: number, value: string) {
    selectedCalendarByActionId = {
      ...selectedCalendarByActionId,
      [actionId]: value,
    };
  }

  function calendarTargetForAction(action: PendingAction): CalendarTarget | null {
    return calendarTargetFromKey(selectedCalendarValue(action));
  }

  function calendarTargetFromKey(value: string): CalendarTarget | null {
    const [accountId, providerCalendarId] = value.split("::");
    const parsedAccountId = Number(accountId);

    if (!Number.isInteger(parsedAccountId) || providerCalendarId.trim().length === 0) {
      return null;
    }

    const calendar = dashboard.providerCalendars.find(
      (candidate) =>
        candidate.accountId === parsedAccountId &&
        candidate.providerCalendarId === providerCalendarId &&
        isWritableCalendar(candidate),
    );

    return calendar ? { accountId: parsedAccountId, providerCalendarId } : null;
  }

  function conflictsForAction(action: PendingAction) {
    return calendarConflictsByActionId[action.id] ?? [];
  }

  function latestFailedWriteForAction(action: PendingAction) {
    return (
      dashboard.providerWriteOperations.find(
        (operation) => operation.actionId === action.id && operation.status === "failed",
      ) ?? null
    );
  }

  function hasConflictOverride(action: PendingAction) {
    return Boolean(conflictOverrideByActionId[action.id]);
  }

  async function refreshConflictWarning(action: PendingAction) {
    if (action.kind !== "event") {
      return;
    }

    const draft = draftForAction(action);
    const startAt = dateTimeInputToIso(draft.startAt);
    const endAt = dateTimeInputToIso(draft.endAt);

    if (!startAt || !endAt) {
      calendarConflictsByActionId = omitRecordKey(calendarConflictsByActionId, action.id);
      return;
    }

    try {
      const conflicts = await invoke<CalendarConflict[]>("check_calendar_conflicts", {
        startAt,
        endAt,
      });

      calendarConflictsByActionId = {
        ...calendarConflictsByActionId,
        [action.id]: conflicts,
      };
    } catch {
      calendarConflictsByActionId = omitRecordKey(calendarConflictsByActionId, action.id);
    }
  }

  async function refreshConflictWarnings(data: DashboardData) {
    const eventActions = data.pendingActions.filter((action) => action.kind === "event");
    const entries = await Promise.all(
      eventActions.map(async (action) => {
        const draft = actionDraftsById[action.id] ?? draftFromAction(action);
        const startAt = dateTimeInputToIso(draft.startAt);
        const endAt = dateTimeInputToIso(draft.endAt);

        if (!startAt || !endAt) {
          return [action.id, []] as const;
        }

        const conflicts = await invoke<CalendarConflict[]>("check_calendar_conflicts", {
          startAt,
          endAt,
        });

        return [action.id, conflicts] as const;
      }),
    );

    calendarConflictsByActionId = Object.fromEntries(entries);
  }

  function dateTimeInputValue(value: string | null) {
    if (!value) {
      return "";
    }

    const date = new Date(value);

    if (Number.isNaN(date.getTime())) {
      return "";
    }

    const year = date.getFullYear();
    const month = String(date.getMonth() + 1).padStart(2, "0");
    const day = String(date.getDate()).padStart(2, "0");
    const hour = String(date.getHours()).padStart(2, "0");
    const minute = String(date.getMinutes()).padStart(2, "0");

    return `${year}-${month}-${day}T${hour}:${minute}`;
  }

  function dateTimeInputToIso(value: string) {
    const trimmed = value.trim();

    if (!trimmed) {
      return null;
    }

    const date = new Date(trimmed);

    return Number.isNaN(date.getTime()) ? trimmed : date.toISOString();
  }

  function trimmedOrNull(value: string) {
    const trimmed = value.trim();

    return trimmed.length > 0 ? trimmed : null;
  }

  function omitRecordKey<T>(record: Record<number, T>, key: number) {
    const { [key]: _removed, ...rest } = record;

    return rest;
  }
</script>

<svelte:head>
  <title>Kairos</title>
</svelte:head>

<main class="min-h-screen bg-zinc-100 text-zinc-950">
  <header class="border-b border-zinc-200 bg-white">
    <div class="mx-auto flex max-w-7xl items-center justify-between gap-4 px-5 py-4">
      <div class="min-w-0">
        <h1 class="text-xl font-semibold tracking-normal">Kairos</h1>
        <p class="text-sm text-zinc-500">Local approval loop</p>
      </div>
      <div class="flex items-center gap-2">
        <button
          class="rounded-md border border-zinc-300 px-3 py-2 text-sm font-medium text-zinc-700 hover:bg-zinc-50 disabled:opacity-50"
          type="button"
          disabled={isBusy || accountWorkBusy()}
          onclick={refresh}
        >
          Refresh
        </button>
        <button
          class="rounded-md border border-zinc-300 px-3 py-2 text-sm font-medium text-zinc-700 hover:bg-zinc-50 disabled:opacity-50"
          type="button"
          disabled={isBusy || accountWorkBusy()}
          onclick={resetDemoData}
        >
          Clear
        </button>
      </div>
    </div>
  </header>

  <div class="mx-auto grid max-w-7xl gap-4 px-5 py-5 lg:grid-cols-[minmax(280px,0.9fr)_minmax(0,1.15fr)_minmax(280px,0.85fr)]">
    <section class="min-w-0 rounded-lg border border-zinc-200 bg-white">
      <div class="border-b border-zinc-200 px-4 py-3">
        <h2 class="text-sm font-semibold uppercase tracking-normal text-zinc-500">Email Intake</h2>
      </div>
      <form class="space-y-4 p-4" onsubmit={(event) => { event.preventDefault(); void analyzeEmail(); }}>
        <label class="block">
          <span class="mb-1 block text-sm font-medium text-zinc-700">Sender</span>
          <input
            class="w-full rounded-md border border-zinc-300 px-3 py-2 text-sm outline-none focus:border-zinc-900"
            bind:value={sender}
            autocomplete="email"
          />
        </label>

        <label class="block">
          <span class="mb-1 block text-sm font-medium text-zinc-700">Subject</span>
          <input
            class="w-full rounded-md border border-zinc-300 px-3 py-2 text-sm outline-none focus:border-zinc-900"
            bind:value={subject}
          />
        </label>

        <label class="block">
          <span class="mb-1 block text-sm font-medium text-zinc-700">Body</span>
          <textarea
            class="min-h-40 w-full resize-y rounded-md border border-zinc-300 px-3 py-2 text-sm leading-6 outline-none focus:border-zinc-900"
            bind:value={body}
          ></textarea>
        </label>

        <div class="flex flex-wrap items-center gap-2">
          <button
            class="rounded-md bg-zinc-950 px-4 py-2 text-sm font-semibold text-white hover:bg-zinc-800 disabled:opacity-50"
            type="submit"
            disabled={isBusy}
          >
            Analyze
          </button>
          <button
            class="rounded-md border border-zinc-300 px-3 py-2 text-sm font-medium text-zinc-700 hover:bg-zinc-50 disabled:opacity-50"
            type="button"
            disabled={isBusy}
            onclick={loadDeadlineSample}
          >
            Deadline Sample
          </button>
        </div>
      </form>
    </section>

    <section class="min-w-0 rounded-lg border border-zinc-200 bg-white">
      <div class="flex items-center justify-between border-b border-zinc-200 px-4 py-3">
        <h2 class="text-sm font-semibold uppercase tracking-normal text-zinc-500">Pending Actions</h2>
        <span class="rounded-full bg-zinc-100 px-2 py-1 text-xs font-medium text-zinc-600">
          {dashboard.pendingActions.length}
        </span>
      </div>

      <div class="space-y-3 p-4">
        {#if errorMessage}
          <p class="rounded-md border border-red-200 bg-red-50 px-3 py-2 text-sm text-red-700">{errorMessage}</p>
        {/if}

        {#if notice}
          <p class="rounded-md border border-emerald-200 bg-emerald-50 px-3 py-2 text-sm text-emerald-700">{notice}</p>
        {/if}

        {#if analysisFeed.length > 0}
          <section class="rounded-lg border border-zinc-200 bg-zinc-50">
            <div class="flex items-center justify-between gap-3 border-b border-zinc-200 px-3 py-2">
              <h3 class="text-xs font-semibold uppercase tracking-normal text-zinc-500">Analysis feed</h3>
              <span class="text-xs font-medium text-zinc-600">
                {activeAnalysisRunId ? "Running" : "Latest run"}
              </span>
            </div>
            <div class="max-h-72 space-y-2 overflow-y-auto p-3">
              {#each analysisFeed as progress}
                <article class="rounded-md border border-zinc-200 bg-white px-3 py-2 text-sm">
                  <div class="flex items-start justify-between gap-3">
                    <div class="min-w-0">
                      <p class={`text-xs font-semibold uppercase tracking-normal ${analysisStatusClass(progress.status)}`}>
                        {analysisStatusLabel(progress.status)}{progress.category ? ` · ${categoryLabel(progress.category)}` : ""}
                      </p>
                      <h4 class="mt-1 break-words font-semibold text-zinc-900">{progressSubject(progress)}</h4>
                    </div>
                    {#if progress.actionsCreated > 0}
                      <span class="shrink-0 rounded-full bg-emerald-50 px-2 py-1 text-xs font-medium text-emerald-700">
                        {progress.actionsCreated} action{progress.actionsCreated === 1 ? "" : "s"}
                      </span>
                    {/if}
                  </div>

                  {#if progress.sender || progress.receivedAt}
                    <p class="mt-1 break-words text-xs text-zinc-500">
                      {progress.sender || "Unknown sender"}{progress.receivedAt ? ` · ${formatDateTime(progress.receivedAt)}` : ""}
                    </p>
                  {/if}

                  {#if progress.reason}
                    <p class="mt-2 break-words text-sm text-zinc-700">{progress.reason}</p>
                  {/if}

                  {#if progress.error}
                    <p class="mt-2 break-words rounded border border-red-200 bg-red-50 px-2 py-1 text-xs text-red-700">
                      {progress.error}
                    </p>
                  {/if}

                  {#if progress.actionSummaries.length > 0}
                    <div class="mt-2 space-y-1">
                      {#each progress.actionSummaries as action}
                        <p class="break-words rounded bg-zinc-50 px-2 py-1 text-xs text-zinc-700">
                          {actionSummaryText(action)}
                        </p>
                      {/each}
                    </div>
                  {/if}
                </article>
              {/each}
            </div>
          </section>
        {/if}

        {#if dashboard.pendingActions.length === 0}
          <p class="rounded-md border border-dashed border-zinc-300 px-3 py-8 text-center text-sm text-zinc-500">
            No pending actions.
          </p>
        {:else}
          {#each dashboard.pendingActions as action}
            {@const draft = draftForAction(action)}
            {@const conflicts = conflictsForAction(action)}
            {@const failedWrite = latestFailedWriteForAction(action)}
            <article class="rounded-lg border border-zinc-200 p-4">
              <div class="flex min-w-0 items-start justify-between gap-3">
                <div class="min-w-0">
                  <p class="text-xs font-semibold uppercase tracking-normal text-zinc-500">{action.kind}</p>
                  <h3 class="mt-1 break-words text-base font-semibold">{draft.title || "(Untitled)"}</h3>
                </div>
                <span class="shrink-0 rounded-full bg-zinc-100 px-2 py-1 text-xs font-medium text-zinc-600">
                  {formatDateTime(action.createdAt)}
                </span>
              </div>

              <div class="mt-4 grid gap-3">
                <label class="block">
                  <span class="mb-1 block text-sm font-medium text-zinc-700">Title</span>
                  <input
                    class="w-full rounded-md border border-zinc-300 px-3 py-2 text-sm outline-none focus:border-zinc-900"
                    value={draft.title}
                    disabled={isBusy}
                    oninput={(event) => updateActionDraft(action, { title: event.currentTarget.value })}
                  />
                </label>

                {#if action.kind === "event"}
                  <div class="grid gap-3 sm:grid-cols-2">
                    <label class="block">
                      <span class="mb-1 block text-sm font-medium text-zinc-700">Start</span>
                      <input
                        class="w-full rounded-md border border-zinc-300 px-3 py-2 text-sm outline-none focus:border-zinc-900"
                        type="datetime-local"
                        value={draft.startAt}
                        disabled={isBusy}
                        oninput={(event) => updateActionDraft(action, { startAt: event.currentTarget.value })}
                      />
                    </label>
                    <label class="block">
                      <span class="mb-1 block text-sm font-medium text-zinc-700">End</span>
                      <input
                        class="w-full rounded-md border border-zinc-300 px-3 py-2 text-sm outline-none focus:border-zinc-900"
                        type="datetime-local"
                        value={draft.endAt}
                        disabled={isBusy}
                        oninput={(event) => updateActionDraft(action, { endAt: event.currentTarget.value })}
                      />
                    </label>
                  </div>
                {:else}
                  <label class="block">
                    <span class="mb-1 block text-sm font-medium text-zinc-700">Deadline</span>
                    <input
                      class="w-full rounded-md border border-zinc-300 px-3 py-2 text-sm outline-none focus:border-zinc-900"
                      type="datetime-local"
                      value={draft.deadlineAt || draft.startAt}
                      disabled={isBusy}
                      oninput={(event) => updateActionDraft(action, { deadlineAt: event.currentTarget.value })}
                    />
                  </label>
                {/if}

                <label class="block">
                  <span class="mb-1 block text-sm font-medium text-zinc-700">Location</span>
                  <input
                    class="w-full rounded-md border border-zinc-300 px-3 py-2 text-sm outline-none focus:border-zinc-900"
                    value={draft.location}
                    disabled={isBusy}
                    oninput={(event) => updateActionDraft(action, { location: event.currentTarget.value })}
                  />
                </label>

                <div class="rounded-md border border-zinc-200 bg-zinc-50 px-3 py-2 text-sm">
                  <p class="text-xs font-semibold uppercase tracking-normal text-zinc-500">Source</p>
                  <p class="mt-1 break-words text-zinc-700">{action.sourceExcerpt}</p>
                </div>
              </div>

              {#if action.kind === "task"}
                <p class="mt-4 rounded-md border border-zinc-200 bg-zinc-50 px-3 py-2 text-sm text-zinc-700">
                  Local task only; this will not create a Google Calendar event.
                </p>
              {/if}

              {#if action.kind === "event" && writableCalendars.length > 0}
                <label class="mt-4 block">
                  <span class="mb-1 block text-sm font-medium text-zinc-700">Calendar</span>
                  <select
                    class="w-full rounded-md border border-zinc-300 bg-white px-3 py-2 text-sm outline-none focus:border-zinc-900"
                    value={selectedCalendarValue(action)}
                    disabled={isBusy}
                    onchange={(event) =>
                      updateSelectedCalendar(action.id, event.currentTarget.value)}
                  >
                    {#each writableCalendars as calendar}
                      <option value={calendarOptionKey(calendar)}>
                        {calendar.summary}{calendar.primaryCalendar ? " (primary)" : ""}
                      </option>
                    {/each}
                  </select>
                </label>
              {/if}

              {#if failedWrite}
                <div class="mt-4 rounded-md border border-red-200 bg-red-50 px-3 py-2 text-sm text-red-700">
                  <p class="font-semibold">Calendar write failed</p>
                  <p class="mt-1 break-words">{failedWrite.errorMessage || "Google Calendar did not accept the write."}</p>
                  <p class="mt-1 text-xs text-red-600">The action is still pending.</p>
                </div>
              {/if}

              {#if conflicts.length > 0}
                <div class="mt-4 rounded-md border border-amber-200 bg-amber-50 px-3 py-2 text-sm text-amber-800">
                  <p class="font-semibold">Calendar conflict</p>
                  {#each conflicts.slice(0, 2) as conflict}
                    <p class="mt-1 break-words">
                      {conflict.eventSummary} on {conflict.calendarSummary}, {formatDateTime(conflict.startAt)}
                    </p>
                  {/each}
                  {#if hasConflictOverride(action)}
                    <p class="mt-2 text-xs font-medium">Approve anyway will create the event despite this overlap.</p>
                  {/if}
                </div>
              {/if}

              <div class="mt-4 flex flex-wrap gap-2">
                <button
                  class="rounded-md bg-zinc-950 px-3 py-2 text-sm font-semibold text-white hover:bg-zinc-800 disabled:opacity-50"
                  type="button"
                  disabled={isBusy}
                  onclick={() => void approveAction(action)}
                >
                  {approveButtonLabel(action)}
                </button>
                <button
                  class="rounded-md border border-zinc-300 px-3 py-2 text-sm font-medium text-zinc-700 hover:bg-zinc-50 disabled:opacity-50"
                  type="button"
                  disabled={isBusy}
                  onclick={() => void declineAction(action.id)}
                >
                  Decline
                </button>
              </div>
            </article>
          {/each}
        {/if}
      </div>
    </section>

    <aside class="grid min-w-0 gap-4">
      <section class="rounded-lg border border-zinc-200 bg-white">
        <div class="flex items-center justify-between border-b border-zinc-200 px-4 py-3">
          <h2 class="text-sm font-semibold uppercase tracking-normal text-zinc-500">Accounts</h2>
          <span class="rounded-full bg-zinc-100 px-2 py-1 text-xs font-medium text-zinc-600">
            {googleAccounts.length > 0 ? "Google" : "None"}
          </span>
        </div>
        <div class="space-y-3 p-4">
          {#if googleAccounts.length === 0}
            <button
              class="w-full rounded-md bg-zinc-950 px-4 py-2 text-sm font-semibold text-white hover:bg-zinc-800 disabled:opacity-50"
              type="button"
              disabled={accountWorkBusy()}
              onclick={() => void connectGoogle()}
            >
              {isAccountBusy ? "Connecting" : "Connect Google"}
            </button>
          {:else}
            {#each googleAccounts as account}
              <article class="rounded-lg border border-zinc-200 p-3">
                <div class="flex min-w-0 items-start justify-between gap-3">
                  <div class="min-w-0">
                    <p class="text-xs font-semibold uppercase tracking-normal text-emerald-700">Connected</p>
                    <h3 class="mt-1 break-words text-sm font-semibold">
                      {account.displayName || account.email}
                    </h3>
                    {#if account.displayName}
                      <p class="mt-1 break-words text-xs text-zinc-500">{account.email}</p>
                    {/if}
                  </div>
                </div>

                <dl class="mt-3 grid gap-2 text-sm">
                  <div>
                    <dt class="text-zinc-500">Scopes</dt>
                    <dd class="break-words font-medium text-zinc-900">{scopeSummary(account.scopes)}</dd>
                  </div>
                  <div>
                    <dt class="text-zinc-500">Token Expiry</dt>
                    <dd class="font-medium text-zinc-900">{formatDateTime(account.tokenExpiresAt)}</dd>
                  </div>
                  <div>
                    <dt class="text-zinc-500">Calendars</dt>
                    <dd class="font-medium text-zinc-900">
                      {calendarsForAccount(account.id).length} synced, {writableCalendarCount(account.id)} writable
                    </dd>
                  </div>
                </dl>

                {#if hasGoogleScope(account, GOOGLE_GMAIL_READONLY_SCOPE)}
                  <div class="mt-3 rounded-md border border-zinc-200 bg-zinc-50 px-3 py-2">
                    <div class="flex items-center justify-between gap-3">
                      <p class="text-xs font-medium uppercase tracking-normal text-zinc-500">Gmail Sync</p>
                      <span class="text-xs font-medium text-zinc-600">Background enabled</span>
                    </div>

                    {#if gmailStatusesForAccount(account.id).length === 0}
                      <p class="mt-2 text-sm text-zinc-600">Waiting for the first Inbox background sync.</p>
                    {:else}
                      <div class="mt-2 space-y-2">
                        {#each gmailStatusesForAccount(account.id) as status}
                          <div class="rounded-md bg-white px-3 py-2 text-sm">
                            <div class="flex items-center justify-between gap-3">
                              <p class="font-medium text-zinc-900">{gmailSyncScopeLabel(status.scope)}</p>
                              <p class="text-xs text-zinc-500">{gmailSyncModeLabel(status.lastSyncMode)}</p>
                            </div>
                            <dl class="mt-2 grid gap-1 text-xs text-zinc-600">
                              <div class="flex justify-between gap-3">
                                <dt>Last sync</dt>
                                <dd class="text-right text-zinc-900">
                                  {formatSyncDateTime(status.lastSuccessfulSyncAt, "Not synced")}
                                </dd>
                              </div>
                              <div class="flex justify-between gap-3">
                                <dt>Last attempt</dt>
                                <dd class="text-right text-zinc-900">
                                  {formatSyncDateTime(status.lastAttemptedSyncAt, "No attempts")}
                                </dd>
                              </div>
                              <div class="flex justify-between gap-3">
                                <dt>Cursor</dt>
                                <dd class="max-w-36 truncate text-right text-zinc-900">
                                  {status.currentHistoryId || "Not initialized"}
                                </dd>
                              </div>
                            </dl>
                            {#if status.lastError}
                              <p class="mt-2 break-words rounded border border-red-200 bg-red-50 px-2 py-1 text-xs text-red-700">
                                {status.lastError}
                              </p>
                            {/if}
                          </div>
                        {/each}
                      </div>
                    {/if}
                  </div>

                  <div class="mt-3 rounded-md border border-zinc-200 bg-zinc-50 px-3 py-2">
                    <div class="flex items-center justify-between gap-3">
                      <p class="text-xs font-medium uppercase tracking-normal text-zinc-500">Gemini Analysis</p>
                      {#if gmailAnalysisStatusForAccount(account.id)}
                        <span class="text-xs font-medium text-zinc-600">
                          {gmailAnalysisStatusForAccount(account.id)?.unprocessedCount ?? 0} queued
                        </span>
                      {:else}
                        <span class="text-xs font-medium text-zinc-600">No Gmail rows</span>
                      {/if}
                    </div>

                    {#if gmailAnalysisStatusForAccount(account.id)}
                      <dl class="mt-2 grid gap-1 text-xs text-zinc-600">
                        <div class="flex justify-between gap-3">
                          <dt>Analyzed</dt>
                          <dd class="text-right text-zinc-900">
                            {gmailAnalysisStatusForAccount(account.id)?.analyzedCount ?? 0}
                          </dd>
                        </div>
                        <div class="flex justify-between gap-3">
                          <dt>Skipped</dt>
                          <dd class="text-right text-zinc-900">
                            {gmailAnalysisStatusForAccount(account.id)?.skippedCount ?? 0}
                          </dd>
                        </div>
                        <div class="flex justify-between gap-3">
                          <dt>Failed</dt>
                          <dd class="text-right text-zinc-900">
                            {gmailAnalysisStatusForAccount(account.id)?.failedCount ?? 0}
                          </dd>
                        </div>
                        <div class="flex justify-between gap-3">
                          <dt>Last analysis</dt>
                          <dd class="text-right text-zinc-900">
                            {formatSyncDateTime(gmailAnalysisStatusForAccount(account.id)?.lastAnalyzedAt ?? null, "Not analyzed")}
                          </dd>
                        </div>
                      </dl>
                      {#if gmailAnalysisStatusForAccount(account.id)?.lastError}
                        <p class="mt-2 break-words rounded border border-red-200 bg-red-50 px-2 py-1 text-xs text-red-700">
                          {gmailAnalysisStatusForAccount(account.id)?.lastError}
                        </p>
                      {/if}
                    {:else}
                      <p class="mt-2 text-sm text-zinc-600">Sync Gmail before running Gemini analysis.</p>
                    {/if}
                  </div>
                {/if}

                {#if needsCalendarReconnect(account)}
                  <p class="mt-3 rounded-md border border-amber-200 bg-amber-50 px-3 py-2 text-sm text-amber-800">
                    Reconnect Google to grant calendar access.
                  </p>
                {/if}

                <div class="mt-3">
                  <p class="mb-2 text-xs font-medium uppercase tracking-normal text-zinc-500">Sync Source</p>
                  <div class="grid grid-cols-2 rounded-md border border-zinc-200 bg-zinc-50 p-1">
                    <button
                      class={syncScopeButtonClass("inbox")}
                      type="button"
                      aria-pressed={gmailSyncScope === "inbox"}
                      disabled={accountWorkBusy()}
                      onclick={() => (gmailSyncScope = "inbox")}
                    >
                      Inbox
                    </button>
                    <button
                      class={syncScopeButtonClass("allEmail")}
                      type="button"
                      aria-pressed={gmailSyncScope === "allEmail"}
                      disabled={accountWorkBusy()}
                      onclick={() => (gmailSyncScope = "allEmail")}
                    >
                      All email
                    </button>
                  </div>
                </div>

                <div class="mt-3 flex flex-wrap gap-2">
                  <button
                    class="rounded-md border border-zinc-300 px-3 py-2 text-sm font-medium text-zinc-700 hover:bg-zinc-50 disabled:opacity-50"
                    type="button"
                    disabled={accountWorkBusy()}
                    onclick={() => void disconnectGoogle(account.id)}
                  >
                    Disconnect
                  </button>
                  {#if needsCalendarReconnect(account)}
                    <button
                      class="rounded-md border border-zinc-300 px-3 py-2 text-sm font-medium text-zinc-700 hover:bg-zinc-50 disabled:opacity-50"
                      type="button"
                      disabled={accountWorkBusy()}
                      onclick={() => void connectGoogle()}
                    >
                      {isAccountBusy ? "Reconnecting" : "Reconnect Google"}
                    </button>
                  {:else}
                    <button
                      class="rounded-md border border-zinc-300 px-3 py-2 text-sm font-medium text-zinc-700 hover:bg-zinc-50 disabled:opacity-50"
                      type="button"
                      disabled={accountWorkBusy()}
                      onclick={() => void syncGoogleCalendars(account.id)}
                    >
                      {syncingCalendarAccountId === account.id ? "Syncing" : "Sync Calendars"}
                    </button>
                  {/if}
                  <button
                    class="rounded-md bg-zinc-950 px-3 py-2 text-sm font-semibold text-white hover:bg-zinc-800 disabled:opacity-50"
                    type="button"
                    disabled={accountWorkBusy()}
                    onclick={() => void syncGmail(account.id)}
                  >
                    {syncingAccountId === account.id ? "Syncing" : "Sync Gmail"}
                  </button>
                  {#if hasGoogleScope(account, GOOGLE_GMAIL_READONLY_SCOPE)}
                    <button
                      class="rounded-md bg-zinc-950 px-3 py-2 text-sm font-semibold text-white hover:bg-zinc-800 disabled:opacity-50"
                      type="button"
                      disabled={accountWorkBusy()}
                      onclick={() => void analyzeGmail(account.id)}
                    >
                      {analyzingGmailAccountId === account.id ? "Analyzing" : "Analyze Gmail"}
                    </button>
                  {/if}
                </div>
              </article>
            {/each}
          {/if}
        </div>
      </section>

      <section class="rounded-lg border border-zinc-200 bg-white">
        <div class="flex items-center justify-between border-b border-zinc-200 px-4 py-3">
          <h2 class="text-sm font-semibold uppercase tracking-normal text-zinc-500">Synced Calendar</h2>
          <span class="rounded-full bg-zinc-100 px-2 py-1 text-xs font-medium text-zinc-600">
            {dashboard.providerCalendarEvents.length}
          </span>
        </div>
        <div class="space-y-3 p-4">
          {#if dashboard.providerCalendarEvents.length === 0}
            <p class="rounded-md border border-dashed border-zinc-300 px-3 py-8 text-center text-sm text-zinc-500">
              No synced calendar events.
            </p>
          {:else}
            {#each dashboard.providerCalendarEvents as event}
              <article class="rounded-lg border border-zinc-200 p-3">
                <p class="text-xs font-semibold uppercase tracking-normal text-zinc-500">
                  {calendarSummaryForEvent(event)}
                </p>
                <h3 class="mt-1 break-words text-sm font-semibold">{event.summary}</h3>
                <p class="mt-2 text-sm text-zinc-700">
                  {event.allDay ? "All day" : formatDateTime(event.startAt)}
                </p>
                {#if event.location}
                  <p class="mt-1 break-words text-sm text-zinc-500">{event.location}</p>
                {/if}
              </article>
            {/each}
          {/if}
        </div>
      </section>

      <section class="rounded-lg border border-zinc-200 bg-white">
        <div class="border-b border-zinc-200 px-4 py-3">
          <h2 class="text-sm font-semibold uppercase tracking-normal text-zinc-500">Local Schedule</h2>
        </div>
        <div class="space-y-3 p-4">
          {#if dashboard.schedule.length === 0}
            <p class="rounded-md border border-dashed border-zinc-300 px-3 py-8 text-center text-sm text-zinc-500">
              No approved items.
            </p>
          {:else}
            {#each dashboard.schedule as item}
              <article class="rounded-lg border border-zinc-200 p-3">
                <p class="text-xs font-semibold uppercase tracking-normal text-zinc-500">{item.kind}</p>
                <h3 class="mt-1 break-words text-sm font-semibold">{item.title}</h3>
                <p class="mt-2 text-sm text-zinc-700">{formatDateTime(item.startAt)}</p>
                {#if item.location}
                  <p class="mt-1 break-words text-sm text-zinc-500">{item.location}</p>
                {/if}
                {#if item.provider === "google" && item.providerEventLink}
                  <a
                    class="mt-2 inline-block break-words text-sm font-medium text-zinc-900 underline underline-offset-2"
                    href={item.providerEventLink}
                    target="_blank"
                    rel="noreferrer"
                  >
                    Open in Google Calendar
                  </a>
                {/if}
              </article>
            {/each}
          {/if}
        </div>
      </section>

      <section class="rounded-lg border border-zinc-200 bg-white">
        <div class="border-b border-zinc-200 px-4 py-3">
          <h2 class="text-sm font-semibold uppercase tracking-normal text-zinc-500">Recent Sources</h2>
        </div>
        <div class="space-y-3 p-4">
          {#if dashboard.recentEmails.length === 0}
            <p class="rounded-md border border-dashed border-zinc-300 px-3 py-8 text-center text-sm text-zinc-500">
              No source emails.
            </p>
          {:else}
            {#each dashboard.recentEmails as email}
              <article class="rounded-lg border border-zinc-200 p-3">
                <h3 class="break-words text-sm font-semibold">{email.subject || "(No subject)"}</h3>
                <p class="mt-1 break-words text-xs text-zinc-500">{email.sender}</p>
                <p class="mt-2 line-clamp-3 break-words text-sm text-zinc-700">{email.sourceExcerpt}</p>
              </article>
            {/each}
          {/if}
        </div>
      </section>

      <section class="rounded-lg border border-zinc-200 bg-white">
        <div class="flex items-center justify-between border-b border-zinc-200 px-4 py-3">
          <h2 class="text-sm font-semibold uppercase tracking-normal text-zinc-500">Synced Gmail</h2>
          <span class="rounded-full bg-zinc-100 px-2 py-1 text-xs font-medium text-zinc-600">
            {dashboard.providerEmails.length}
          </span>
        </div>
        <div class="space-y-3 p-4">
          {#if dashboard.providerEmails.length === 0}
            <p class="rounded-md border border-dashed border-zinc-300 px-3 py-8 text-center text-sm text-zinc-500">
              No synced Gmail.
            </p>
          {:else}
            {#each dashboard.providerEmails as email}
              <article class="rounded-lg border border-zinc-200 p-3">
                <h3 class="break-words text-sm font-semibold">{email.subject || "(No subject)"}</h3>
                <p class="mt-1 break-words text-xs text-zinc-500">{email.sender || "Unknown sender"}</p>
                <p class="mt-1 text-xs text-zinc-500">{formatDateTime(email.receivedAt)}</p>
                <p class="mt-2 line-clamp-3 break-words text-sm text-zinc-700">{email.snippet}</p>
              </article>
            {/each}
          {/if}
        </div>
      </section>
    </aside>
  </div>
</main>
