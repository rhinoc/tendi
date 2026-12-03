import { Tooltip } from "../components/shared/Tooltip.tsx";
import { lazy, Suspense, useCallback, useDeferredValue, useEffect, useMemo, useState, type ComponentType, type ReactNode } from "react";
import { ContextMenu, DropdownMenu } from "radix-ui";
import { ArrowRightLeft, Code2, Copy, FolderOpen, Info, ScrollText, SearchX, Trash2 } from "lucide-react";
import { Group as PanelGroup, Panel } from "react-resizable-panels";

import { DataTable } from "../components/DataTable.tsx";
import { ColumnDataType, type ColumnDef, type SortState } from "../components/DataTable.types";
import { SortDirection } from "../lib/sort.ts";
import { useTabState } from "../lib/tab-state.ts";
import { discardEditorDraft, releaseCleanEditorDraft, updateEditorDraft, useEditorDraft } from "../lib/editor-draft-state.ts";
import { DiffLineKind } from "../lib/diff.ts";
import { AgentChips } from "../components/shared/AgentChips.tsx";
import { CopyButton } from "../components/shared/CopyButton.tsx";
import { CopyPathMenuItem, DeleteMenuItem, OpenInEditorMenuItem, RevealInFinderMenuItem } from "../components/shared/DataTableMenus.tsx";
import { DataTableSelectionActions, renderDataTableSelectionMenu, type DataTableSelectionActionDefinition } from "../components/shared/DataTableSelectionActions.tsx";
import { DetailPanel } from "../components/shared/DetailPanel.tsx";
import { DetailPanelHost } from "../components/shared/DetailPanelHost.tsx";
import { DeleteConfirmationDialog } from "../components/shared/DeleteConfirmationDialog.tsx";
import { DiscardChangesDialog } from "../components/shared/DiscardChangesDialog.tsx";
import { EmptyState } from "../components/shared/EmptyState.tsx";
import { EditorStatePlaceholder } from "../components/shared/EditorStatePlaceholder.tsx";
import { InfoDropdownMenu } from "../components/shared/InfoDropdownMenu.tsx";
import { InfoSection } from "../components/shared/InfoSection.tsx";
import { IconButton } from "../components/shared/IconButton.tsx";
import { LoadErrorState } from "../components/shared/LoadErrorState.tsx";
import { LoadingState } from "../components/shared/LoadingState.tsx";
import { PageHeader } from "../components/shared/PageHeader.tsx";
import { RowActionsMenu } from "../components/shared/RowActionsMenu.tsx";
import { SearchField } from "../components/shared/SearchField.tsx";
import { Toast } from "../components/shared/Toast.tsx";
import type { SkillDependencyRecord } from "../features/skills/SkillDependencyGraph.tsx";
import { ruleColumns as sharedRuleColumns } from "../lib/tableColumns.tsx";
import { actionLabels, copiedPathLabel, copyPathLabel, EMPTY_DISPLAY_VALUE, revealPathLabel, RULE_FREEZE_COLUMN, scopeColumnFromValue, selectionDeleteLabel, TableSelectionActionId, TauriCommand, diffPreview, formatUserPath, friendlyAgent, ruleAgents, ruleKey, ruleSelectionActionIds, ruleKinds, ruleScopes, ruleSourcePaths, ruleTitle, safeInvoke, suppressNextClick, type ProjectSummary, type RuleRecord } from "../lib/index.ts";
import { ruleSkillReferences, selectRuleListView } from "../controllers/rule-controller.ts";
import { ruleHasGlobalSource } from "../lib/rules.ts";
import type { CatalogMutationResponse } from "../lib/runtime-gateway.ts";
import { RuleLocationDialog } from "../features/rules/RuleLocationDialog.tsx";
import { useRuleEditor } from "../features/rules/useRuleEditor.ts";
import { useRuleOperations } from "../features/rules/useRuleOperations.ts";

const MarkdownFilePane = lazy(() => import("../components/shared/MarkdownFilePane.tsx").then(({ MarkdownFilePane: component }) => ({ default: component })));

