import { supportsAssistant } from "./lib/agents.ts";
import { lazy, memo, Suspense, useCallback, useDeferredValue, useEffect, useLayoutEffect, useMemo, useRef, useState, type ComponentProps } from "react";
import { flushSync } from "react-dom";
import { listen } from "@tauri-apps/api/event";
import { Group as PanelGroup, Panel, usePanelRef } from "react-resizable-panels";
import { Dialog } from "radix-ui";

import { Appearance, applyAppearance, applyFontFamily, getThemeTransitionOrigin, listenForSystemAppearanceChange, resolveAppearance, startThemeTransition, type ColorTheme, type ThemePreferences } from "./lib/appearance.ts";
import { applyAppIcon, type AppIcon } from "./lib/app-icon.ts";
import { ALL_AGENT_FILTER, AppPage, assertRuntimeEventPayload, AsyncStatus, COLLAPSED_SIDEBAR_SIZE, configDisplayName, DaemonCommandError, DaemonErrorCode, DOMAIN_KEYS, DOMAIN_NAV_ITEMS, DesktopUpdateStatus, hookDisplayName, ProjectScopeFilter, promptDisplayName, RuntimeDomainKey, SessionResumeErrorAction, SessionResumeErrorCode, SessionResumeOutcomeStatus, SessionResumeTarget, SIDEBAR_SIZE, SkillChangeCommand, SkillVisibility, TauriCommand, UPDATE_AVAILABLE_EVENT, UpdateCheckStatus, agentIdentityKey, dialogCopy, formatSessionTitle, formatUserPath, friendlyAgent, hookItemsFromRows, hookSearchText, isConcreteAgent, isTauriRuntime, isVisibleAgent, logger, mcpDisplayName, mcpRowKey, navItems, normalizeSessionSkillLink, persistSidebarFilters, promptPreview, promptTitleFromBody, readCachedSidebarFilters, ruleSearchText, ruleTitle, selectProjectScopeView, sessionAppDeepLink, sessionExternalKey, sessionIdentity, sessionLaunchPayload, sessionResumeError, sessionSourceExternalKey, sessionResumeTargetForAgent, sessionTitleValue, skillChangeActionLabel, skillChangeDescription, skillChangeLoadingCopy, skillChangeTitle, skillDisplayName } from "./lib/index.ts";
import type { BundledSkillStatus, DesktopUpdateState, DomainKey, HookRecord, McpRecord, NormalizedSkill, ProjectSummary, SessionRecord, SessionResumeOutcome, TranscriptSearchScopes, UpdateCheckResult } from "./lib/index.ts";
import { sortSidebarSources, type OrderedSidebarSource } from "./lib/sidebar-sources.ts";
import { mcpColumns } from "./lib/tableColumns.tsx";
import { PlaceholderView } from "./components/shared/PlaceholderView.tsx";
import { DialogLoadingFallback } from "./components/shared/DialogLoadingFallback.tsx";
import { DialogActionButton } from "./components/shared/DialogActionButton.tsx";
import { DialogApplyButton } from "./components/shared/DialogApplyButton.tsx";
import { DialogShell } from "./components/shared/DialogShell.tsx";
import { DialogStatefulButton } from "./components/shared/DialogStatefulButton.tsx";
import { LoadingState } from "./components/shared/LoadingState.tsx";
import { AssistantOrb } from "./components/shared/AssistantOrb.tsx";
import { CommandPalette, type CommandPaletteItem, type CommandPaletteScope } from "./components/shared/CommandPalette.tsx";
import { Sidebar } from "./components/shared/Sidebar.tsx";
import { Toast } from "./components/shared/Toast.tsx";
import type { RawDomainRow, RawSkillRecord, SkillInstallResult, WrapperArgs } from "./lib/index.ts";
import { ConfigView } from "./views/ConfigView.tsx";
import { DataListView } from "./views/McpView.tsx";
import { HooksView } from "./views/HooksView.tsx";
import { PromptsView } from "./views/PromptsView.tsx";
import { RulesView } from "./views/RulesView.tsx";
import { SessionsView } from "./views/SessionsView.tsx";
import { SkillsView } from "./views/SkillsView.tsx";
import { SettingsView } from "./features/settings/SettingsView.tsx";
import { SkillEditorView } from "./features/skills/SkillEditorView.tsx";
import { OverviewView } from "./views/OverviewView.tsx";
import "./features/skills/ConfirmSkillChangesDialog.css";
import { desktopStore, selectSessionListStatus, SessionListStatus, useDesktopStore, type AgentTargetOption, type SkillIndexStatus } from "./store/desktop-store.ts";
import { selectCatalogView } from "./controllers/catalog-controller.ts";
import { selectOverviewCounts, selectOverviewHookReviewCount, selectOverviewSkillUpdateCount } from "./controllers/overview-controller.ts";
import { normalizeSessionRows } from "./controllers/session-controller.ts";
import {
  applySkillChange,
  applySkillChangeIfAvailable,
  checkForUpdates as checkForUpdatesCommand,
  deletePrompts as deletePromptsCommand,
  deleteHook as deleteHookCommand,
  deleteHooks as deleteHooksCommand,
  deleteRules as deleteRulesCommand,
  dismissBundledSkillPrompt as dismissBundledSkillPromptCommand,
  invokeAgentsList,
  invokeAnalyticsRevision,
  invokeDomainList,
  invokeProjectList,
  invokeSessionSkillLinks,
  invokeSessionList,
  invokeSessionSearch,
  invokeSessionProjectList,
  inferSessionResumeTarget,
  installBundledSkill as installBundledSkillCommand,
  installCli,
  installUpdate as installUpdateCommand,
  loadSessionTranscript,
  loadSessionTranscriptLocator,
  openUrl,
  probeMcp as probeMcpCommand,
  readBundledSkillStatus,
  readSkillTargets,
  readSettings,
  readSkillIndexStatus as readSkillIndexStatusCommand,
  runSkillIndex as runSkillIndexCommand,
  searchSessionTranscript,
  previewSkillChange,
  previewSkillChangeIfAvailable,
  requestSkillUpdates,
  resumeSessionInTerminal,
  setSessionArchived as setSessionArchivedCommand,
  SkillUpdateCheckState,
  reviewHook as reviewHookCommand,
  savePrompt as savePromptCommand,
  setHookEnabled as setHookEnabledCommand,
  setHooksEnabled as setHooksEnabledCommand,
  setMcpEnabled as setMcpEnabledCommand,
  setMcpEnabledMany as setMcpEnabledManyCommand,
} from "./lib/runtime-gateway.ts";
import { applySkillChangeAndCommit, commitHookCommandResult, commitMcpCommandResult, commitRuleCommandResult, commitSkillChangeResult, commitSkillRows, commitSkillVisibilityResult, createSkillCatalogRuntime, createSnapshotMutationRuntime } from "./lib/runtime-workflows.ts";
import type { SnapshotMutationRuntime } from "./lib/runtime-workflows.ts";
import type { SkillChangeArgs, SkillChangeResponse } from "./lib/runtime-gateway.ts";
import { singleFlight, singleFlightKey } from "./lib/single-flight.ts";
import { useSessionRuntimeController } from "./controllers/session-runtime-controller.ts";
import { ASSISTANT_PAGE_ROW_LIMIT, buildAssistantContext, truncateAssistantText } from "./lib/assistant.ts";

const MemoSidebar = memo(Sidebar) as typeof Sidebar;
const MemoSkillEditorView = memo(SkillEditorView);
const MemoSkillsView = memo(SkillsView);
const MemoSessionsView = memo(SessionsView);
const MemoPromptsView = memo(PromptsView);
const MemoRulesView = memo(RulesView);
const MemoHooksView = memo(HooksView);
const MemoDataListView = memo(DataListView);
const MemoConfigView = memo(ConfigView);
const MemoSettingsView = memo(SettingsView);

const searchSessionRecords = async (query: string, searchScopes: TranscriptSearchScopes, archiveFilter: "unarchived" | "archived" | "all"): Promise<SessionRecord[]> => (
  normalizeSessionRows(await invokeSessionSearch(query, undefined, searchScopes, archiveFilter))
);

type ViewId = AppPage;

type PaletteLocateRequest = {
  view: ViewId;
  rowId: string;
};

type PaletteConfigRow = {
  path: string;
  label: string;
  agent: string;
  profile?: string | null;
};

const loadConfirmSkillChangesDialog = () => import("./features/skills/ConfirmSkillChangesDialog.tsx");
const loadBundledSkillInstallDialog = () => import("./features/skills/BundledSkillInstallDialog.tsx");
const DIALOG_CLOSE_ANIMATION_MS = 280;

function isStaleSkillUpdatePreviewError(error: unknown): boolean {
  return error instanceof DaemonCommandError && error.code === DaemonErrorCode.Conflict;
}

const ConfirmSkillChangesDialogContent = lazy(() => loadConfirmSkillChangesDialog().then(({ ConfirmSkillChangesDialogContent: component }) => ({ default: component })));
const BundledSkillInstallDialog = lazy(() => loadBundledSkillInstallDialog().then(({ BundledSkillInstallDialog: component }) => ({ default: component })));

function SkillChangeDialogFallbackContent({
  command,
  displayNames,
  onOpenChange,
  onConfirm,
}: {
  command: SkillChangeCommand | null;
  displayNames: string[];
  onOpenChange: (open: boolean) => void;
  onConfirm: () => void;
}) {
  const isDelete = command === SkillChangeCommand.DeleteMany;
  const actionLabel = skillChangeActionLabel(command);
  return (
    <>
      <div className="skillChangeDialogBody">
        <Dialog.Title className="confirmDialogTitle">{skillChangeTitle(command)}</Dialog.Title>
        {isDelete ? (
          <>
            <p id="skill-changes-description" className="confirmDialogDescription">
              {skillChangeDescription(command)}
            </p>
            <div className="deleteConfirmationNames" data-selectable-text>
              {displayNames.map((name) => <span key={name}>{name}</span>)}
            </div>
          </>
        ) : (
          <>
            <p id="skill-changes-description" className="confirmDialogDescription">
              {skillChangeDescription(command)}
            </p>
            <LoadingState className="skillUpdatePreviewLoading" label={skillChangeLoadingCopy.previewLabel} />
          </>
        )}
      </div>
      <div className="confirmDialogActions">
        <DialogActionButton variant="secondary" onClick={() => onOpenChange(false)}>Cancel</DialogActionButton>
        <DialogApplyButton
          label={actionLabel}
          ariaLabel={actionLabel}
          autoFocus={isDelete}
          expandOnFocus={!isDelete}
          onClick={onConfirm}
          disabled={!isDelete}
        />
      </div>
    </>
  );
}

const AUTO_UPDATE_CHECK_INTERVAL_MS = 24 * 60 * 60 * 1000;
const AUTO_UPDATE_LAST_CHECK_KEY = "tendi-update-last-check-at";

function readLastUpdateCheckAt(): number | undefined {
  if (typeof window === "undefined") return undefined;
  try {
    const value = Number(window.localStorage.getItem(AUTO_UPDATE_LAST_CHECK_KEY) ?? 0);
    return Number.isFinite(value) && value > 0 ? value : undefined;
  } catch (error) {
    logger.warn("desktop update check timestamp read failed", { error });
    return undefined;
  }
}

type SkillPreview = SkillChangeResponse;

type PendingSkillChange = {
  command: SkillChangeCommand;
  args: SkillChangeArgs;
  names: string[];
  displayNames: string[];
  preview?: SkillPreview | null;
  previewError?: string;
  applyError?: string;
  onApplied?: () => void;
};

type DomainRow = Record<string, unknown>;

const SESSION_LOAD_ERROR = "Could not load sessions. Try again.";
const SESSION_REFRESH_ERROR = "Could not refresh sessions. Try again.";

function errorMessage(error: unknown): string {
  if (typeof error === "string") return error;
  if (error instanceof Error) return error.message;
  return `${error}`;
}

type SidebarSource = {
  label: string;
  count: number;
};