type RuleItem = { key: string; rule: RuleRecord };
type RuleTableRow = RuleItem & { id: string };

type RuleMenuComponents = {
  Item: ComponentType<{
    className?: string;
    disabled?: boolean;
    key?: string;
    onSelect?: () => void;
    children?: ReactNode;
  }>;
  Separator: ComponentType<{ className?: string }>;
};

function ruleSelectionActions(
  selectedRows: RuleTableRow[],
  Menu: RuleMenuComponents,
  requestDeleteRules: (rows: RuleTableRow[]) => void,
  filterDeletableRules: (rows: readonly RuleTableRow[]) => RuleTableRow[],
  manageLocations: (rule: RuleRecord) => void,
  deleting: boolean,
): DataTableSelectionActionDefinition[] {
  const row = selectedRows.length === 1 ? selectedRows[0] : undefined;
  if (selectedRows.length === 0 || ruleSelectionActionIds(selectedRows.length).length === 0) return [];
  const path = row ? row.rule.resolved_path : "";
  const deletable = filterDeletableRules(selectedRows);
  const deleteLabel = selectionDeleteLabel("rule", selectedRows.length);
  const canManageLocations = row && ruleHasGlobalSource(row.rule);
  const openLocations = () => {
    if (!row || !canManageLocations) return;
    manageLocations(row.rule);
  };
  const locationLabel = "Manage locations";
  const actions: Record<string, DataTableSelectionActionDefinition> = {
    [TableSelectionActionId.OpenEditor]: {
      id: TableSelectionActionId.OpenEditor,
      direct: <button aria-label={actionLabels.openInEditor} disabled={!path} onClick={() => path && safeInvoke(TauriCommand.OpenInEditor, { path })}><Code2 size={15} /><span>{actionLabels.openInEditor}</span></button>,
      menu: <OpenInEditorMenuItem Menu={Menu} path={path} />,
      measure: <><Code2 size={15} /><span>{actionLabels.openInEditor}</span></>,
    },
    [TableSelectionActionId.Reveal]: {
      id: TableSelectionActionId.Reveal,
      direct: <button aria-label={actionLabels.revealInFinder} disabled={!path} onClick={() => path && safeInvoke(TauriCommand.RevealInFinder, { path })}><FolderOpen size={15} /><span>{actionLabels.revealInFinder}</span></button>,
      menu: <RevealInFinderMenuItem Menu={Menu} path={path} />,
      measure: <><FolderOpen size={15} /><span>{actionLabels.revealInFinder}</span></>,
      separatorBefore: true,
    },
    [TableSelectionActionId.CopyPath]: {
      id: TableSelectionActionId.CopyPath,
      direct: <CopyButton value={path} disabled={!path} copyLabel={actionLabels.copyPath} copiedLabel={actionLabels.pathCopied} iconSize={15}>{actionLabels.copyPath}</CopyButton>,
      menu: <CopyPathMenuItem Menu={Menu} path={path} />,
      measure: <><Copy size={15} /><span>{actionLabels.copyPath}</span></>,
    },
    [TableSelectionActionId.Locations]: {
      id: TableSelectionActionId.Locations,
      direct: <button aria-label={locationLabel} onClick={openLocations}><ArrowRightLeft size={15} /><span>{locationLabel}</span></button>,
      menu: <Menu.Item className="menuItem" onSelect={() => { suppressNextClick(); openLocations(); }}><ArrowRightLeft size={14} />{locationLabel}</Menu.Item>,
      measure: <><ArrowRightLeft size={15} /><span>{locationLabel}</span></>,
    },
    [TableSelectionActionId.Delete]: {
      id: TableSelectionActionId.Delete,
      direct: <button type="button" className="danger" aria-label={deleteLabel} disabled={deletable.length === 0 || deleting} onClick={() => requestDeleteRules(deletable)}><Trash2 size={15} /><span>{deleteLabel}</span></button>,
      menu: <DeleteMenuItem Menu={Menu} label={deleteLabel} disabled={deletable.length === 0 || deleting} onSelect={() => requestDeleteRules(deletable)} />,
      measure: <><Trash2 size={15} /><span>{deleteLabel}</span></>,
      separatorBefore: true,
    },
  };
  return ruleSelectionActionIds(selectedRows.length)
    .filter((id) => id !== TableSelectionActionId.Locations || canManageLocations)
    .map((id) => actions[id]);
}

function RuleActionsCell({ rule, requestDeleteRules, filterDeletableRules, manageLocations, deleting }: { rule: RuleRecord; requestDeleteRules: (rows: RuleTableRow[]) => void; filterDeletableRules: (rows: readonly RuleTableRow[]) => RuleTableRow[]; manageLocations: (rule: RuleRecord) => void; deleting: boolean }) {
  return (
    <RowActionsMenu
      ariaLabel={`Rule actions for ${ruleTitle(rule)}`}
      onOpenChange={(open) => { if (!open) suppressNextClick(); }}
    >
      {renderDataTableSelectionMenu(ruleSelectionActions([{ key: ruleKey(rule), id: ruleKey(rule), rule }], DropdownMenu, requestDeleteRules, filterDeletableRules, manageLocations, deleting))}
    </RowActionsMenu>
  );
}

function RuleInfoMenu({
  rule,
  referencedSkills,
  onOpenSkill,
}: {
  rule: RuleRecord;
  referencedSkills: SkillDependencyRecord[];
  onOpenSkill?: (skillId: string) => void;
}) {
  const title = ruleTitle(rule);
  const path = rule.resolved_path;
  const displayPath = formatUserPath(path);
  const agents = ruleAgents(rule);
  const agentLabels = agents.map((agent) => friendlyAgent(agent)).join(", ");
  const kind = ruleKinds(rule);
  const sources = ruleSourcePaths(rule);
  return (
    <InfoDropdownMenu
      trigger={(
        <IconButton className="threadPanelToggle" aria-label="Show rule info">
          <Info size={15} />
        </IconButton>
      )}
      label="Rule info"
      title={title}
      contentClassName="ruleInfoContent"
    >
            <InfoSection label="Agents">
                <AgentChips agents={agents} />
                <span className="ruleInfoValue">{agentLabels}</span>
            </InfoSection>
            <InfoSection label="Scope"><span className="ruleInfoValue">{ruleScopes(rule)}</span></InfoSection>
            {kind !== title && (
              <InfoSection label="Kind"><span className="ruleInfoValue">{kind}</span></InfoSection>
            )}
            {path && (
              <InfoSection label="Path" className="ruleInfoPath">
                  <Tooltip content={displayPath} onlyWhenTruncated><code>{displayPath}</code></Tooltip>
                  <IconButton
                    aria-label={revealPathLabel("rule")}
                    onClick={() => safeInvoke(TauriCommand.RevealInFinder, { path })}
                  >
                    <FolderOpen size={13} />
                  </IconButton>
                  <CopyButton iconOnly value={path} copyLabel={copyPathLabel("rule")} copiedLabel={copiedPathLabel("rule")} />
              </InfoSection>
            )}
            {(sources.length > 1 || sources[0] !== path) && (
              <InfoSection label="Sources" className="ruleInfoPath" valueLine={false}>
                {sources.map((sourcePath) => (
                  <div key={sourcePath} className="infoValueLine">
                    <AgentChips agents={ruleAgents(rule, sourcePath)} />
                    <Tooltip content={formatUserPath(sourcePath)} onlyWhenTruncated><code>{formatUserPath(sourcePath)}</code></Tooltip>
                  </div>
                ))}
              </InfoSection>
            )}
            {referencedSkills.length > 0 && (
              <InfoSection label="Referenced skills" valueLine={false}>
                <div className="ruleInfoSkillRefs">
                  {referencedSkills.map((skill) => (
                    <button
                      key={skill.id}
                      disabled={!onOpenSkill || !skill.id}
                      onClick={() => skill.id && onOpenSkill?.(skill.id)}
                    >
                      {skill.name}
                    </button>
                  ))}
                </div>
              </InfoSection>
            )}
    </InfoDropdownMenu>
  );
}