function sidebarSources(
  targets: AgentTargetOption[],
  discoveredSources: SidebarSource[],
  agents: Record<string, unknown>[],
): SidebarSource[] {
  const installedKeys = new Set(
    agents
      .filter((agent) => agent.installed === true)
      .map((agent) => agentIdentityKey(agent.name)),
  );
  const sourceByKey = new Map(discoveredSources.map((source) => [agentIdentityKey(source.label), source]));
  const seen = new Set<string>();
  const result: OrderedSidebarSource[] = [];

  const add = (label: string, count: number, order: number) => {
    const key = agentIdentityKey(label);
    if (!isConcreteAgent(label) || seen.has(key)) return;
    if (!isVisibleAgent(label)) return;
    seen.add(key);
    const source = sourceByKey.get(key);
    result.push({
      label,
      count: source?.count ?? count,
      installed: installedKeys.has(key) || (source?.count ?? 0) > 0,
      order,
    });
  };

  targets.forEach((target, index) => add(target.displayName, 0, index));
  discoveredSources.forEach((source, index) => add(source.label, source.count, targets.length + index));

  return sortSidebarSources(result);
}

function hookDeleteArgs(hook: HookRecord) {
  return { id: hook.id };
}

function hookSetEnabledArgs(hook: HookRecord, enabled: boolean) {
  return { id: hook.id, enabled };
}

function mcpSetEnabledArgs(server: McpRecord, enabled: boolean) {
  return { id: server.id, enabled };
}

function mcpProbeArgs(server: McpRecord) {
  return { id: server.id };
}

function isDomainKey(value: string): value is DomainKey {
  return (DOMAIN_KEYS as readonly string[]).includes(value);
}

function domainForView(value: ViewId): DomainKey | null {
  if (value === AppPage.SkillDetail) return RuntimeDomainKey.Skills;
  return DOMAIN_NAV_ITEMS.find((item) => item.id === value)?.domain ?? null;
}

function viewForDomain(domain: DomainKey): ViewId {
  const item = DOMAIN_NAV_ITEMS.find((candidate) => candidate.domain === domain);
  if (!item) throw new Error(`No page mapping for domain: ${domain}`);
  return item.id;
}

function isDetailView(value: ViewId): value is typeof AppPage.SkillDetail {
  return value === AppPage.SkillDetail;
}

function readAssistantSelection(): { text: string; content: string[] } {
  if (typeof window === "undefined") return { text: "", content: [] };
  const text = window.getSelection()?.toString().trim() ?? "";
  const selectedRows = Array.from(document.querySelectorAll<HTMLElement>(
    ".dataRow.rowSelected, [aria-selected=\"true\"]",
  ))
    .map((element) => element.innerText.trim() || element.textContent?.trim() || "")
    .filter(Boolean);
  return { text, content: [text, ...selectedRows] };
}