export function RulesView({
  rows,
  skills = [],
  loadingRows = false,
  loadError = "",
  hasRows = false,
  onRetry,
  onOpenSkill,
  onDeleteRules,
  onRuleSaved,
  onRuleLocationsApplied,
  locateRuleId,
  onLocateRuleComplete,
  projects,
  onBeginMutation,
}: {
  rows: RuleRecord[];
  skills?: SkillDependencyRecord[];
  loadingRows?: boolean;
  loadError?: string;
  hasRows?: boolean;
  onRetry?: () => void;
  onOpenSkill?: (skillId: string) => void;
  onDeleteRules?: (paths: string[]) => Promise<CatalogMutationResponse>;
  onBeginMutation: () => () => void;
  onRuleSaved?: (path: string, sha256: string) => void;
  onRuleLocationsApplied: (previousPath: string, rule: RuleRecord) => void;
  locateRuleId?: string;
  onLocateRuleComplete?: (id: string) => void;
  projects?: ProjectSummary[];
}) {
  const projectList = projects ?? [];
  const [query, setQuery] = useTabState("rules.query", "");
  const ruleView = useMemo(() => selectRuleListView(rows, query), [query, rows]);
  const { items: ruleItems, tableRows } = ruleView;
  const [activeKey, setActiveKey] = useTabState("rules.activeKey", ruleItems[0]?.key ?? "");
  const [selected, setSelected] = useState<string[]>([]);
  const [sort, setSort] = useTabState<SortState>("rules.sort.source", { key: "source", direction: SortDirection.Asc });
  const [detailCollapsed, setDetailCollapsed] = useTabState("rules.detailCollapsed", false);
  const [showDiscardDialog, setShowDiscardDialog] = useState(false);
  const [pendingKey, setPendingKey] = useState("");
  const [pendingDeletePaths, setPendingDeletePaths] = useState<string[]>([]);
  const [pendingDeleteConfirmRows, setPendingDeleteConfirmRows] = useState<RuleTableRow[]>([]);
  const [selectedDeletePaths, setSelectedDeletePaths] = useState<string[]>([]);
  const [locationDialog, setLocationDialog] = useState<{ rule: RuleRecord; open: boolean; opening: number }>();
  const manageLocations = useCallback((rule: RuleRecord) => {
    setLocationDialog((current) => ({ rule, open: true, opening: (current?.opening ?? 0) + 1 }));
  }, []);
  const closeLocations = useCallback(() => {
    setLocationDialog((current) => current && { ...current, open: false });
  }, []);
  const [ruleLocatorRequest, setRuleLocatorRequest] = useState("");
  const clearSelection = useCallback(() => setSelected([]), []);
  const clearPendingDelete = useCallback(() => setPendingDeleteConfirmRows([]), []);
  const {
    deleting,
    deleteError,
    clearDeleteError,
    filterDeletableRules,
    confirmDeleteRules: deleteRules,
  } = useRuleOperations({ onDeleteRules, clearPendingDelete, clearSelection });
  const normalizedQuery = query.trim().toLowerCase();
  useEffect(() => {
    if (!locateRuleId) return;
    setQuery("");
    setRuleLocatorRequest(locateRuleId);
  }, [locateRuleId]);
  const completeRuleLocator = useCallback((id: string) => {
    setRuleLocatorRequest((current) => current === id ? "" : current);
    onLocateRuleComplete?.(id);
  }, [onLocateRuleComplete]);
  const activeItem = useMemo(() => ruleItems.find((item) => item.key === activeKey), [activeKey, ruleItems]);
  const activeRule = activeItem?.rule ?? null;
  const ruleDraftKey = `rules:${activeRule?.resolved_path ?? "__none__"}`;
  const draft = useEditorDraft(ruleDraftKey);
  useEffect(() => () => releaseCleanEditorDraft(ruleDraftKey), [ruleDraftKey]);
  const { hasLoadedRule, loading, loadFailed, retryLoad, save } = useRuleEditor({
    rule: activeRule,
    resourceKey: ruleDraftKey,
    draft,
    onBeginMutation,
    onRuleSaved,
  });
  const content = draft.content;
  const ruleLoadError = loadFailed ? "Could not load rule. Try again." : "";
  const deferredContent = useDeferredValue(content);
  const referencedSkills = useMemo(
    () => ruleSkillReferences(content, skills, activeRule),
    [activeRule, content, skills],
  );
  const dirty = content !== draft.originalContent;
  const diffLines = useMemo(
    () => loading || !dirty ? [] : diffPreview(draft.originalContent, deferredContent),
    [deferredContent, dirty, draft.originalContent, loading],
  );
  const diffStats = useMemo(
    () => diffLines.reduce(
      (counts: { added: number; removed: number }, line: { kind?: string }) => ({
        added: counts.added + (line.kind === DiffLineKind.Added ? 1 : 0),
        removed: counts.removed + (line.kind === DiffLineKind.Removed ? 1 : 0),
      }),
      { added: 0, removed: 0 },
    ),
    [diffLines],
  );
  const requestDeleteRules = useCallback((items: RuleTableRow[]) => {
    const deletable = filterDeletableRules(items);
    if (deletable.length === 0) return;
    setSelectedDeletePaths(deletable.flatMap(({ rule }) => {
      const paths = ruleSourcePaths(rule);
      return paths.length === 1 ? paths : [];
    }));
    setPendingDeleteConfirmRows(deletable);
  }, [filterDeletableRules]);
  const deletePaths = [...new Set(pendingDeleteConfirmRows.flatMap(({ rule }) => ruleSourcePaths(rule)))];
  const chooseDeletePaths = pendingDeleteConfirmRows.some(({ rule }) => ruleSourcePaths(rule).length > 1);
  const deletesSharedTarget = pendingDeleteConfirmRows.some(({ rule }) =>
    selectedDeletePaths.includes(rule.resolved_path)
      && rule.sources.some((source) => !selectedDeletePaths.includes(source.path)));
  const confirmDeleteRules = () => {
    const removesActiveRule = activeRule && (
      selectedDeletePaths.includes(activeRule.resolved_path)
        || activeRule.sources.every((source) => selectedDeletePaths.includes(source.path))
    );
    if (dirty && removesActiveRule) {
      setPendingKey("");
      setPendingDeletePaths(selectedDeletePaths);
      setPendingDeleteConfirmRows([]);
      setShowDiscardDialog(true);
      return;
    }
    void deleteRules(selectedDeletePaths);
  };
  const applyRuleLocations = (previousPath: string, rule: RuleRecord) => {
    if (activeKey === previousPath && previousPath !== rule.resolved_path) {
      if (dirty) {
        updateEditorDraft(`rules:${rule.resolved_path}`, draft);
        discardEditorDraft(ruleDraftKey);
      }
      setActiveKey(rule.resolved_path);
    }
    clearSelection();
    onRuleLocationsApplied(previousPath, rule);
  };
  const columns = useMemo((): ColumnDef<RuleTableRow>[] => [
    {
      key: "source",
      header: "Rule",
      type: ColumnDataType.Text,
      sticky: true,
      sortable: true,
      sortValue: (row) => ruleTitle(row.rule).toLowerCase(),
      width: "var(--data-freeze-column-width, 292px)",
      render: (row) => {
        const path = row.rule.resolved_path;
        const displayPath = formatUserPath(path);
        return (
          <>
            <span className="dataCellTitle">{ruleTitle(row.rule)}</span>
            <Tooltip content={displayPath} onlyWhenTruncated><span className="dataCellSub">{displayPath || EMPTY_DISPLAY_VALUE}</span></Tooltip>
          </>
        );
      },
    },
    ...sharedRuleColumns<RuleTableRow>((row) => row.rule, manageLocations),
    ...(projectList.length > 0 ? [scopeColumnFromValue<RuleTableRow>((row) => ruleScopes(row.rule))] : []),
    {
      key: "actions",
      header: "",
      width: "40px",
      render: (row) => <RuleActionsCell rule={row.rule} requestDeleteRules={requestDeleteRules} filterDeletableRules={filterDeletableRules} manageLocations={manageLocations} deleting={deleting} />,
    },
  ], [deleting, filterDeletableRules, manageLocations, projectList, requestDeleteRules]);
  const rowContextMenu = useCallback((row: RuleTableRow, { selectedRows, selected: isSelected }: { selectedRows: RuleTableRow[]; selected: boolean }) => {
    const actionRows = isSelected ? selectedRows : [row];
    const actions = ruleSelectionActions(actionRows, ContextMenu, requestDeleteRules, filterDeletableRules, manageLocations, deleting);
    return actions.length > 0 ? renderDataTableSelectionMenu(actions) : null;
  }, [deleting, filterDeletableRules, manageLocations, requestDeleteRules]);
  const bottomBar = useCallback((selectedRows: RuleTableRow[]) => (
    <DataTableSelectionActions actions={ruleSelectionActions(selectedRows, DropdownMenu, requestDeleteRules, filterDeletableRules, manageLocations, deleting)} ariaLabel="More selected rule actions" />
  ), [deleting, filterDeletableRules, manageLocations, requestDeleteRules]);

  useEffect(() => {
    if (!activeKey && ruleItems[0]) setActiveKey(ruleItems[0].key);
    if (activeKey && !ruleItems.some((item) => item.key === activeKey) && !dirty) {
      setActiveKey(ruleItems[0]?.key ?? "");
    }
  }, [activeKey, dirty, ruleItems]);

  useEffect(() => {
    setSelected((current) => current.filter((key) => ruleItems.some((item) => item.key === key)));
  }, [ruleItems]);

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "s") {
        event.preventDefault();
        save();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [save]);

  const openRule = (key: string) => {
    if (key === activeKey) return;
    if (dirty) {
      setPendingKey(key);
      setShowDiscardDialog(true);
      return;
    }
    setActiveKey(key);
    setDetailCollapsed(false);
  };

  const discardAndOpenPending = () => {
    if (pendingDeletePaths.length > 0) {
      updateEditorDraft(ruleDraftKey, (current) => ({ ...current, content: current.originalContent }));
      void deleteRules(pendingDeletePaths);
      return;
    }
    if (pendingKey) {
      updateEditorDraft(ruleDraftKey, (current) => ({ ...current, content: current.originalContent }));
      setActiveKey(pendingKey);
      setDetailCollapsed(false);
      setPendingKey("");
    }
  };

  return (
    <PanelGroup className="sessionsLayout rulesLayout" orientation="horizontal">
      {locationDialog && (
        <RuleLocationDialog
          key={locationDialog.opening}
          open={locationDialog.open}
          rule={locationDialog.rule}
          onBeginMutation={onBeginMutation}
          onClose={closeLocations}
          onApplied={applyRuleLocations}
        />
      )}
      <DiscardChangesDialog
        open={showDiscardDialog}
        onOpenChange={(open) => {
          setShowDiscardDialog(open);
          if (!open) {
            setPendingDeletePaths([]);
            setPendingKey("");
          }
        }}
        onDiscard={discardAndOpenPending}
      />
      <DeleteConfirmationDialog
        open={pendingDeleteConfirmRows.length > 0}
        items={deletePaths}
        formatItem={formatUserPath}
        selection={chooseDeletePaths ? { items: selectedDeletePaths, onChange: setSelectedDeletePaths } : undefined}
        description={deletesSharedTarget ? "Deleting the shared file will break the remaining links to it." : undefined}
        itemLabel="rule"
        busy={deleting}
        onOpenChange={(open) => { if (!open) setPendingDeleteConfirmRows([]); }}
        onConfirm={confirmDeleteRules}
      />
      <Panel className="sessionListPanel ruleListPanel" defaultSize="54%" minSize="360px">
        <div className="sessionListPane ruleListPane">
          <PageHeader title="Rules" compact>
            <SearchField pageSearch placeholder="Search rules" value={query} onChange={(event) => setQuery(event.target.value)} onClear={() => setQuery("")} />
          </PageHeader>
          {loadError && hasRows ? <LoadErrorState message={loadError} onRetry={onRetry} /> : null}
          {deleteError ? <Toast tone="error" message={deleteError} onDismiss={clearDeleteError} /> : null}
          <div className="sessionListBody">
            <DataTable
              rows={tableRows}
              columns={columns}
              getRowId={(row) => row.key}
              getRowLabel={(row) => ruleTitle(row.rule)}
              selectable
              selectedIds={selected}
              onSelectionChange={setSelected}
              onDeleteSelected={requestDeleteRules}
              enableMarquee
              scrollRestorationKey="rules.list"
              sort={sort}
              onSortChange={setSort}
              freezeColumn={RULE_FREEZE_COLUMN}
              onRowClick={(row) => openRule(row.key)}
              scrollToRowId={ruleLocatorRequest}
              onScrollToRowComplete={completeRuleLocator}
              rowContextMenu={rowContextMenu}
              bottomBar={bottomBar}
              bottomBarActionsClassName="selectionActions"
              bottomBarCheckboxLabel="Select visible rules from toolbar"
              selectionLabel="rules"
              loading={loadingRows && !hasRows}
              loadingLabel="Loading rules"
              emptyState={loadError && !hasRows ? <LoadErrorState message={loadError} onRetry={onRetry} /> : (
                <EmptyState
                  icon={normalizedQuery ? <SearchX size={21} strokeWidth={1.8} /> : <ScrollText size={27} strokeWidth={1.55} />}
                  iconTone={normalizedQuery ? "muted" : "accent"}
                  title={normalizedQuery ? "No rules match this search" : "No rules found"}
                  description={normalizedQuery ? "Try another search." : "Try another agent filter."}
                />
              )}
            />
          </div>
        </div>
      </Panel>
      <DetailPanelHost
        collapsed={detailCollapsed}
        onExpand={() => setDetailCollapsed(false)}
        expandLabel="Expand rule detail"
        railLabel={activeRule ? ruleTitle(activeRule) : "Rule detail"}
        hasSelection={Boolean(activeRule)}
        emptyState={<EmptyState compact title="Select a rule to view its contents." />}
        variant="ruleEditor"
      >
        {activeRule ? (
          <DetailPanel
            variant="ruleEditor"
            title={ruleTitle(activeRule)}
            collapseLabel="Collapse rule detail"
            onCollapse={() => setDetailCollapsed(true)}
            headerActions={(
              <RuleInfoMenu
                rule={activeRule}
                referencedSkills={referencedSkills}
                onOpenSkill={onOpenSkill}
              />
            )}
          >
            {!hasLoadedRule && ruleLoadError ? (
              <div className="ruleEditorLoading">
                <LoadErrorState message={ruleLoadError} onRetry={retryLoad} />
              </div>
            ) : !hasLoadedRule ? (
              <EditorStatePlaceholder className="ruleEditorLoading" label="Loading rule" />
            ) : (
              <div className="ruleEditorContent">
                <Suspense fallback={<EditorStatePlaceholder className="ruleEditorLoading" label="Loading editor" />}>
                  <MarkdownFilePane
                    activePath={activeRule.resolved_path}
                    dirty={dirty}
                    diffStats={diffStats}
                    content={content}
                    originalContent={draft.originalContent}
                    copyablePath
                    onSave={save}
                    onChange={(nextContent: string) => updateEditorDraft(ruleDraftKey, (current) => ({ ...current, content: nextContent }))}
                  />
                </Suspense>
                {loading ? (
                  <div className="ruleEditorStatusOverlay" aria-live="polite">
                    <LoadingState label="Refreshing rule" />
                  </div>
                ) : ruleLoadError ? (
                  <div className="ruleEditorStatusOverlay">
                    <LoadErrorState message={ruleLoadError} onRetry={retryLoad} />
                  </div>
                ) : null}
              </div>
            )}
          </DetailPanel>
        ) : null}
      </DetailPanelHost>
    </PanelGroup>
  );
}