export function App() {
  const catalogs = useDesktopStore((state) => state.catalogs);
  const skillUpdates = useDesktopStore((state) => state.skillUpdates);
  const sessionRefreshError = useDesktopStore((state) => state.sessions.refreshError);
  const workspace = useDesktopStore((state) => state.workspace);
  const appSettings = useDesktopStore((state) => state.settings);
  const data = catalogs.data;
  const projects = workspace.projects;
  const sessionProjects = workspace.sessionProjects;
  const {
    appearance,
    themePreferences,
    fontFamily,
    appIcon,
    terminal,
    editor,
    additionalSessionRoots,
    developerMode,
    configProfiles,
    missingSessionProjectPolicy,
    sessionResumeTarget,
  } = appSettings.values;
  const agentTargets = catalogs.agentTargets;
  const loadingDomains = catalogs.loadingDomains;
  const domainErrors = catalogs.errors;
  const domainRetryRevision = catalogs.retryRevision;
  const checkingSkillUpdates = skillUpdates.checking;
  const skillUpdateError = skillUpdates.error;
  const skillIndexStatus = skillUpdates.indexStatus;
  const sessionListStatus = useDesktopStore(selectSessionListStatus);
  const sessionListError = sessionListStatus === SessionListStatus.Error ? SESSION_LOAD_ERROR : "";
  const [view, setView] = useState<ViewId>(AppPage.Overview);
  const [commandPaletteOpen, setCommandPaletteOpen] = useState(false);
  const [commandPaletteScope, setCommandPaletteScope] = useState<CommandPaletteScope>("current");
  const [paletteLocateRequest, setPaletteLocateRequest] = useState<PaletteLocateRequest | null>(null);
  const [paletteConfigRows, setPaletteConfigRows] = useState<PaletteConfigRow[]>([]);
  const [skillFilesChanged, setSkillFilesChanged] = useState<{ id: number; paths: readonly string[] } | null>(null);
  const deferredView = useDeferredValue(view);
  const contentView = isDetailView(view)
    ? view
    : isDetailView(deferredView) ? view : deferredView;
  const [activeSkillId, setActiveSkillId] = useState<string | null>(null);
  const activeSkill = useMemo(() => {
    if (!activeSkillId) return null;
    return data.skills.find((skill) => skill.id === activeSkillId) ?? null;
  }, [activeSkillId, data.skills]);
  const [activeSessionKey, setActiveSessionKey] = useState("");
  const [sidebarCollapsed, setSidebarCollapsed] = useState(false);
  const [sidebarFilters, setSidebarFilters] = useState(() => readCachedSidebarFilters());
  const agentFilter = sidebarFilters.agent;
  const projectScopeFilter = sidebarFilters.scope;
  const setAgentFilter = useCallback((value: string) => {
    setSidebarFilters((current) => current.agent === value ? current : { ...current, agent: value });
  }, []);
  const setProjectScopeFilter = useCallback((value: ProjectScopeFilter) => {
    setSidebarFilters((current) => current.scope === value ? current : { ...current, scope: value });
  }, []);
  const [pendingSkillChange, setPendingSkillChange] = useState<PendingSkillChange | null>(null);
  const [skillChangeDialogOpen, setSkillChangeDialogOpen] = useState(false);
  const [bundledSkillPrompt, setBundledSkillPrompt] = useState<BundledSkillStatus | null>(null);
  const [bundledSkillDialogOpen, setBundledSkillDialogOpen] = useState(false);
  const [bundledSkillBusy, setBundledSkillBusy] = useState(false);
  const [bundledSkillError, setBundledSkillError] = useState("");
  const [applyingSkillChange, setApplyingSkillChange] = useState(false);
  const [desktopUpdate, setDesktopUpdate] = useState<DesktopUpdateState>({ status: DesktopUpdateStatus.Idle });
  const [lastUpdateCheckAt, setLastUpdateCheckAt] = useState<number | undefined>(() => readLastUpdateCheckAt());
  const [updateNoticeDismissed, setUpdateNoticeDismissed] = useState(false);
  const changeAppIcon = useCallback((nextAppIcon: AppIcon) => {
    desktopStore.actions.patchSettings({ appIcon: nextAppIcon });
    void applyAppIcon(nextAppIcon);
  }, []);
  const appearanceChangeRevision = useRef(0);
  const domainLoadInFlight = useRef(new Map<RuntimeDomainKey, Promise<void>>());
  const skillIndexRunInFlight = useRef<Promise<SkillIndexStatus> | null>(null);
  const skillIndexStatusRefreshInFlight = useRef<Promise<SkillIndexStatus | null> | null>(null);
  const sessionResumeTargetRequests = useRef(new Map<string, Promise<Exclude<SessionResumeTarget, SessionResumeTarget.Auto>>>());
  const updateOperationInFlight = useRef(false);
  const skillChangeDialogCloseTimer = useRef<number | null>(null);
  const skillChangePreviewKey = useRef<string | null>(null);
  const skillChangeAppliedKey = useRef<string | null>(null);
  const bundledSkillDialogCloseTimer = useRef<number | null>(null);
  const settingsLoadRequest = useRef(0);
  const sidebarPanelRef = usePanelRef();
  const skillUpdateCheckRevision = useRef(0);
  const skillUpdateCheckInFlight = useRef<Promise<void> | null>(null);
  const skillUpdateCheckActive = useRef(false);
  const projectListRequest = useRef(0);
  const sessionProjectListRequest = useRef(0);
  const refreshSessionProjects = useCallback(async () => {
    const requestId = ++sessionProjectListRequest.current;
    const result = await invokeSessionProjectList();
    if (requestId === sessionProjectListRequest.current && result) desktopStore.actions.setSessionProjects(result);
  }, []);
  const refreshProjects = useCallback(async () => {
    const requestId = ++projectListRequest.current;
    const [projectsResult, sessionProjectsResult] = await Promise.all([
      invokeProjectList(),
      invokeSessionProjectList(),
    ]);
    if (requestId !== projectListRequest.current) return;
    if (projectsResult) desktopStore.actions.setProjects(projectsResult);
    if (sessionProjectsResult) desktopStore.actions.setSessionProjects(sessionProjectsResult);
  }, []);
  const applyUpdateCheckResult = useCallback((result: UpdateCheckResult, manual: boolean) => {
    if (result.status === UpdateCheckStatus.Available && result.version) {
      setDesktopUpdate({
        status: DesktopUpdateStatus.Available,
        version: result.version,
        body: result.body ?? undefined,
      });
      setUpdateNoticeDismissed(false);
      return;
    }
    if (result.status === UpdateCheckStatus.UpToDate) {
      setDesktopUpdate({ status: manual ? DesktopUpdateStatus.UpToDate : DesktopUpdateStatus.Idle });
      return;
    }
    if (result.status === UpdateCheckStatus.Busy && manual) {
      setDesktopUpdate({ status: DesktopUpdateStatus.Error, error: "Another update operation is already running." });
    }
  }, []);
  const checkForUpdates = useCallback(async (manual = false) => {
    if (!isTauriRuntime() || updateOperationInFlight.current) return;
    updateOperationInFlight.current = true;
    const checkedAt = Date.now();
    setLastUpdateCheckAt(checkedAt);
    if (manual) setDesktopUpdate({ status: DesktopUpdateStatus.Checking });
    try {
      try {
        window.localStorage.setItem(AUTO_UPDATE_LAST_CHECK_KEY, `${checkedAt}`);
      } catch (error) {
        logger.warn("automatic desktop update check timestamp write failed", { error });
      }
      const result = await checkForUpdatesCommand();
      applyUpdateCheckResult(result, manual);
    } catch (error) {
      if (manual) {
        setDesktopUpdate({ status: DesktopUpdateStatus.Error, error: errorMessage(error) });
      } else {
        logger.warn("automatic desktop update check failed", { error });
      }
    } finally {
      updateOperationInFlight.current = false;
    }
  }, [applyUpdateCheckResult]);
  const installUpdate = useCallback(async () => {
    if (desktopUpdate.status !== DesktopUpdateStatus.Available || updateOperationInFlight.current) return;
    updateOperationInFlight.current = true;
    setDesktopUpdate((current) => ({ ...current, status: DesktopUpdateStatus.Installing }));
    try {
      const result = await installUpdateCommand();
      applyUpdateCheckResult(result, true);
    } catch (error) {
      setDesktopUpdate({ status: DesktopUpdateStatus.Error, error: errorMessage(error) });
    } finally {
      updateOperationInFlight.current = false;
    }
  }, [applyUpdateCheckResult, desktopUpdate.status]);
  const activeNav = navItems.find((item) => item.id === view);
  useEffect(() => {
    void refreshProjects();
  }, [refreshProjects]);
  useEffect(() => {
    if (!isTauriRuntime()) return;
    if (lastUpdateCheckAt && Date.now() - lastUpdateCheckAt < AUTO_UPDATE_CHECK_INTERVAL_MS) return;
    const timer = window.setTimeout(() => { void checkForUpdates(); }, 1000);
    return () => window.clearTimeout(timer);
  }, [checkForUpdates, lastUpdateCheckAt]);
  useEffect(() => {
    if (!isTauriRuntime()) return;
    let disposed = false;
    let unlisten: (() => void) | undefined;
    void listen<UpdateCheckResult>(UPDATE_AVAILABLE_EVENT, (event) => {
      try {
        assertRuntimeEventPayload(UPDATE_AVAILABLE_EVENT, event.payload);
        if (!disposed) applyUpdateCheckResult(event.payload, false);
      } catch (error) {
        logger.warn("desktop update event payload validation failed", { error });
      }
    }).then((cleanup) => {
      if (disposed) cleanup();
      else unlisten = cleanup;
    }).catch((error) => {
      logger.warn("desktop update event subscription failed", { error });
    });
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [applyUpdateCheckResult]);
  const availableSidebarSources = useMemo(
    () => sidebarSources(
      agentTargets,
      catalogs.indexes.sources,
      data.agents,
    ),
    [agentTargets, catalogs.indexes.sources, data.agents],
  );
  const installedAgentKeys = catalogs.indexes.installedAgentKeys;
  const visibleAgentTargets = useMemo(
    () => agentTargets.filter((target) => target.id === "shared" || isVisibleAgent(target.id)),
    [agentTargets],
  );
  const assistantAgentOptions = useMemo(() => {
    const seen = new Set<string>();
    return data.agents.flatMap((record) => {
      if (record.installed !== true || typeof record.name !== "string" || typeof record.executable !== "string" || !record.executable.trim()) return [];
      const value = agentIdentityKey(record.name);
      if (!supportsAssistant(value) || seen.has(value)) return [];
      seen.add(value);
      return [{ value, label: friendlyAgent(record.name) }];
    });
  }, [data.agents]);
  useEffect(() => {
    if (agentFilter !== ALL_AGENT_FILTER && availableSidebarSources.length > 0 && !availableSidebarSources.some((source) => source.label === agentFilter)) {
      setAgentFilter(ALL_AGENT_FILTER);
    }
  }, [agentFilter, availableSidebarSources]);
  useEffect(() => {
    persistSidebarFilters(sidebarFilters);
  }, [sidebarFilters]);
  const filteredData = useMemo(
    () => selectProjectScopeView(
      selectCatalogView(data, agentFilter, catalogs.indexes.sources),
      projectScopeFilter,
      projects,
      agentFilter,
    ),
    [agentFilter, catalogs.indexes.sources, data, projectScopeFilter, projects],
  );
  const overviewCounts = useMemo(() => selectOverviewCounts(filteredData), [filteredData]);
  const overviewCountsLoaded = catalogs.indexes.loadedDomains;
  const overviewCountErrors = catalogs.indexes.errorDomains;
  const overviewHookReviewCount = selectOverviewHookReviewCount(filteredData);
  const overviewSkillUpdateCount = selectOverviewSkillUpdateCount(filteredData, agentFilter);
  const activeSession = useMemo(
    () => data.sessions.find((session) => sessionExternalKey(session) === activeSessionKey) ?? null,
    [activeSessionKey, data.sessions],
  );
  const assistantWorkspace = activeSession?.projectPath
    || projects.find((project) => project.rootPath)?.rootPath
    || "";
  const assistantPageData = useMemo(() => {
    switch (contentView) {
      case AppPage.Skills:
        return filteredData.skills.slice(0, ASSISTANT_PAGE_ROW_LIMIT).map((skill) => ({
          id: skill.id,
          name: skillDisplayName(skill),
          description: truncateAssistantText(skill.description, 320),
          agents: skill.agents,
          visibility: skill.visibility,
          source: truncateAssistantText(skill.source, 240),
          updateAvailability: skill.updateAvailability,
        }));
      case AppPage.SkillDetail:
        return activeSkill ? [{
          id: activeSkill.id,
          name: skillDisplayName(activeSkill),
          description: truncateAssistantText(activeSkill.description, 600),
          agents: activeSkill.agents,
          visibility: activeSkill.visibility,
          source: truncateAssistantText(activeSkill.source, 240),
          updateAvailability: activeSkill.updateAvailability,
          dependencies: activeSkill.dependencies,
          dependents: activeSkill.dependents,
        }] : [];
      case AppPage.Sessions:
        return filteredData.sessions.slice(0, ASSISTANT_PAGE_ROW_LIMIT).map((session) => ({
          id: session.id,
          title: truncateAssistantText(sessionTitleValue(session), 240),
          agent: session.agent,
          project: truncateAssistantText(session.project || session.projectPath || "", 240),
          updatedAt: session.updatedAt,
          messages: session.messages,
          turnCount: session.turnCount,
          model: session.model,
          tokenUsage: session.tokenUsage,
          firstUserMessage: truncateAssistantText(session.firstUserMessage || "", 320),
          lastUserMessage: truncateAssistantText(session.lastUserMessage || "", 320),
        }));
      case AppPage.Rules:
        return filteredData.rules.slice(0, ASSISTANT_PAGE_ROW_LIMIT).map((rule) => ({
          title: ruleTitle(rule),
          path: rule.resolved_path,
          sources: rule.sources,
        }));
      case AppPage.Hooks:
        return filteredData.hooks.slice(0, ASSISTANT_PAGE_ROW_LIMIT).map((hook) => ({
          agent: hook.agent,
          event: hook.event,
          matcher: hook.matcher,
          enabled: hook.enabled,
          needsReview: hook.needs_review,
          handler: truncateAssistantText(hook.command || hook.url || hook.prompt || "", 320),
          path: hook.path,
        }));
      case AppPage.Mcp:
        return filteredData.mcp.slice(0, ASSISTANT_PAGE_ROW_LIMIT).map((server) => ({
          agent: server.agent,
          name: server.name,
          scope: server.scope,
          transport: server.transport,
          enabled: server.enabled,
          status: server.status,
          serverPath: server.server_path,
        }));
      case AppPage.Prompts:
        return filteredData.prompts.slice(0, ASSISTANT_PAGE_ROW_LIMIT).map((prompt) => ({
          id: prompt.id,
          title: prompt.title,
          tags: prompt.tags,
          preview: truncateAssistantText(promptPreview(prompt), 360),
          updatedAt: prompt.updatedAt,
        }));
      default:
        return [];
    }
  }, [activeSkill, contentView, filteredData]);
  const assistantPageDataTotal = contentView === AppPage.Skills
    ? filteredData.skills.length
    : contentView === AppPage.SkillDetail
      ? assistantPageData.length
      : contentView === AppPage.Sessions
        ? filteredData.sessions.length
        : contentView === AppPage.Rules
          ? filteredData.rules.length
          : contentView === AppPage.Hooks
            ? filteredData.hooks.length
            : contentView === AppPage.Mcp
              ? filteredData.mcp.length
              : contentView === AppPage.Prompts
                ? filteredData.prompts.length
                : 0;
  const getAssistantContext = useCallback(() => {
    const selection = readAssistantSelection();
    return buildAssistantContext({
      pageId: view,
      pageTitle: contentView === AppPage.SkillDetail ? skillDisplayName(activeSkill) : activeNav?.label || "Overview",
      filters: { agent: agentFilter, scope: projectScopeFilter },
      selection: selection.text,
      selectedContent: selection.content,
      pageData: assistantPageData,
      pageDataTotal: assistantPageDataTotal,
      skill: activeSkill ? {
        id: activeSkill.id,
        name: activeSkill.name,
        description: activeSkill.description,
        visibility: activeSkill.visibility,
      } : null,
      session: activeSession ? {
        id: activeSession.id,
        agent: activeSession.agent,
        title: activeSession.title,
        project: activeSession.projectPath,
        path: activeSession.path,
        model: activeSession.model,
        messageCount: activeSession.messages,
        turnCount: activeSession.turnCount,
        tokenUsage: activeSession.tokenUsage,
      } : null,
      tendi: {
        workspace: assistantWorkspace,
        agents: data.agents.map((record) => ({
          name: typeof record.name === "string" ? record.name : "",
          installed: record.installed === true,
          available: typeof record.executable === "string" && record.executable.trim().length > 0,
          version: typeof record.version === "string" ? record.version : null,
        })),
        counts: overviewCounts,
        projects: projects.slice(0, 50).map((project) => ({ id: project.id, name: project.name, rootPath: project.rootPath })),
      },
    });
  }, [activeNav?.label, activeSession, activeSkill, agentFilter, assistantPageData, assistantPageDataTotal, assistantWorkspace, contentView, data.agents, overviewCounts, projectScopeFilter, projects, view]);

  const setSkillUpdateError = desktopStore.actions.setSkillUpdateError;
  const setCheckingSkillUpdates = desktopStore.actions.setSkillUpdatesChecking;
  const setSkillIndexStatus = desktopStore.actions.setSkillIndexStatus;
  const setAgentTargets = desktopStore.actions.setAgentTargets;
  const setAnalyticsRevision = desktopStore.actions.setAnalyticsRevision;
  const setAnalyticsRevisionReady = desktopStore.actions.setAnalyticsReady;
  const setAnalyticsRevisionError = desktopStore.actions.setAnalyticsError;
  const setSessionRefreshError = useCallback((message: string) => {
    desktopStore.actions.setSessionRefreshError(message);
  }, []);

  const setDomainError = useCallback((domain: DomainKey, message: string) => {
    desktopStore.actions.setDomainError(domain, message);
  }, []);

  useEffect(() => {
    applyAppearance(appearance, themePreferences);
    if (appearance !== Appearance.System) return;
    return listenForSystemAppearanceChange(() => applyAppearance(Appearance.System, themePreferences));
  }, [appearance, themePreferences]);

  useEffect(() => {
    applyFontFamily(fontFamily);
  }, [fontFamily]);

  useEffect(() => {
    const handleKeyDown = (event: KeyboardEvent) => {
      if (!(event.metaKey || event.ctrlKey) || event.key.toLowerCase() !== "f") return;
      if (view === AppPage.Sessions) return;
      const target = event.target instanceof Element ? event.target : null;
      const activeElement = document.activeElement;
      const isInLocalFindPane = (element: Element | null) => Boolean(element?.closest(".codePane, .transcriptPanel, [role=\"dialog\"]"));
      if (isInLocalFindPane(target) || isInLocalFindPane(activeElement)) return;

      const searchInput = document.querySelector<HTMLInputElement>("[data-page-search] input");
      if (!searchInput) return;
      event.preventDefault();
      event.stopPropagation();
      searchInput.focus();
      searchInput.select();
    };
    window.addEventListener("keydown", handleKeyDown, true);
    return () => window.removeEventListener("keydown", handleKeyDown, true);
  }, [view]);

  useEffect(() => {
    if (view === AppPage.Skills) void loadConfirmSkillChangesDialog();
  }, [view]);

  const changeAppearance = useCallback((nextAppearance: Appearance) => {
    appearanceChangeRevision.current += 1;
    const nextResolvedAppearance = resolveAppearance(nextAppearance);
    const nextColorTheme = themePreferences[nextResolvedAppearance];
    const root = document.documentElement;
    const update = () => {
      flushSync(() => desktopStore.actions.patchSettings({ appearance: nextAppearance }));
    };
    if (root.dataset.theme === nextResolvedAppearance && root.dataset.colorTheme === nextColorTheme) {
      update();
      return;
    }
    const target = document.querySelector(`[data-appearance-option="${nextAppearance}"]`);
    startThemeTransition(update, getThemeTransitionOrigin(target));
  }, [themePreferences]);

  const loadSettings = useCallback(async () => {
    const requestId = ++settingsLoadRequest.current;
    const appearanceRevision = appearanceChangeRevision.current;
    const settingsAtRequest = desktopStore.getSnapshot().settings.values;
    desktopStore.actions.setSettingsLoading(true);
    desktopStore.actions.setSettingsError("");
    try {
      const settings = await readSettings();
      if (requestId !== settingsLoadRequest.current) return;
      const currentSettings = desktopStore.getSnapshot().settings.values;
      const patch: Partial<typeof settingsAtRequest> = {};
      const unchanged = <K extends keyof typeof settingsAtRequest>(key: K) => (
        currentSettings[key] === settingsAtRequest[key]
      );
      const unchangedThemes = (
        currentSettings.themePreferences.light === settingsAtRequest.themePreferences.light
        && currentSettings.themePreferences.dark === settingsAtRequest.themePreferences.dark
      );
      if (appearanceRevision === appearanceChangeRevision.current && unchanged("appearance")) {
        patch.appearance = settings.appearance;
      }
      if (unchangedThemes) {
        patch.themePreferences = {
          light: settings.lightTheme as ColorTheme,
          dark: settings.darkTheme as ColorTheme,
        } satisfies ThemePreferences;
      }
      if (unchanged("appIcon")) {
        patch.appIcon = settings.appIcon;
        void applyAppIcon(settings.appIcon);
      }
      if (unchanged("fontFamily")) patch.fontFamily = settings.fontFamily;
      if (unchanged("terminal")) patch.terminal = settings.terminal;
      if (unchanged("editor")) patch.editor = settings.editor;
      if (unchanged("additionalSessionRoots")) patch.additionalSessionRoots = settings.additionalSessionRoots;
      if (unchanged("developerMode")) patch.developerMode = settings.developerMode;
      if (unchanged("sessionResumeTarget")) patch.sessionResumeTarget = settings.sessionResumeTarget;
      if (unchanged("missingSessionProjectPolicy")) patch.missingSessionProjectPolicy = settings.missingSessionProjectPolicy;
      if (unchanged("configProfiles")) patch.configProfiles = settings.configProfiles;
      desktopStore.actions.patchSettings(patch);
      logger.info("settings values loaded", {
        requestId,
        preservedFields: Object.keys(settingsAtRequest).filter((key) => !unchanged(key as keyof typeof settingsAtRequest)),
      });
    } catch (error) {
      if (requestId === settingsLoadRequest.current) desktopStore.actions.setSettingsError(errorMessage(error));
    } finally {
      if (requestId === settingsLoadRequest.current) desktopStore.actions.setSettingsLoading(false);
    }
  }, []);

  useEffect(() => {
    void loadSettings();
  }, [loadSettings]);

  const skillRuntime = useMemo(() => createSkillCatalogRuntime({
    store: desktopStore,
    setError: (message) => setDomainError(RuntimeDomainKey.Skills, message),
    setChecking: setCheckingSkillUpdates,
    setUpdateCheckActive: (active) => { skillUpdateCheckActive.current = active; },
    onError: (message, error) => logger.error(message, { error }),
  }), [setCheckingSkillUpdates, setDomainError]);
  const {
    refreshList: refreshSkillList,
    refreshListAndUpdates: refreshSkillListAndUpdates,
    beginMutation: beginSkillMutation,
  } = skillRuntime;
  const catalogRuntimes = useMemo(() => {
    const create = (domain: RuntimeDomainKey, load: () => Promise<RawDomainRow[]>) => [
      domain,
      createSnapshotMutationRuntime({
        load,
        commit: (rows) => {
          desktopStore.actions.commitDomainSnapshot(domain, rows);
          if (domain !== RuntimeDomainKey.Agents) {
            desktopStore.actions.markDomainLoaded(domain);
            desktopStore.actions.setDomainError(domain, "");
          }
        },
        onError: (error) => {
          if (domain !== RuntimeDomainKey.Agents) setDomainError(domain, errorMessage(error));
          logger.error("catalog snapshot refresh failed", { domain, error });
        },
      }),
    ] as const;
    return new Map<RuntimeDomainKey, SnapshotMutationRuntime<RawDomainRow[]>>([
      create(RuntimeDomainKey.Agents, invokeAgentsList),
      create(RuntimeDomainKey.Prompts, () => invokeDomainList(RuntimeDomainKey.Prompts)),
      create(RuntimeDomainKey.Rules, () => invokeDomainList(RuntimeDomainKey.Rules)),
      create(RuntimeDomainKey.Hooks, () => invokeDomainList(RuntimeDomainKey.Hooks)),
      create(RuntimeDomainKey.Mcp, () => invokeDomainList(RuntimeDomainKey.Mcp)),
    ]);
  }, [setDomainError]);
  const beginCatalogMutation = useCallback((domain: RuntimeDomainKey) => (
    catalogRuntimes.get(domain)?.beginMutation() ?? (() => undefined)
  ), [catalogRuntimes]);
  const refreshSkillsForRuntime = useCallback(() => refreshSkillList(true), [refreshSkillList]);
  const handleSkillFilesChanged = useCallback((id: number, paths: readonly string[]) => {
    setSkillFilesChanged({ id, paths: [...paths] });
  }, []);

  const refreshProjection = useCallback(async (domain: string) => {
    if (domain === RuntimeDomainKey.Agents) {
      await catalogRuntimes.get(RuntimeDomainKey.Agents)?.refresh(true);
      return;
    }
    if (!isDomainKey(domain)) return;
    if (domain === RuntimeDomainKey.Skills) {
      await refreshSkillList(true);
      return;
    }
    if (domain === RuntimeDomainKey.Sessions) return;
    await catalogRuntimes.get(domain)?.refresh(true);
  }, [catalogRuntimes, refreshSkillList]);

  const setProjectionError = useCallback((domain: string, message: string) => {
    if (isDomainKey(domain)) desktopStore.actions.setDomainError(domain, message);
  }, []);

  const runSkillIndex = useCallback(() => {
    if (skillIndexRunInFlight.current) return skillIndexRunInFlight.current;
    const request = skillRuntime.whenIdle()
      .then(() => runSkillIndexCommand(false));
    skillIndexRunInFlight.current = request;
    void request.then(
      (status) => {
        setSkillIndexStatus(status);
        if (skillIndexRunInFlight.current === request) skillIndexRunInFlight.current = null;
      },
      () => {
        if (skillIndexRunInFlight.current === request) skillIndexRunInFlight.current = null;
      },
    );
    return request;
  }, [skillRuntime]);

  const {
    refreshSessionsFromScan,
    resyncSessionSnapshot,
    whenEventsReady,
  } = useSessionRuntimeController({
    refreshSessionProjects,
    refreshSkills: refreshSkillsForRuntime,
    onSkillFilesChanged: handleSkillFilesChanged,
    refreshProjection,
    setProjectionError,
    runSkillIndex,
    setSessionRefreshError,
    setAnalyticsRevision,
    setAnalyticsRevisionReady,
    setAnalyticsRevisionError,
    setSkillUpdateError,
    setCheckingSkillUpdates,
    setSkillUpdateCheckActive: (active) => { skillUpdateCheckActive.current = active; },
  });

  const applySkillRows = useCallback((skills: RawSkillRecord[], options?: { patch?: boolean; deleted?: string[] }) => {
    if (skills.length > 0 || options?.deleted?.length) {
      commitSkillRows(desktopStore, skills, options);
    } else {
      void refreshSkillList(true);
    }
  }, [refreshSkillList]);

  const applyInstalledSkills = useCallback((result: SkillInstallResult) => {
    applySkillRows(result.updated ?? result.skills ?? [], { patch: true });
  }, [applySkillRows]);

  const refreshSkillUpdates = useCallback((): Promise<void> => {
    if (skillUpdateCheckInFlight.current || skillUpdateCheckActive.current) return Promise.resolve();
    const revision = ++skillUpdateCheckRevision.current;
    skillUpdateCheckActive.current = true;
    setCheckingSkillUpdates(true);
    setSkillUpdateError("");
    const request = (async () => {
      try {
        await whenEventsReady();
        const result = await requestSkillUpdates();
        if (revision !== skillUpdateCheckRevision.current) return;
        if (result.updateCheck !== SkillUpdateCheckState.Started && result.updateCheck !== SkillUpdateCheckState.AlreadyRunning) {
          throw new Error("Invalid skill update check response");
        }
      } catch (error) {
        logger.error("skill updates check failed", { revision, error });
        skillUpdateCheckActive.current = false;
        if (revision === skillUpdateCheckRevision.current) {
          setCheckingSkillUpdates(false);
          setSkillUpdateError(errorMessage(error));
        }
      }
    })();
    skillUpdateCheckInFlight.current = request;
    void request.then(
      () => {
        if (skillUpdateCheckInFlight.current === request) skillUpdateCheckInFlight.current = null;
      },
      () => {
        if (skillUpdateCheckInFlight.current === request) skillUpdateCheckInFlight.current = null;
      },
    );
    return request;
  }, [whenEventsReady]);

  const ensureSkillUpdates = useCallback(() => {
    const { skillUpdates: current } = desktopStore.getSnapshot();
    if (current.fresh || skillUpdateCheckInFlight.current || skillUpdateCheckActive.current) return Promise.resolve();
    return refreshSkillUpdates();
  }, [refreshSkillUpdates]);

  const refreshSkills = useCallback(async () => {
    setDomainLoading(RuntimeDomainKey.Skills, true);
    setDomainError(RuntimeDomainKey.Skills, "");
    try {
      await refreshSkillListAndUpdates();
    } finally {
    setDomainLoading(RuntimeDomainKey.Skills, false);
    }
  }, [refreshSkillListAndUpdates, setDomainError]);

  const refreshPrompts = useCallback(async () => {
    setDomainLoading(RuntimeDomainKey.Prompts, true);
    setDomainError(RuntimeDomainKey.Prompts, "");
    try {
      return await catalogRuntimes.get(RuntimeDomainKey.Prompts)?.refresh(false);
    } finally {
      setDomainLoading(RuntimeDomainKey.Prompts, false);
    }
  }, [catalogRuntimes, setDomainError]);

  const savePromptFromSession = useCallback(async (body: string) => {
    if (!body.trim()) return false;
    const release = beginCatalogMutation(RuntimeDomainKey.Prompts);
    try {
      const prompt = await savePromptCommand({
        id: null,
        title: promptTitleFromBody(body),
        tags: [],
        body,
      });
      if (!prompt) return false;
      desktopStore.actions.applyPromptRecord(prompt, body);
      return true;
    } finally {
      release();
    }
  }, [beginCatalogMutation]);

  const savePromptRecord = useCallback(async (draft: { id?: string; title: string; tags: string[]; body: string }) => {
    const release = beginCatalogMutation(RuntimeDomainKey.Prompts);
    try {
      const result = await savePromptCommand({
        id: draft.id ?? null,
        title: draft.title,
        tags: draft.tags,
        body: draft.body,
      });
      if (!result) return false;
      desktopStore.actions.applyPromptRecord(result, draft.body);
      return true;
    } finally {
      release();
    }
  }, [beginCatalogMutation]);

  const deletePromptRecords = useCallback(async (ids: string[]) => {
    const release = beginCatalogMutation(RuntimeDomainKey.Prompts);
    try {
      const result = await deletePromptsCommand(ids);
      if (result) desktopStore.actions.removePrompts(ids);
      return result;
    } finally {
      release();
    }
  }, [beginCatalogMutation]);

  const deleteRules = useCallback(async (paths: string[]) => {
    const release = beginCatalogMutation(RuntimeDomainKey.Rules);
    try {
      const result = await deleteRulesCommand(paths);
      return commitRuleCommandResult(desktopStore, result);
    } catch (error) {
      logger.warn("tendi command failed", { command: TauriCommand.RuleFileDeleteMany, error });
      return { error: `${error}` };
    } finally {
      release();
    }
  }, [beginCatalogMutation]);

  const applyRuleLocations = useCallback((previousPath: string, rule: import("./lib/rules.ts").RuleRecord) => {
    commitRuleCommandResult(desktopStore, { previousPath, updated: rule });
  }, []);

  const patchRuleSha256 = useCallback((path: string, sha256: string) => {
    desktopStore.actions.patchRuleSha256(path, sha256);
  }, []);

  const deleteHook = useCallback(async (hook: HookRecord) => {
    const release = beginCatalogMutation(RuntimeDomainKey.Hooks);
    try {
      const result = await deleteHookCommand(hookDeleteArgs(hook));
      return commitHookCommandResult(desktopStore, result);
    } catch (error) {
      logger.warn("tendi command failed", { command: TauriCommand.HookDelete, error });
      return { error: `${error}` };
    } finally {
      release();
    }
  }, [beginCatalogMutation]);

  const deleteHooks = useCallback(async (hooks: HookRecord[]) => {
    const release = beginCatalogMutation(RuntimeDomainKey.Hooks);
    try {
      const result = await deleteHooksCommand({ ids: hooks.map((hook) => hook.id) });
      return commitHookCommandResult(desktopStore, result);
    } catch (error) {
      logger.warn("tendi command failed", { command: TauriCommand.HookDeleteMany, error });
      return { error: `${error}` };
    } finally {
      release();
    }
  }, [beginCatalogMutation]);

  const setHookEnabled = useCallback(async (hook: HookRecord, enabled: boolean) => {
    const release = beginCatalogMutation(RuntimeDomainKey.Hooks);
    try {
      const result = await setHookEnabledCommand(hookSetEnabledArgs(hook, enabled));
      return commitHookCommandResult(desktopStore, result);
    } catch (error) {
      logger.warn("tendi command failed", { command: TauriCommand.HookSetEnabled, error });
      return { error: `${error}` };
    } finally {
      release();
    }
  }, [beginCatalogMutation]);

  const setHooksEnabled = useCallback(async (hooks: HookRecord[], enabled: boolean) => {
    const release = beginCatalogMutation(RuntimeDomainKey.Hooks);
    try {
      const result = await setHooksEnabledCommand({ requests: hooks.map((hook) => hookSetEnabledArgs(hook, enabled)) });
      return commitHookCommandResult(desktopStore, result);
    } catch (error) {
      logger.warn("tendi command failed", { command: TauriCommand.HookSetEnabledMany, error });
      return { error: `${error}` };
    } finally {
      release();
    }
  }, [beginCatalogMutation]);

  const setMcpEnabled = useCallback(async (server: McpRecord, enabled: boolean) => {
    const release = beginCatalogMutation(RuntimeDomainKey.Mcp);
    try {
      const result = await setMcpEnabledCommand(mcpSetEnabledArgs(server, enabled));
      return commitMcpCommandResult(desktopStore, result);
    } catch (error) {
      logger.warn("tendi command failed", { command: TauriCommand.McpSetEnabled, error });
      return { error: `${error}` };
    } finally {
      release();
    }
  }, [beginCatalogMutation]);

  const setMcpEnabledMany = useCallback(async (servers: McpRecord[], enabled: boolean) => {
    const release = beginCatalogMutation(RuntimeDomainKey.Mcp);
    try {
      const result = await setMcpEnabledManyCommand({ requests: servers.map((server) => mcpSetEnabledArgs(server, enabled)) });
      return commitMcpCommandResult(desktopStore, result);
    } catch (error) {
      logger.warn("tendi command failed", { command: TauriCommand.McpSetEnabledMany, error });
      return { error: `${error}` };
    } finally {
      release();
    }
  }, [beginCatalogMutation]);

  const probeMcp = useCallback(async (server: McpRecord) => {
    const release = beginCatalogMutation(RuntimeDomainKey.Mcp);
    try {
      const result = await probeMcpCommand(mcpProbeArgs(server));
      return commitMcpCommandResult(desktopStore, result);
    } catch (error) {
      logger.warn("tendi command failed", { command: TauriCommand.McpProbe, error });
      return { error: `${error}` };
    } finally {
      release();
    }
  }, [beginCatalogMutation]);

  const reviewHook = useCallback(async (hook: HookRecord) => {
    const release = beginCatalogMutation(RuntimeDomainKey.Hooks);
    try {
      const result = await reviewHookCommand({ id: hook.id });
      return commitHookCommandResult(desktopStore, result);
    } catch (error) {
      logger.warn("tendi command failed", { command: TauriCommand.HookReview, error });
      return { error: `${error}` };
    } finally {
      release();
    }
  }, [beginCatalogMutation]);

  const refreshAnalyticsRevision = useCallback(async () => {
    setAnalyticsRevisionError("");
    setAnalyticsRevisionReady(false);
    try {
      const revision = await invokeAnalyticsRevision();
      setAnalyticsRevision(revision);
      setAnalyticsRevisionReady(true);
    } catch (error) {
      logger.error("analytics revision load failed", { error });
      setAnalyticsRevisionError(errorMessage(error));
    }
  }, []);

  useEffect(() => {
    void refreshAnalyticsRevision();
  }, [refreshAnalyticsRevision]);

  const refreshSkillIndexStatus = useCallback(async (): Promise<SkillIndexStatus | null> => {
    const existing = skillIndexStatusRefreshInFlight.current;
    if (existing) return existing;
    const request = (async () => {
      const status = await readSkillIndexStatusCommand();
      if (status) setSkillIndexStatus(status);
      return status;
    })();
    skillIndexStatusRefreshInFlight.current = request;
    void request.then(
      () => {
        if (skillIndexStatusRefreshInFlight.current === request) skillIndexStatusRefreshInFlight.current = null;
      },
      () => {
        if (skillIndexStatusRefreshInFlight.current === request) skillIndexStatusRefreshInFlight.current = null;
      },
    );
    return request;
  }, []);

  const readSkillIndexStatus = useCallback(() => refreshSkillIndexStatus(), [refreshSkillIndexStatus]);

  const loadSessionSkillLinks = useCallback(async (session: SessionRecord) => {
    await readSkillIndexStatus();
    const links = await invokeSessionSkillLinks(session.id, session.agent);
    return links.flatMap((link) => {
      const normalized = normalizeSessionSkillLink(link);
      return normalized ? [normalized] : [];
    });
  }, [readSkillIndexStatus]);

  const setDomainLoading = (domain: string, loading: boolean) => {
    if (!isDomainKey(domain)) return;
    desktopStore.actions.setDomainLoading(domain, loading);
  };

  const loadDomainForRetry = useCallback((domain: DomainKey) => {
    desktopStore.actions.markDomainLoaded(domain, false);
    desktopStore.actions.setDomainError(domain, "");
    if (domain === RuntimeDomainKey.Sessions) {
      setSessionRefreshError("");
    }
    setDomainLoading(domain, true);
    desktopStore.actions.bumpDomainRetryRevision();
  }, [setSessionRefreshError]);

  const retryCatalogCounts = useCallback(() => {
    for (const domain of DOMAIN_KEYS) {
      desktopStore.actions.markDomainLoaded(domain, false);
      desktopStore.actions.setDomainError(domain, "");
      desktopStore.actions.setDomainLoading(domain, true);
    }
    setSessionRefreshError("");
    desktopStore.actions.bumpDomainRetryRevision();
  }, [setSessionRefreshError]);

  useEffect(() => {
    if (domainLoadInFlight.current.has(RuntimeDomainKey.Agents)) return;
    const startedAt = performance.now();
    const visibilityAtStart = document.visibilityState;
    const request = whenEventsReady()
      .then(() => catalogRuntimes.get(RuntimeDomainKey.Agents)?.refresh(false))
      .then((result) => logger.info("catalog domain load completed", {
        domain: RuntimeDomainKey.Agents,
        durationMs: performance.now() - startedAt,
        succeeded: result != null,
        firstLoad: true,
        visibilityAtStart,
        visibilityAtEnd: document.visibilityState,
      }))
      .catch((error) => logger.error("startup domain load failed", { domain: RuntimeDomainKey.Agents, error }))
      .finally(() => {
        if (domainLoadInFlight.current.get(RuntimeDomainKey.Agents) === request) {
          domainLoadInFlight.current.delete(RuntimeDomainKey.Agents);
        }
      });
    domainLoadInFlight.current.set(RuntimeDomainKey.Agents, request);
  }, [catalogRuntimes, whenEventsReady]);

  useEffect(() => {
    let cancelled = false;
    readSkillTargets().then((targets) => {
      if (!cancelled && Array.isArray(targets)) setAgentTargets(targets);
    });
    return () => {
      cancelled = true;
    };
  }, []);

  useEffect(() => {
    let cancelled = false;
    readBundledSkillStatus().then((status) => {
      if (!cancelled && status?.shouldPrompt) {
        setBundledSkillPrompt(status);
        setBundledSkillDialogOpen(true);
      }
    });
    return () => {
      cancelled = true;
    };
  }, []);

  const dismissBundledSkillPrompt = async () => {
    if (bundledSkillBusy) return;
    setBundledSkillBusy(true);
    setBundledSkillError("");
    try {
      await dismissBundledSkillPromptCommand();
      setBundledSkillDialogOpen(false);
      if (bundledSkillDialogCloseTimer.current !== null) window.clearTimeout(bundledSkillDialogCloseTimer.current);
      bundledSkillDialogCloseTimer.current = window.setTimeout(() => {
        bundledSkillDialogCloseTimer.current = null;
        setBundledSkillPrompt(null);
      }, DIALOG_CLOSE_ANIMATION_MS);
    } catch (error) {
      logger.error("bundled skill prompt dismiss failed", { error });
      setBundledSkillError(`${error}`);
    } finally {
      setBundledSkillBusy(false);
    }
  };

  const installBundledSkill = async () => {
    if (bundledSkillBusy) return;
    setBundledSkillBusy(true);
    setBundledSkillError("");
    try {
      const cliStatus = await installCli();
      if (cliStatus.state !== "installed" || !cliStatus.pathConfigured) {
        throw new Error(cliStatus.detail || "The Tendi CLI is not available on PATH.");
      }
      const releaseMutation = beginSkillMutation();
      try {
        const report = await installBundledSkillCommand();
        setBundledSkillDialogOpen(false);
        if (bundledSkillDialogCloseTimer.current !== null) window.clearTimeout(bundledSkillDialogCloseTimer.current);
        bundledSkillDialogCloseTimer.current = window.setTimeout(() => {
          bundledSkillDialogCloseTimer.current = null;
          setBundledSkillPrompt(null);
        }, DIALOG_CLOSE_ANIMATION_MS);
        if (Array.isArray(report.updated)) {
          applySkillRows(report.updated, { patch: true });
        } else {
          void refreshSkillList(true);
        }
      } finally {
        releaseMutation();
      }
    } catch (error) {
      logger.error("bundled skill install failed", { error });
      setBundledSkillError(`${error}`);
    } finally {
      setBundledSkillBusy(false);
    }
  };

  useEffect(() => {
    const loadOneDomain = async (domain: DomainKey, force = false) => {
      if (!force && desktopStore.getSnapshot().catalogs.loadedDomains.has(domain)) return;
      const existing = domainLoadInFlight.current.get(domain);
      if (existing) {
        await existing;
        if (domain === RuntimeDomainKey.Sessions && view !== AppPage.Overview && !desktopStore.getSnapshot().catalogs.loadedDomains.has(domain)) {
          await refreshSessionsFromScan();
        }
        return;
      }
      const request = (async () => {
        const startedAt = performance.now();
        const visibilityAtStart = document.visibilityState;
        const firstLoad = !desktopStore.getSnapshot().catalogs.loadedDomains.has(domain);
        try {
          await whenEventsReady();
          setDomainLoading(domain, true);
          setDomainError(domain, "");
          if (domain === RuntimeDomainKey.Skills) {
            // Overview needs the local catalog for counts. The remote update
            // check is independent and must not block every other catalog
            // request during bootstrap.
            await refreshSkillList();
            void ensureSkillUpdates();
            return;
          }
          if (domain === RuntimeDomainKey.Sessions) {
            if (desktopStore.getSnapshot().catalogs.data.sessions.length === 0) {
              await resyncSessionSnapshot();
            }
            await refreshSessionsFromScan();
            return;
          }
          if (domain === RuntimeDomainKey.Prompts) {
            await refreshPrompts();
            return;
          }
          await catalogRuntimes.get(domain)?.refresh(false);
        } catch (error) {
          logger.error("domain load failed", { domain, error });
          setDomainError(domain, errorMessage(error));
          if (domain === RuntimeDomainKey.Sessions) {
            setSessionRefreshError(SESSION_REFRESH_ERROR);
          }
        } finally {
          setDomainLoading(domain, false);
          logger.info("catalog domain load completed", {
            domain,
            durationMs: performance.now() - startedAt,
            firstLoad,
            loaded: desktopStore.getSnapshot().catalogs.loadedDomains.has(domain),
            hasError: Boolean(desktopStore.getSnapshot().catalogs.errors[domain]),
            visibilityAtStart,
            visibilityAtEnd: document.visibilityState,
          });
        }
      })();
      domainLoadInFlight.current.set(domain, request);
      try {
        await request;
      } finally {
        if (domainLoadInFlight.current.get(domain) === request) {
          domainLoadInFlight.current.delete(domain);
        }
      }
    };

    if (view === AppPage.Overview) {
      let cancelled = false;
      const loadOverviewDomain = async (domain: DomainKey) => {
        await loadOneDomain(domain);
      };
      void Promise.all(DOMAIN_KEYS.map(loadOverviewDomain)).catch((error) => {
        if (!cancelled) logger.error("overview inventory load failed", { error });
      });
      return () => {
        cancelled = true;
      };
    }

    const domain = domainForView(view);
    if (!domain) return;
    let timer = 0;
    let frame = 0;
    frame = window.requestAnimationFrame(() => {
      timer = window.setTimeout(() => {
        void loadOneDomain(domain);
      }, 0);
    });
    return () => {
      window.cancelAnimationFrame(frame);
      window.clearTimeout(timer);
    };
  }, [catalogRuntimes, domainRetryRevision, ensureSkillUpdates, refreshPrompts, refreshSessionsFromScan, refreshSkillList, resyncSessionSnapshot, setDomainError, view, whenEventsReady]);

  useEffect(() => {
    if (typeof window === "undefined") return undefined;
    if (skillIndexStatus === null) {
      void refreshSkillIndexStatus();
      return undefined;
    }
    if (!skillIndexStatus.running) return undefined;
    let cancelled = false;
    const timer = window.setInterval(async () => {
      if (cancelled) return;
      await refreshSkillIndexStatus();
    }, 4000);
    return () => {
      cancelled = true;
      window.clearInterval(timer);
    };
  }, [refreshSkillIndexStatus, skillIndexStatus]);

  const navigateTo = useCallback((next: ViewId) => {
    setView(next);
  }, []);

  const navigate = useCallback((next: ViewId) => {
    navigateTo(next);
    setActiveSkillId(null);
  }, [navigateTo]);
  const navigateToDomain = useCallback((domain: DomainKey) => {
    navigate(viewForDomain(domain));
  }, [navigate]);
  const openOverviewSession = useCallback((session: SessionRecord) => {
    setActiveSessionKey(sessionExternalKey(session));
    navigate(AppPage.Sessions);
  }, [navigate]);
  const backToSkills = useCallback(() => navigate(AppPage.Skills), [navigate]);
  const saveSkillEditorRows = useCallback((skills?: Parameters<NonNullable<ComponentProps<typeof SkillEditorView>["onSaved"]>>[0]) => {
    applySkillRows(skills ?? [], { patch: true });
  }, [applySkillRows]);
  const refreshPromptsForView = useCallback(() => {
    void loadDomainForRetry(RuntimeDomainKey.Prompts);
  }, [loadDomainForRetry]);
  const retryRulesForView = useCallback(() => {
    void loadDomainForRetry(RuntimeDomainKey.Rules);
  }, [loadDomainForRetry]);
  const retryHooksForView = useCallback(() => {
    void loadDomainForRetry(RuntimeDomainKey.Hooks);
  }, [loadDomainForRetry]);
  const retryMcpForView = useCallback(() => {
    void loadDomainForRetry(RuntimeDomainKey.Mcp);
  }, [loadDomainForRetry]);
  const handleProjectsScanned = useCallback((nextProjects: ProjectSummary[]) => {
    projectListRequest.current += 1;
    desktopStore.actions.setProjects(nextProjects);
    void refreshSessionProjects();
    retryRulesForView();
    retryMcpForView();
    void loadDomainForRetry(RuntimeDomainKey.Skills);
  }, [loadDomainForRetry, refreshSessionProjects, retryMcpForView, retryRulesForView]);
  const retryAppSettings = useCallback(() => {
    void loadSettings();
  }, [loadSettings]);
  const checkForUpdatesManually = useCallback(() => {
    void checkForUpdates(true);
  }, [checkForUpdates]);
  const installUpdateManually = useCallback(() => {
    void installUpdate();
  }, [installUpdate]);
  const handleThemeChange = useCallback((
    mode: Parameters<NonNullable<ComponentProps<typeof SettingsView>["onThemeChange"]>>[0],
    theme: Parameters<NonNullable<ComponentProps<typeof SettingsView>["onThemeChange"]>>[1],
  ) => {
    const current = desktopStore.getSnapshot().settings.values.themePreferences;
    desktopStore.actions.patchSettings({ themePreferences: { ...current, [mode]: theme } });
  }, []);

  const openSkillById = useCallback((skillId: string) => {
    const skill = data.skills.find((candidate) => candidate.id === skillId);
    if (skill) setActiveSkillId(skill.id);
    navigateTo(skill ? AppPage.SkillDetail : AppPage.Skills);
  }, [data.skills, navigateTo]);
  const openSkillByPath = useCallback((skillPath: string) => {
    const skill = data.skills.find((candidate) => candidate.paths.some((path) => path.path === skillPath));
    if (skill) setActiveSkillId(skill.id);
    navigateTo(skill ? AppPage.SkillDetail : AppPage.Skills);
  }, [data.skills, navigateTo]);

  const openSessionFromLink = useCallback((link: DomainRow) => {
    const sessionId = typeof link.session_id === "string" ? link.session_id.trim() : "";
    const agent = typeof link.agent === "string" ? link.agent.trim() : "";
    if (!sessionId || !agent) return;
    const path = typeof link.session_path === "string" ? link.session_path.trim() : "";
    setActiveSessionKey(path
      ? sessionSourceExternalKey({ agent, id: sessionId, path })
      : sessionExternalKey({ agent, id: sessionId }));
    navigateTo(AppPage.Sessions);
  }, [navigateTo]);

  const resolveSessionResumeTarget = useCallback(async (session: SessionRecord): Promise<Exclude<SessionResumeTarget, SessionResumeTarget.Auto>> => {
    if (!isTauriRuntime()) return SessionResumeTarget.Terminal;
    const configuredTarget = sessionResumeTargetForAgent(sessionResumeTarget, session.agent, session.appResumeSupported !== false);
    if (configuredTarget !== SessionResumeTarget.Auto) return configuredTarget;
    const requestKey = sessionIdentity(session);
    const existingRequest = sessionResumeTargetRequests.current.get(requestKey);
    if (existingRequest) return existingRequest;
    const request = (async () => {
      try {
        const inferredTarget = await inferSessionResumeTarget(sessionLaunchPayload(session));
        return inferredTarget === SessionResumeTarget.App ? SessionResumeTarget.App : SessionResumeTarget.Terminal;
      } catch (error) {
        logger.warn("session resume target inference failed; using terminal", { error });
        return SessionResumeTarget.Terminal;
      }
    })();
    sessionResumeTargetRequests.current.set(requestKey, request);
    return request;
  }, [sessionResumeTarget]);

  const setSessionArchived = useCallback(async (session: SessionRecord, archived: boolean) => {
    const updated = await setSessionArchivedCommand(session, archived);
    desktopStore.actions.applySessionDelta([updated]);
  }, []);

  const resumeSession = useCallback(async (
    session: SessionRecord,
    requestedTarget?: Exclude<SessionResumeTarget, SessionResumeTarget.Auto>,
    options: { reconcile?: boolean } = {},
  ): Promise<SessionResumeOutcome> => {
    if (!isTauriRuntime()) {
      return {
        status: SessionResumeOutcomeStatus.Failed,
        error: sessionResumeError(
          SessionResumeErrorCode.DesktopRuntimeRequired,
          null,
          false,
          SessionResumeErrorAction.None,
        ),
      };
    }
    const target = requestedTarget ?? await resolveSessionResumeTarget(session);
    if (target === SessionResumeTarget.App) {
      const appUrl = sessionAppDeepLink(session);
      if (appUrl) {
        try {
          await openUrl(appUrl);
          return { status: SessionResumeOutcomeStatus.Launched, target: SessionResumeTarget.App };
        } catch (error) {
          if (requestedTarget) throw error;
          logger.warn("session app resume unavailable; using terminal", { agent: session.agent, error });
        }
      }
      if (requestedTarget && !appUrl) throw new Error(`${session.agent} sessions cannot be resumed in app`);
    }
    const result = await resumeSessionInTerminal(sessionLaunchPayload(session, options));
    if (result.status === SessionResumeOutcomeStatus.ActiveWriterInApp) {
      const appUrl = sessionAppDeepLink(session);
      if (appUrl) {
        await openUrl(appUrl);
        return { status: SessionResumeOutcomeStatus.Launched, target: SessionResumeTarget.App };
      }
      return { status: SessionResumeOutcomeStatus.ActiveWriter, lockPath: result.lockPath };
    }
    if (result.status === SessionResumeOutcomeStatus.ActiveWriter) return result;
    if (result.status === SessionResumeOutcomeStatus.Failed) return result;
    return { status: SessionResumeOutcomeStatus.Launched, target: SessionResumeTarget.Terminal, terminal: result.terminal };
  }, [resolveSessionResumeTarget]);

  const previewAndApply = useCallback((
    command: SkillChangeCommand,
    args: SkillChangeArgs,
    { onApplied }: { onApplied?: () => void } = {},
  ) => {
    const isUpdate = command === SkillChangeCommand.UpdateMany;
    const isDelete = command === SkillChangeCommand.DeleteMany;
    const names = Array.isArray(args.skillIds)
      && args.skillIds.length > 0
      && args.skillIds.every((skillId): skillId is string => typeof skillId === "string" && skillId.trim().length > 0)
      ? args.skillIds
      : undefined;
    if ((isUpdate || isDelete) && !names) {
      const error = "Skill change requires at least one valid skill ID.";
      setSkillUpdateError(error);
      return;
    }
    const previewKey = singleFlightKey("skill-change-preview", { command, args });
    if (skillChangePreviewKey.current === previewKey) return;
    skillChangePreviewKey.current = previewKey;
    return singleFlight(previewKey, async () => {
      const startedAt = performance.now();
      const displayNames = names
        ? names.map((id) => data.skills.find((skill) => skill.id === id)?.name ?? id)
        : [];
      logger.info("skill change preview started", {
        command,
        skillCount: names?.length ?? 0,
      });
      if (isUpdate || isDelete) {
        if (skillChangeDialogCloseTimer.current !== null) {
          window.clearTimeout(skillChangeDialogCloseTimer.current);
          skillChangeDialogCloseTimer.current = null;
        }
        setSkillChangeDialogOpen(true);
      }
      if (isDelete) {
        setPendingSkillChange({ command, args, names: names!, displayNames, preview: null, onApplied });
        return;
      }
      if (isUpdate) {
        setSkillUpdateError("");
        setPendingSkillChange({ command, args, names: names!, displayNames, preview: null, onApplied });
      }
      try {
        const preview = isUpdate
          ? await previewSkillChange(command, args)
          : await previewSkillChangeIfAvailable(command, args);
        if (!preview) {
          logger.warn("skill change preview unavailable", {
            command,
            durationMs: performance.now() - startedAt,
          });
          if (skillChangePreviewKey.current === previewKey) skillChangePreviewKey.current = null;
          return;
        }
        logger.info("skill change preview completed", {
          command,
          durationMs: performance.now() - startedAt,
          canApply: preview.canApply,
          fileChangeCount: preview.plan?.file_changes.changes.length ?? 0,
          gitUpdateCount: preview.plan?.git_updates.length ?? 0,
          mergeIssueCount: preview.plan?.merge_issues.length ?? 0,
        });
        if (isUpdate) {
          setPendingSkillChange((current) => current?.command === command ? { ...current, preview } : current);
        } else {
          setPendingSkillChange({ command, args, names: names!, displayNames, preview, onApplied });
        }
      } catch (error) {
        if (skillChangePreviewKey.current === previewKey) skillChangePreviewKey.current = null;
        logger.error("skill change preview failed", {
          command,
          durationMs: performance.now() - startedAt,
          error,
        });
        const message = `${error}`;
        if (isUpdate) setPendingSkillChange((current) => current?.command === command ? { ...current, previewError: message } : current);
        if (isDelete) setPendingSkillChange((current) => current?.command === command && current.args === args ? { ...current, previewError: message } : current);
      }
    });
  }, [data.skills]);

  const closeSkillChangeDialog = useCallback((open: boolean) => {
    if (open) {
      if (skillChangeDialogCloseTimer.current !== null) {
        window.clearTimeout(skillChangeDialogCloseTimer.current);
        skillChangeDialogCloseTimer.current = null;
      }
      setSkillChangeDialogOpen(true);
      return;
    }
    if (applyingSkillChange) return;
    setSkillChangeDialogOpen(false);
    if (skillChangeDialogCloseTimer.current !== null) window.clearTimeout(skillChangeDialogCloseTimer.current);
    skillChangeDialogCloseTimer.current = window.setTimeout(() => {
      skillChangeDialogCloseTimer.current = null;
      setPendingSkillChange(null);
      skillChangePreviewKey.current = null;
      skillChangeAppliedKey.current = null;
    }, DIALOG_CLOSE_ANIMATION_MS);
  }, [applyingSkillChange]);

  const confirmSkillChange = (resolutions: Record<string, string> = {}) => {
    if (!pendingSkillChange || applyingSkillChange) return;
    const pending = pendingSkillChange;
    const { command, args, names, onApplied } = pending;
    const applyKey = singleFlightKey("skill-change-apply", { command, args, resolutions });
    if (skillChangeAppliedKey.current === applyKey) return;
    skillChangeAppliedKey.current = applyKey;
    return singleFlight(applyKey, async () => {
      const startedAt = performance.now();
      logger.info("skill change apply started", {
        command,
        skillCount: names.length,
        hasPreviewId: Boolean(pending.preview?.previewId),
      });
      const releaseSkillMutation = beginSkillMutation();
      let mutationCommitted = false;
      setApplyingSkillChange(true);
      setPendingSkillChange((current) => current ? { ...current, applyError: undefined } : current);
      if (command === SkillChangeCommand.UpdateMany) setSkillUpdateError("");
      const previewId = command === SkillChangeCommand.UpdateMany
        ? pending.preview?.previewId
        : undefined;
      try {
        const result = await applySkillChange(command, {
          ...args,
          ...(command === SkillChangeCommand.UpdateMany ? { previewId, resolutions } : {}),
        });
        const nextSkills = result.updated ?? result.skills;
        if (nextSkills) {
          commitSkillChangeResult(desktopStore, result);
          if (command === SkillChangeCommand.UpdateMany) desktopStore.actions.clearSkillUpdates(names);
        } else if (command === SkillChangeCommand.DeleteMany) {
          desktopStore.actions.patchSkills([], names);
        } else if (command === SkillChangeCommand.UpdateMany) {
          desktopStore.actions.clearSkillUpdates(names);
        }
        onApplied?.();
        logger.info("skill change apply completed", {
          command,
          durationMs: performance.now() - startedAt,
          applied: result.applied,
          updatedCount: nextSkills?.length ?? 0,
          refreshRequired: result.refreshRequired ?? false,
        });
        if (!nextSkills && (command !== SkillChangeCommand.DeleteMany || result?.refreshRequired)) {
          void refreshSkillList(true);
        }
        mutationCommitted = true;
        releaseSkillMutation();
        setSkillChangeDialogOpen(false);
        if (skillChangeDialogCloseTimer.current !== null) window.clearTimeout(skillChangeDialogCloseTimer.current);
        skillChangeDialogCloseTimer.current = window.setTimeout(() => {
          skillChangeDialogCloseTimer.current = null;
          setPendingSkillChange(null);
          skillChangePreviewKey.current = null;
          skillChangeAppliedKey.current = null;
        }, DIALOG_CLOSE_ANIMATION_MS);
      } catch (error) {
        if (skillChangeAppliedKey.current === applyKey) skillChangeAppliedKey.current = null;
        if (command === SkillChangeCommand.UpdateMany && isStaleSkillUpdatePreviewError(error)) {
          logger.warn("skill change preview stale; refreshing before apply", { command, error });
          skillChangePreviewKey.current = null;
          setPendingSkillChange((current) => current?.command === command
            ? { ...current, preview: null, previewError: undefined, applyError: undefined }
            : current);
          await previewAndApply(command, args, { onApplied });
          return;
        }
        logger.error("skill change apply failed", {
          command,
          durationMs: performance.now() - startedAt,
          error,
        });
        const message = `${error}`;
        setPendingSkillChange((current) => current?.command === command ? { ...current, applyError: message } : current);
      } finally {
        if (!mutationCommitted) releaseSkillMutation();
        setApplyingSkillChange(false);
      }
    });
  };

  const applyVisibility = useCallback(async (names: string[], visibility: SkillVisibility) => {
    const releaseSkillMutation = beginSkillMutation();
    let result: Awaited<ReturnType<typeof applySkillChangeIfAvailable>> = null;
    try {
      desktopStore.actions.setSkillVisibility(names, visibility);
      result = await applySkillChangeIfAvailable(SkillChangeCommand.Set, { skillIds: names, visibility });
      if (result) commitSkillVisibilityResult(desktopStore, result);
    } finally {
      releaseSkillMutation();
    }
    const updatedIds = new Set((result?.updated ?? []).flatMap((skill) => (
      typeof skill.id === "string" ? [skill.id] : []
    )));
    if (!result || names.some((id) => !updatedIds.has(id))) {
      await refreshSkillList(true);
    }
  }, [beginSkillMutation, refreshSkillList]);

  const applyWrapperSkill = useCallback(
    async (args: WrapperArgs) => {
      const release = beginSkillMutation();
      try {
        return await applySkillChangeAndCommit(desktopStore, SkillChangeCommand.Wrap, args);
      } finally {
        release();
      }
    },
    [beginSkillMutation],
  );
  const applySkillUpdates = useCallback(
    (names: string[], onApplied?: () => void) => previewAndApply(SkillChangeCommand.UpdateMany, { skillIds: names }, { onApplied }),
    [previewAndApply],
  );
  const deleteSkills = useCallback(
    (names: string[], onApplied?: () => void) => previewAndApply(SkillChangeCommand.DeleteMany, { skillIds: names }, { onApplied }),
    [previewAndApply],
  );
  const openSkillFromList = useCallback((skill: NormalizedSkill) => {
    setActiveSkillId(skill.id);
    navigateTo(AppPage.SkillDetail);
  }, [navigateTo]);

  const locatePaletteRow = useCallback((nextView: ViewId, rowId: string) => {
    setPaletteLocateRequest({ view: nextView, rowId });
    navigate(nextView);
  }, [navigate]);
  const clearPaletteLocate = useCallback((rowId: string) => {
    setPaletteLocateRequest((current) => current?.rowId === rowId ? null : current);
  }, []);
  const commandPaletteItems = useMemo<CommandPaletteItem[]>(() => {
    const pageById = new Map(navItems.map((item) => [item.id, item]));
    const pageLabel = (page: ViewId) => pageById.get(page === AppPage.SkillDetail ? AppPage.Skills : page)?.label ?? "Overview";
    const pageIcon = (page: ViewId) => pageById.get(page === AppPage.SkillDetail ? AppPage.Skills : page)?.icon;
    const content: CommandPaletteItem[] = [];
    const add = (item: Omit<CommandPaletteItem, "group" | "icon"> & { page: ViewId }) => {
      content.push({ ...item, group: pageLabel(item.page), icon: pageIcon(item.page) });
    };

    filteredData.skills.forEach((skill) => add({
      id: `skill:${skill.id}`,
      page: AppPage.Skills,
        label: skillDisplayName(skill),
      detail: skill.description || skill.agents.map(friendlyAgent).join(", "),
      keywords: [skill.section, ...skill.agents, skill.visibility, ...skill.tags],
      onSelect: () => openSkillById(skill.id),
    }));
    filteredData.prompts.forEach((prompt) => add({
      id: `prompt:${prompt.id}`,
      page: AppPage.Prompts,
        label: promptDisplayName(prompt),
      detail: promptPreview(prompt),
      keywords: prompt.tags,
      onSelect: () => locatePaletteRow(AppPage.Prompts, prompt.id),
    }));
    filteredData.sessions.forEach((session) => add({
      id: `session:${sessionExternalKey(session)}`,
      page: AppPage.Sessions,
        label: formatSessionTitle(sessionTitleValue(session)),
      detail: [friendlyAgent(session.agent), session.project || session.projectPath].filter(Boolean).join(" · "),
      keywords: [session.firstUserMessage ?? "", session.lastUserMessage ?? "", session.model ?? ""],
      onSelect: () => openOverviewSession(session),
    }));
    filteredData.rules.forEach((rule) => add({
      id: `rule:${rule.resolved_path}`,
      page: AppPage.Rules,
      label: ruleTitle(rule) || "Untitled rule",
      detail: formatUserPath(rule.resolved_path),
      keywords: [ruleSearchText(rule)],
      onSelect: () => locatePaletteRow(AppPage.Rules, rule.resolved_path),
    }));
    hookItemsFromRows(filteredData.hooks).forEach((item) => add({
      id: `hook:${item.key}`,
      page: AppPage.Hooks,
        label: hookDisplayName(item.hook),
      detail: [friendlyAgent(item.hook.agent), formatUserPath(item.hook.path)].filter(Boolean).join(" · "),
      keywords: [hookSearchText(item.hook)],
      onSelect: () => locatePaletteRow(AppPage.Hooks, item.key),
    }));
    filteredData.mcp.forEach((server) => add({
      id: `mcp:${mcpRowKey(server)}`,
      page: AppPage.Mcp,
        label: mcpDisplayName(server),
      detail: [friendlyAgent(server.agent), server.transport, server.scope].filter(Boolean).join(" · "),
      keywords: [server.status, server.path],
      onSelect: () => locatePaletteRow(AppPage.Mcp, mcpRowKey(server)),
    }));
    paletteConfigRows.forEach((config) => add({
      id: `config:${config.path}`,
      page: AppPage.Config,
        label: configDisplayName(config),
      detail: [friendlyAgent(config.agent), formatUserPath(config.path), config.profile].filter(Boolean).join(" · "),
      keywords: [config.agent, config.path, config.profile ?? ""],
      onSelect: () => locatePaletteRow(AppPage.Config, config.path),
    }));

    const contentForScope = commandPaletteScope === "current"
      ? content.filter((item) => item.group === pageLabel(view))
      : content;
    if (commandPaletteScope === "current") return contentForScope;
    const pages: CommandPaletteItem[] = navItems.map((item) => ({
      id: `page:${item.id}`,
      label: item.label,
      detail: "Open page",
      group: "Pages",
      icon: item.icon,
      keywords: [item.id],
      onSelect: () => navigate(item.id),
    }));
    return [...pages, ...content];
  }, [commandPaletteScope, filteredData, locatePaletteRow, navigate, openOverviewSession, openSkillById, paletteConfigRows, view]);

  const forceSidebarResizeHover =
    typeof window !== "undefined" &&
    new URLSearchParams(window.location.search).get("forceSidebarResizeHover") === "1";
  const sidebarSize = sidebarCollapsed ? COLLAPSED_SIDEBAR_SIZE : SIDEBAR_SIZE;

  const updateToast = desktopUpdate.status === DesktopUpdateStatus.Available && desktopUpdate.version && !updateNoticeDismissed ? (
    <Toast
      tone="success"
      message={`Tendi ${desktopUpdate.version} is available.`}
      action={{
        label: "Install",
        onClick: () => { void installUpdate(); },
      }}
      onDismiss={() => setUpdateNoticeDismissed(true)}
    />
  ) : desktopUpdate.status === DesktopUpdateStatus.Installing ? (
    <Toast tone="info" message="Installing Tendi update…" />
  ) : desktopUpdate.status === DesktopUpdateStatus.Error && desktopUpdate.error ? (
    <Toast tone="error" message={`Update failed: ${desktopUpdate.error}`} onDismiss={() => setDesktopUpdate({ status: DesktopUpdateStatus.Idle })} />
  ) : null;

  useLayoutEffect(() => {
    sidebarPanelRef.current?.resize(Number.parseFloat(sidebarSize));
  }, [sidebarPanelRef, sidebarSize]);

  return (
    <main className="appShell">
      {updateToast}
      {bundledSkillPrompt ? (
        <Suspense fallback={(
          <DialogLoadingFallback
            title={dialogCopy.bundledSkillSetupTitle}
            label="Loading setup dialog"
            descriptionId="bundled-skill-loading-description"
            onOpenChange={(open) => { if (!open && !bundledSkillBusy) void dismissBundledSkillPrompt(); }}
            description={(
              <>This registers the <code>tendi</code> command on your shell PATH, then installs the
                Tendi skill into <span>{bundledSkillPrompt.target}</span>. Coding agents can search local sessions and
                manage skills; no session data is uploaded.</>
            )}
            showLoading={false}
            actions={(
              <>
                <DialogActionButton variant="secondary" disabled={bundledSkillBusy} onClick={() => { void dismissBundledSkillPrompt(); }}>Skip</DialogActionButton>
                <DialogStatefulButton
                  className="dialogStatefulButtonWide"
                  state={bundledSkillBusy ? AsyncStatus.Loading : AsyncStatus.Idle}
                  loadingLabel="Setting up"
                  variant="primary"
                  aria-label="Set up"
                  disabled={!bundledSkillBusy}
                  onClick={() => { void installBundledSkill(); }}
                >
                  Set up
                </DialogStatefulButton>
              </>
            )}
          />
        )}>
          <BundledSkillInstallDialog
            open={bundledSkillDialogOpen}
            target={bundledSkillPrompt.target}
            busy={bundledSkillBusy}
            error={bundledSkillError}
            onInstall={() => { void installBundledSkill(); }}
            onDismiss={() => { void dismissBundledSkillPrompt(); }}
          />
        </Suspense>
      ) : null}
      {pendingSkillChange ? (
        <DialogShell
          open={skillChangeDialogOpen}
          onOpenChange={closeSkillChangeDialog}
          descriptionId="skill-changes-description"
          contentProps={{ "data-update-preview": pendingSkillChange.command === SkillChangeCommand.UpdateMany }}
        >
          <Suspense fallback={(
            <SkillChangeDialogFallbackContent
              command={pendingSkillChange.command}
              displayNames={pendingSkillChange.displayNames}
              onOpenChange={closeSkillChangeDialog}
              onConfirm={() => { void confirmSkillChange(); }}
            />
          )}>
            <ConfirmSkillChangesDialogContent
              command={pendingSkillChange.command}
              names={pendingSkillChange.names}
              displayNames={pendingSkillChange.displayNames}
              preview={pendingSkillChange.preview ?? null}
              previewError={pendingSkillChange.previewError}
              applyError={pendingSkillChange.applyError}
              busy={applyingSkillChange}
              onOpenChange={closeSkillChangeDialog}
              onConfirm={(resolutions) => { void confirmSkillChange(resolutions); }}
            />
          </Suspense>
        </DialogShell>
      ) : null}
      <CommandPalette
        open={commandPaletteOpen}
        scope={commandPaletteScope}
        items={commandPaletteItems}
        onOpenChange={setCommandPaletteOpen}
        onScopeChange={setCommandPaletteScope}
        emptyMessage={commandPaletteScope === "current" ? "No searchable content on this page." : "No matching content across pages."}
      />
      <PanelGroup
        className={`window ${sidebarCollapsed ? "sidebarCollapsed" : ""} ${forceSidebarResizeHover ? "forceSidebarResizeHover" : ""}`}
        orientation="horizontal"
        disabled
      >
        <Panel
          className="sidebarPanel"
          collapsible={false}
          defaultSize={SIDEBAR_SIZE}
          groupResizeBehavior="preserve-pixel-size"
          minSize={COLLAPSED_SIDEBAR_SIZE}
          maxSize={SIDEBAR_SIZE}
          panelRef={sidebarPanelRef}
          {...({ order: 1 } as Record<string, unknown>)}
        >
          <MemoSidebar
            view={view === AppPage.SkillDetail ? AppPage.Skills : view}
            setView={navigate}
            sources={availableSidebarSources}
            collapsed={sidebarCollapsed}
            setCollapsed={setSidebarCollapsed}
            agentFilter={agentFilter}
            setAgentFilter={setAgentFilter}
            projectScopeFilter={projectScopeFilter}
            setProjectScopeFilter={setProjectScopeFilter}
            updateAvailable={desktopUpdate.status === DesktopUpdateStatus.Available}
          />
        </Panel>
        <Panel className="mainPanel" minSize="520px" {...({ order: 2 } as Record<string, unknown>)}>
          {contentView === AppPage.SkillDetail ? (activeSkill ? (
            <MemoSkillEditorView
              skill={activeSkill}
              skillFilesChanged={skillFilesChanged}
              skills={data.skills}
              back={backToSkills}
              onReadSkillIndexStatus={readSkillIndexStatus}
              skillIndexStatus={skillIndexStatus}
              onOpenSession={openSessionFromLink}
              onOpenSkill={openSkillById}
              onSaved={saveSkillEditorRows}
              onBeginMutation={beginSkillMutation}
            />
          ) : (
            <PlaceholderView title="Skill unavailable" />
          )) : contentView === AppPage.Skills ? (
            <MemoSkillsView
              skills={filteredData.skills}
              projects={projects}
              installedAgentKeys={installedAgentKeys}
              targetOptions={visibleAgentTargets}
              loadingSkills={loadingDomains.has(RuntimeDomainKey.Skills)}
              loadError={domainErrors.skills ?? ""}
              hasRows={data.skills.length > 0}
              checkingUpdates={checkingSkillUpdates}
              updateError={skillUpdateError}
              onRefresh={refreshSkills}
              onSkillsUpdated={applySkillRows}
              onSetVisibility={applyVisibility}
              onApplyWrapper={applyWrapperSkill}
              onApplyUpdates={applySkillUpdates}
              onDeleteSkills={deleteSkills}
              onAddInstalled={applyInstalledSkills}
              onBeginMutation={beginSkillMutation}
              openSkill={openSkillFromList}
            />
          ) : contentView === AppPage.Sessions ? (
            <MemoSessionsView
              sessions={filteredData.sessions as SessionRecord[]}
              developerMode={developerMode}
              loadTranscript={loadSessionTranscript}
              loadTranscriptLocator={loadSessionTranscriptLocator}
              searchTranscript={searchSessionTranscript}
              listSessions={invokeSessionList}
              searchSessions={searchSessionRecords}
              sessionAgentFilter={agentFilter === ALL_AGENT_FILTER ? undefined : agentIdentityKey(agentFilter)}
              loadSessionSkillLinks={loadSessionSkillLinks}
              skillIndexStatus={skillIndexStatus}
              loadingSessions={loadingDomains.has(RuntimeDomainKey.Sessions)}
              sessionListError={sessionListError}
              sessionRefreshError={sessionRefreshError}
              onRefreshSessions={refreshSessionsFromScan}
              onResumeSession={resumeSession}
              onSetSessionArchived={setSessionArchived}
              resolveSessionResumeTarget={resolveSessionResumeTarget}
              sessionResumeTarget={sessionResumeTarget}
              missingSessionProjectPolicy={missingSessionProjectPolicy}
              projects={projects}
              sessionProjects={sessionProjects}
              onOpenSkill={openSkillByPath}
              activeSessionKey={activeSessionKey}
              onSavePrompt={savePromptFromSession}
            />
          ) : contentView === AppPage.Prompts ? (
            <MemoPromptsView
              prompts={filteredData.prompts as ComponentProps<typeof PromptsView>["prompts"]}
              loadingPrompts={loadingDomains.has(RuntimeDomainKey.Prompts)}
              loadError={domainErrors.prompts ?? ""}
              hasRows={data.prompts.length > 0}
              onRefreshPrompts={refreshPromptsForView}
              onSavePrompt={savePromptRecord}
              onDeletePrompts={deletePromptRecords}
              locatePromptId={paletteLocateRequest?.view === AppPage.Prompts ? paletteLocateRequest.rowId : undefined}
              onLocatePromptComplete={clearPaletteLocate}
            />
          ) : contentView === AppPage.Rules ? (
              <MemoRulesView rows={filteredData.rules} skills={data.skills} projects={projects} loadingRows={loadingDomains.has(RuntimeDomainKey.Rules)} loadError={domainErrors.rules ?? ""} hasRows={data.rules.length > 0} onRetry={retryRulesForView} onOpenSkill={openSkillById} onDeleteRules={deleteRules} onRuleSaved={patchRuleSha256} onRuleLocationsApplied={applyRuleLocations} onBeginMutation={() => beginCatalogMutation(RuntimeDomainKey.Rules)} locateRuleId={paletteLocateRequest?.view === AppPage.Rules ? paletteLocateRequest.rowId : undefined} onLocateRuleComplete={clearPaletteLocate} />
            ) : contentView === AppPage.Hooks ? (
              <MemoHooksView rows={filteredData.hooks} projects={projects} loadingRows={loadingDomains.has(RuntimeDomainKey.Hooks)} loadError={domainErrors.hooks ?? ""} hasRows={data.hooks.length > 0} onRetry={retryHooksForView} onDeleteHook={deleteHook} onDeleteHooks={deleteHooks} onSetHookEnabled={setHookEnabled} onSetHooksEnabled={setHooksEnabled} onReviewHook={reviewHook} locateHookId={paletteLocateRequest?.view === AppPage.Hooks ? paletteLocateRequest.rowId : undefined} onLocateHookComplete={clearPaletteLocate} />
            ) : contentView === AppPage.Mcp ? (
            <MemoDataListView title="MCP" rows={filteredData.mcp} columns={mcpColumns} loading={loadingDomains.has(RuntimeDomainKey.Mcp)} loadError={domainErrors.mcp ?? ""} hasRows={data.mcp.length > 0} onRetry={retryMcpForView} onSetMcpEnabled={setMcpEnabled} onSetMcpEnabledMany={setMcpEnabledMany} onProbeMcp={probeMcp} locateMcpId={paletteLocateRequest?.view === AppPage.Mcp ? paletteLocateRequest.rowId : undefined} onLocateMcpComplete={clearPaletteLocate} />
          ) : contentView === AppPage.Config ? (
            <MemoConfigView activeProfiles={configProfiles} onActiveProfilesChange={(profiles) => desktopStore.actions.patchSettings({ configProfiles: profiles })} locateConfigId={paletteLocateRequest?.view === AppPage.Config ? paletteLocateRequest.rowId : undefined} onLocateConfigComplete={clearPaletteLocate} onConfigRowsChange={setPaletteConfigRows} />
          ) : contentView === AppPage.Settings ? (
            <MemoSettingsView
              appearance={appearance}
              themePreferences={themePreferences}
              fontFamily={fontFamily}
              terminal={terminal}
              editor={editor}
              additionalSessionRoots={additionalSessionRoots}
              appIcon={appIcon}
              developerMode={developerMode}
              sessionResumeTarget={sessionResumeTarget}
              missingSessionProjectPolicy={missingSessionProjectPolicy}
              onAppearanceChange={changeAppearance}
              onFontFamilyChange={(value) => desktopStore.actions.patchSettings({ fontFamily: value })}
              onTerminalChange={(value) => desktopStore.actions.patchSettings({ terminal: value })}
              onEditorChange={(value) => desktopStore.actions.patchSettings({ editor: value })}
              onAdditionalSessionRootsChange={(value) => desktopStore.actions.patchSettings({ additionalSessionRoots: value })}
              onScanAdditionalSessions={refreshSessionsFromScan}
              onDeveloperModeChange={(value) => desktopStore.actions.patchSettings({ developerMode: value })}
              onSessionResumeTargetChange={(value) => desktopStore.actions.patchSettings({ sessionResumeTarget: value })}
              onMissingSessionProjectPolicyChange={(value) => desktopStore.actions.patchSettings({ missingSessionProjectPolicy: value })}
              onAppIconChange={changeAppIcon}
              projects={projects}
              onProjectsScanned={handleProjectsScanned}
              appSettingsLoading={appSettings.loading}
              appSettingsLoadError={appSettings.error}
              onRetryAppSettings={retryAppSettings}
              update={desktopUpdate}
              lastUpdateCheckAt={lastUpdateCheckAt}
              onCheckForUpdates={checkForUpdatesManually}
              onInstallUpdate={installUpdateManually}
              onSkillsUpdated={applySkillRows}
              onBeginSkillMutation={beginSkillMutation}
              installedAgentKeys={installedAgentKeys}
              targetOptions={visibleAgentTargets}
              onThemeChange={handleThemeChange}
            />
          ) : contentView === AppPage.Overview ? (
            <OverviewView
              counts={overviewCounts}
              hookReviewCount={overviewHookReviewCount}
              sessions={filteredData.sessions as SessionRecord[]}
              skillUpdateCount={overviewSkillUpdateCount}
              onRetryAnalyticsRevision={refreshAnalyticsRevision}
              agentFilter={agentFilter}
              overviewCountsLoaded={overviewCountsLoaded}
              overviewCountErrors={overviewCountErrors}
              onRetryCounts={retryCatalogCounts}
              sessionListStatus={sessionListStatus}
              sessionListError={sessionListError}
              onNavigate={navigateToDomain}
              onOpenSession={openOverviewSession}
            />
          ) : (
            <PlaceholderView title={activeNav?.label ?? "Overview"} />
          )}
        </Panel>
      </PanelGroup>
      <AssistantOrb
        agent={assistantAgentOptions[0]?.value ?? ""}
        agentLabel={assistantAgentOptions[0]?.label ?? ""}
        agentOptions={assistantAgentOptions}
        workspace={assistantWorkspace}
        getContext={getAssistantContext}
      />
    </main>
  );
}
