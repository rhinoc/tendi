import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { ChevronDown, ChevronRight, RefreshCw } from "lucide-react";
import { Dialog } from "radix-ui";

import { Button } from "../../components/shared/Button.tsx";
import { CollapsibleAccordion, type CollapsibleAccordionItem } from "../../components/shared/CollapsibleAccordion.tsx";
import { CopyButton } from "../../components/shared/CopyButton.tsx";
import { DialogActionButton } from "../../components/shared/DialogActionButton.tsx";
import { DialogShell } from "../../components/shared/DialogShell.tsx";
import { IconButton } from "../../components/shared/IconButton.tsx";
import { LoadErrorState } from "../../components/shared/LoadErrorState.tsx";
import { LoadingIcon } from "../../components/shared/LoadingIcon.tsx";
import { LoadingState } from "../../components/shared/LoadingState.tsx";
import { SegmentedControl, SegmentedControlItem } from "../../components/shared/SegmentedControl.tsx";
import { SelectionCheckbox } from "../../components/shared/SelectionCheckbox.tsx";
import { Toast } from "../../components/shared/Toast.tsx";
import "../../components/shared/dialog-action-bar.css";
import { formatRelativeTime, subscribeDaemonEvents } from "../../lib/index.ts";
import { RuntimeEventName } from "../../lib/generated/runtime-events.ts";
import {
  configurePeerSync,
  discoverPeerSyncMains,
  readPeerSyncCatalog,
  readPeerSyncStatus,
  testPeerSyncConnection,
  type PeerSyncCatalogResponse,
  type PeerSyncCategories,
  type PeerSyncDiscoverResponse,
  type PeerSyncRole,
  type PeerSyncStatusResponse,
} from "../../lib/runtime-gateway.ts";
import "./PeerSyncSettings.css";

const DEFAULT_LISTEN_ADDR = "0.0.0.0:17890";
const ACCORDION_RADIUS = 12;

type SyncCategoryKey = keyof PeerSyncCategories;
type SyncDialogTab = "connection" | "items";

const categoryDefinitions: Array<{ key: SyncCategoryKey; label: string }> = [
  { key: "skills", label: "Skills" },
  { key: "mcp", label: "MCP" },
  { key: "rules", label: "Rules" },
  { key: "hooks", label: "Hooks" },
  { key: "prompts", label: "Prompts" },
];

function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : `${error}`;
}

function parsePairUri(input: string): { remoteUrl: string; syncToken: string } | null {
  const trimmed = input.trim();
  if (!trimmed.startsWith("tendi-sync://")) return null;
  const rest = trimmed.slice("tendi-sync://".length);
  const hashIndex = rest.lastIndexOf("#");
  if (hashIndex <= 0) return null;
  const addr = rest.slice(0, hashIndex).trim();
  const token = rest.slice(hashIndex + 1).trim();
  if (!addr || !token) return null;
  return { remoteUrl: addr, syncToken: token };
}

function formatSyncSummary(status: PeerSyncStatusResponse, now: number): string | null {
  const { config, runtime } = status;
  if (config.role === "off") return null;

  if (config.role === "main") {
    const endpoint = runtime.endpoints[0]?.address ?? runtime.boundAddr ?? config.listenAddr;
    if (runtime.connectedPeers > 0) {
      const peerLabel = runtime.connectedPeers === 1 ? "1 peer" : `${runtime.connectedPeers} peers`;
      return endpoint ? `Connected · ${peerLabel} · ${endpoint}` : `Connected · ${peerLabel}`;
    }
    return endpoint ? `Listening on ${endpoint}` : "Listening for peers";
  }

  const host = config.remoteUrl.replace(/^https?:\/\//, "");
  if (runtime.state === "syncing") {
    return host ? `Syncing with ${host}…` : "Syncing…";
  }
  if (runtime.state === "connected") {
    const synced = config.lastSyncedAt ? formatRelativeTime(config.lastSyncedAt * 1000, now) : "";
    if (host && synced) return `Connected · ${host} · ${synced}`;
    if (host) return `Connected · ${host}`;
    return "Connected";
  }
  if (runtime.state === "waiting") {
    return host ? `Waiting for ${host}` : "Waiting for main";
  }
  return host || null;
}

export function PeerSyncSettings() {
  const [data, setData] = useState<PeerSyncStatusResponse | null>(null);
  const [loading, setLoading] = useState(true);
  const [loadError, setLoadError] = useState<string | null>(null);

  const [dialogOpen, setDialogOpen] = useState(false);
  const [dialogTab, setDialogTab] = useState<SyncDialogTab>("connection");
  const [showAdvanced, setShowAdvanced] = useState(false);

  const [role, setRole] = useState<PeerSyncRole>("off");
  const [listenAddr, setListenAddr] = useState(DEFAULT_LISTEN_ADDR);
  const [remoteUrl, setRemoteUrl] = useState("");
  const [syncToken, setSyncToken] = useState("");
  const [categories, setCategories] = useState<PeerSyncCategories>({
    skills: true,
    mcp: false,
    rules: true,
    hooks: false,
    prompts: true,
  });
  const [excludedIds, setExcludedIds] = useState<string[]>([]);

  const [catalog, setCatalog] = useState<PeerSyncCatalogResponse | null>(null);
  const [catalogLoading, setCatalogLoading] = useState(false);
  const [discovered, setDiscovered] = useState<PeerSyncDiscoverResponse["mains"]>([]);
  const [discovering, setDiscovering] = useState(false);

  const [saving, setSaving] = useState(false);
  const [regenerating, setRegenerating] = useState(false);
  const [testing, setTesting] = useState(false);
  const [feedback, setFeedback] = useState<{ tone: "info" | "success" | "error"; message: string } | null>(null);
  const [now, setNow] = useState(() => Date.now());
  const selectionSeqRef = useRef(0);

  const excludedSet = useMemo(() => new Set(excludedIds), [excludedIds]);

  const hydrateFromStatus = useCallback((status: PeerSyncStatusResponse, syncForm: boolean) => {
    setData(status);
    if (syncForm) {
      setRole(status.config.role);
      setListenAddr(status.config.listenAddr || DEFAULT_LISTEN_ADDR);
      setRemoteUrl(status.config.remoteUrl || "");
      setSyncToken(status.config.syncToken || "");
      setCategories(status.config.categories);
      setExcludedIds(status.config.excludedIds);
    }
  }, []);

  const load = useCallback(async (syncForm = true) => {
    try {
      const status = await readPeerSyncStatus();
      hydrateFromStatus(status, syncForm);
      setLoadError(null);
    } catch (error) {
      setLoadError(errorMessage(error));
    } finally {
      setLoading(false);
    }
  }, [hydrateFromStatus]);

  useEffect(() => {
    void load(true);
  }, [load]);

  useEffect(() => {
    const timer = window.setInterval(() => setNow(Date.now()), 30_000);
    return () => window.clearInterval(timer);
  }, []);

  useEffect(() => {
    let active = true;
    let dispose: (() => void) | null = null;
    void subscribeDaemonEvents((event) => {
      if (active && event.event === RuntimeEventName.SyncChanged) {
        void load(false);
      }
    }).then((unlisten) => {
      if (!active) {
        unlisten();
      } else {
        dispose = unlisten;
      }
    });
    return () => {
      active = false;
      dispose?.();
    };
  }, [load]);

  const loadCatalog = useCallback(async () => {
    setCatalogLoading(true);
    try {
      const result = await readPeerSyncCatalog();
      setCatalog(result);
    } catch (error) {
      setFeedback({ tone: "error", message: errorMessage(error) });
    } finally {
      setCatalogLoading(false);
    }
  }, []);

  const runDiscover = useCallback(async () => {
    setDiscovering(true);
    try {
      const result = await discoverPeerSyncMains();
      setDiscovered(result.mains);
    } catch {
      setDiscovered([]);
    } finally {
      setDiscovering(false);
    }
  }, []);

  useEffect(() => {
    if (!dialogOpen) return;
    if (dialogTab === "items") {
      void loadCatalog();
    } else if (role === "peer") {
      void runDiscover();
    }
  }, [dialogOpen, dialogTab, role, loadCatalog, runDiscover]);

  const openConfigDialog = (tab: SyncDialogTab = "connection") => {
    setFeedback(null);
    setShowAdvanced(false);
    setDialogTab(tab);
    setDialogOpen(true);
  };

  const applyRoleChange = async (nextRole: PeerSyncRole) => {
    setRole(nextRole);
    setFeedback(null);
    if (nextRole === "off") {
      setSaving(true);
      try {
        const status = await configurePeerSync({ role: "off", categories, excludedIds });
        hydrateFromStatus(status, true);
      } catch (error) {
        setFeedback({ tone: "error", message: errorMessage(error) });
      } finally {
        setSaving(false);
      }
      return;
    }
    if (nextRole === "main") {
      setSaving(true);
      try {
        const status = await configurePeerSync({
          role: "main",
          listenAddr: listenAddr.trim() || DEFAULT_LISTEN_ADDR,
          categories,
          excludedIds,
        });
        hydrateFromStatus(status, true);
      } catch (error) {
        setFeedback({ tone: "error", message: errorMessage(error) });
      } finally {
        setSaving(false);
      }
      return;
    }
    if (nextRole === "peer") {
      if (remoteUrl.trim() && syncToken.trim()) {
        setSaving(true);
        try {
          const status = await configurePeerSync({
            role: "peer",
            remoteUrl: remoteUrl.trim(),
            syncToken: syncToken.trim(),
            categories,
            excludedIds,
          });
          hydrateFromStatus(status, true);
        } catch (error) {
          setFeedback({ tone: "error", message: errorMessage(error) });
          openConfigDialog("connection");
        } finally {
          setSaving(false);
        }
      } else {
        openConfigDialog("connection");
      }
    }
  };

  const handleRemoteUrlChange = (value: string) => {
    const parsed = parsePairUri(value);
    if (parsed) {
      setRemoteUrl(parsed.remoteUrl);
      setSyncToken(parsed.syncToken);
      setFeedback({ tone: "info", message: "Filled address and token from pair link." });
      return;
    }
    setRemoteUrl(value);
  };

  const saveConnection = async () => {
    setSaving(true);
    setFeedback(null);
    try {
      const status = await configurePeerSync({
        role,
        listenAddr: role === "main" ? (listenAddr.trim() || DEFAULT_LISTEN_ADDR) : undefined,
        remoteUrl: role === "peer" ? remoteUrl.trim() : undefined,
        syncToken: role === "peer" ? syncToken.trim() : undefined,
        categories,
        excludedIds,
      });
      hydrateFromStatus(status, true);
      setFeedback({
        tone: "success",
        message: role === "main" ? "Listen address updated." : "Connected to main.",
      });
    } catch (error) {
      setFeedback({ tone: "error", message: errorMessage(error) });
    } finally {
      setSaving(false);
    }
  };

  const regenerateToken = async () => {
    setRegenerating(true);
    setFeedback(null);
    try {
      const status = await configurePeerSync({
        role: "main",
        listenAddr: listenAddr.trim() || DEFAULT_LISTEN_ADDR,
        regenerateToken: true,
        categories,
        excludedIds,
      });
      hydrateFromStatus(status, true);
      setFeedback({ tone: "info", message: "Token regenerated." });
    } catch (error) {
      setFeedback({ tone: "error", message: errorMessage(error) });
    } finally {
      setRegenerating(false);
    }
  };

  const runTest = async () => {
    setTesting(true);
    setFeedback(null);
    try {
      const result = await testPeerSyncConnection({
        remoteUrl: remoteUrl.trim(),
        syncToken: syncToken.trim(),
      });
      if (result.ok) {
        setFeedback({
          tone: "success",
          message: `Reachable (${result.mainDeviceId ?? "main"} · rev ${result.currentRev ?? 0})`,
        });
      } else {
        setFeedback({ tone: "error", message: result.error || "Connection failed" });
      }
    } catch (error) {
      setFeedback({ tone: "error", message: errorMessage(error) });
    } finally {
      setTesting(false);
    }
  };

  const persistSelection = useCallback(async (nextCategories: PeerSyncCategories, nextExcluded: string[]) => {
    const seq = selectionSeqRef.current + 1;
    selectionSeqRef.current = seq;
    setCategories(nextCategories);
    setExcludedIds(nextExcluded);
    if (!data || data.config.role === "off") return;
    try {
      const status = await configurePeerSync({
        role: data.config.role,
        categories: nextCategories,
        excludedIds: nextExcluded,
      });
      if (selectionSeqRef.current === seq) {
        hydrateFromStatus(status, false);
      }
    } catch (error) {
      if (selectionSeqRef.current === seq) {
        setFeedback({ tone: "error", message: errorMessage(error) });
      }
    }
  }, [data, hydrateFromStatus]);

  const toggleCategory = useCallback((key: SyncCategoryKey, checked: boolean) => {
    const items = catalog?.[key] ?? [];
    const categoryIds = new Set(items.map((item) => item.entityId));
    const nextCategories = { ...categories, [key]: checked };
    const nextExcluded = checked
      ? excludedIds.filter((id) => !categoryIds.has(id))
      : excludedIds;
    void persistSelection(nextCategories, nextExcluded);
  }, [catalog, categories, excludedIds, persistSelection]);

  const toggleItem = useCallback((key: SyncCategoryKey, entityId: string, checked: boolean) => {
    const items = catalog?.[key] ?? [];
    if (!categories[key] && checked) {
      const nextCategories = { ...categories, [key]: true };
      const nextExcluded = new Set(excludedIds);
      for (const item of items) {
        if (item.entityId !== entityId) {
          nextExcluded.add(item.entityId);
        } else {
          nextExcluded.delete(entityId);
        }
      }
      void persistSelection(nextCategories, [...nextExcluded]);
      return;
    }

    const nextExcluded = new Set(excludedIds);
    if (checked) {
      nextExcluded.delete(entityId);
    } else {
      nextExcluded.add(entityId);
    }
    const remainingSelected = items.filter((item) => !nextExcluded.has(item.entityId)).length;
    if (items.length > 0 && remainingSelected === 0) {
      for (const item of items) {
        nextExcluded.delete(item.entityId);
      }
      void persistSelection({ ...categories, [key]: false }, [...nextExcluded]);
      return;
    }
    void persistSelection(categories, [...nextExcluded]);
  }, [catalog, categories, excludedIds, persistSelection]);

  const itemTotals = useMemo(() => {
    let total = 0;
    let selected = 0;
    for (const category of categoryDefinitions) {
      const list = catalog?.[category.key] ?? [];
      total += list.length;
      if (categories[category.key]) {
        selected += list.filter((item) => !excludedSet.has(item.entityId)).length;
      }
    }
    return { total, selected };
  }, [catalog, categories, excludedSet]);

  const accordionItems: CollapsibleAccordionItem[] = useMemo(() => {
    return categoryDefinitions.map((category) => {
      const list = catalog?.[category.key] ?? [];
      const enabled = categories[category.key];
      const selectedCount = enabled
        ? list.filter((item) => !excludedSet.has(item.entityId)).length
        : 0;
      const mixed = enabled && list.length > 0 && selectedCount > 0 && selectedCount < list.length;
      const checked = enabled && !mixed && (list.length === 0 || selectedCount === list.length);

      return {
        id: category.key,
        leading: (
          <SelectionCheckbox
            checked={checked}
            mixed={mixed}
            label={`Sync ${category.label}`}
            onChange={(nextChecked) => toggleCategory(category.key, nextChecked)}
          />
        ),
        title: (
          <span className="peerSyncAccordionTitle">
            <span>{category.label}</span>
            <span className="peerSyncAccordionCount">
              {list.length > 0 ? `${selectedCount} / ${list.length}` : enabled ? "All" : "Off"}
            </span>
          </span>
        ),
        content: list.length > 0 ? (
          <div className="peerSyncItemList">
            {list.map((item) => {
              const itemChecked = enabled && !excludedSet.has(item.entityId);
              return (
                <label className="peerSyncItemRow" key={item.entityId}>
                  <SelectionCheckbox
                    checked={itemChecked}
                    label={`Sync ${item.label}`}
                    onChange={(nextChecked) => toggleItem(category.key, item.entityId, nextChecked)}
                  />
                  <span className="peerSyncItemCopy">
                    <span className="peerSyncItemLabel">{item.label}</span>
                    {item.detail ? <span className="peerSyncItemDetail">{item.detail}</span> : null}
                  </span>
                </label>
              );
            })}
          </div>
        ) : (
          <p className="peerSyncEmpty">No global items found.</p>
        ),
      };
    });
  }, [catalog, categories, excludedSet, toggleCategory, toggleItem]);

  if (loading && !data) {
    return <LoadingState label="Loading sync status…" />;
  }
  if (loadError && !data) {
    return <LoadErrorState message={loadError} onRetry={() => { void load(true); }} />;
  }
  if (!data) return null;

  const summary = role === "off" ? null : formatSyncSummary(data, now);
  const closeDialog = () => {
    setDialogOpen(false);
    if (role === "peer" && data.config.role !== "peer") {
      setRole(data.config.role);
    }
  };

  return (
    <div className="peerSyncControlStack">
      <div className="peerSyncRow">
        <SegmentedControl
          aria-label="Sync role"
          value={role}
          onValueChange={(value) => {
            if (value) void applyRoleChange(value as PeerSyncRole);
          }}
        >
          <SegmentedControlItem value="off" disabled={saving}>Off</SegmentedControlItem>
          <SegmentedControlItem value="main" disabled={saving}>Main</SegmentedControlItem>
          <SegmentedControlItem value="peer" disabled={saving}>Peer</SegmentedControlItem>
        </SegmentedControl>

        {role !== "off" ? (
          <Button
            variant="secondary"
            size="sm"
            onClick={() => openConfigDialog("connection")}
          >
            Configure
          </Button>
        ) : null}
      </div>

      {role !== "off" && data.runtime.lastError ? (
        <Toast tone="error" message={data.runtime.lastError} />
      ) : summary ? (
        <span className="settingsMuted" role="status">{summary}</span>
      ) : null}

      <DialogShell
        open={dialogOpen}
        onOpenChange={(open) => {
          if (open) {
            setDialogOpen(true);
          } else {
            closeDialog();
          }
        }}
        className="confirmDialogPanel peerSyncDialog"
        descriptionId="peer-sync-dialog-description"
        dismissOnOutsideClick
        showCloseButton
        closeButtonLabel="Close sync settings"
        contentProps={{
          onOpenAutoFocus: (event) => {
            event.preventDefault();
          },
        }}
      >
        <Dialog.Title className="confirmDialogTitle">
          {role === "main" ? "Main sync" : "Peer sync"}
        </Dialog.Title>
        <Dialog.Description id="peer-sync-dialog-description" className="dialogVisuallyHidden">
          Configure device sync connection and choose which items sync.
        </Dialog.Description>

        <div className="peerSyncDialogTabs">
          <SegmentedControl
            fullWidth
            aria-label="Sync settings view"
            value={dialogTab}
            onValueChange={(value) => {
              if (value) setDialogTab(value as SyncDialogTab);
            }}
          >
            <SegmentedControlItem value="connection">Connection</SegmentedControlItem>
            <SegmentedControlItem value="items">Items</SegmentedControlItem>
          </SegmentedControl>
        </div>

        {dialogTab === "connection" ? (
          <div className="peerSyncDialogBody">
            {role === "main" ? (
              <>
                <div className="dialogField">
                  <span>Pair link</span>
                  {data.runtime.endpoints.length > 0 ? (
                    <div className="peerSyncSurfaceList">
                      {data.runtime.endpoints.map((endpoint) => (
                        <div className="peerSyncEndpointRow" key={endpoint.address}>
                          <div className="peerSyncEndpointMeta">
                            <code className="peerSyncEndpointAddr">{endpoint.address}</code>
                            <span className="peerSyncEndpointSource">{endpoint.label}</span>
                          </div>
                          <CopyButton
                            className="appButton appButton-secondary appButton-sm peerSyncCopyLinkBtn"
                            value={endpoint.pairUri}
                            copyLabel={`Copy ${endpoint.label} pair link`}
                            copiedLabel="Copied"
                            copiedChildren="Copied"
                          >
                            Copy link
                          </CopyButton>
                        </div>
                      ))}
                    </div>
                  ) : (
                    <p className="peerSyncEmpty">Listening on {data.runtime.boundAddr ?? data.config.listenAddr}</p>
                  )}
                </div>

                <div className="peerSyncAdvancedSection">
                  <button
                    type="button"
                    className="peerSyncDisclosure"
                    aria-expanded={showAdvanced}
                    onClick={() => setShowAdvanced((open) => !open)}
                  >
                    {showAdvanced ? <ChevronDown size={14} aria-hidden="true" /> : <ChevronRight size={14} aria-hidden="true" />}
                    <span>Advanced</span>
                  </button>

                  {showAdvanced ? (
                    <div className="peerSyncAdvancedFields">
                      <label className="dialogField">
                        <span>Listen address</span>
                        <div className="peerSyncInlineRow">
                          <input
                            className="dialogTextInput peerSyncMonoInput"
                            value={listenAddr}
                            onChange={(event) => setListenAddr(event.target.value)}
                            placeholder={DEFAULT_LISTEN_ADDR}
                          />
                          <Button
                            variant="secondary"
                            size="sm"
                            className="peerSyncActionBtn"
                            disabled={saving}
                            aria-busy={saving}
                            aria-label={saving ? "Saving listen address" : "Save listen address"}
                            onClick={() => { void saveConnection(); }}
                          >
                            {saving ? <LoadingIcon size={14} /> : "Save"}
                          </Button>
                        </div>
                      </label>

                      <div className="dialogField">
                        <span>Token</span>
                        <div className="peerSyncInlineRow">
                          <input
                            className="dialogTextInput peerSyncMonoInput"
                            value={data.config.syncToken}
                            readOnly
                            aria-label="Sync token"
                          />
                          <CopyButton
                            value={data.config.syncToken}
                            copyLabel="Copy token"
                            iconOnly
                            disabled={!data.config.syncToken}
                          />
                          <IconButton
                            disabled={regenerating}
                            aria-busy={regenerating}
                            aria-label="Regenerate sync token"
                            onClick={() => { void regenerateToken(); }}
                          >
                            {regenerating ? <LoadingIcon size={14} /> : <RefreshCw size={14} aria-hidden="true" />}
                          </IconButton>
                        </div>
                      </div>
                    </div>
                  ) : null}
                </div>
              </>
            ) : (
              <>
                <div className="dialogField">
                  <div className="peerSyncDiscoverHeader">
                    <span>Nearby main</span>
                    <IconButton
                      disabled={discovering}
                      aria-busy={discovering}
                      aria-label="Scan for main devices"
                      onClick={() => { void runDiscover(); }}
                    >
                      {discovering ? <LoadingIcon size={13} /> : <RefreshCw size={13} aria-hidden="true" />}
                    </IconButton>
                  </div>
                  {discovered.length > 0 ? (
                    <div className="peerSyncSurfaceList">
                      {discovered.map((main) => (
                        <button
                          key={`${main.deviceId}:${main.address}`}
                          type="button"
                          className={`peerSyncDiscoveredItem${remoteUrl === main.address ? " isSelected" : ""}`}
                          onClick={() => {
                            setRemoteUrl(main.address);
                            setFeedback(null);
                          }}
                        >
                          <span className="peerSyncDiscoveredMain">
                            <strong>{main.machineName}</strong>
                            <code>{main.address.replace(/^https?:\/\//, "")}</code>
                          </span>
                          <span className="peerSyncEndpointSource">
                            {main.source === "tailscale" ? "Tailscale" : "LAN"}
                          </span>
                        </button>
                      ))}
                    </div>
                  ) : !discovering ? (
                    <p className="peerSyncEmpty">No online main found automatically.</p>
                  ) : null}
                </div>

                <label className="dialogField">
                  <span>Main address or pair link</span>
                  <input
                    className="dialogTextInput peerSyncMonoInput"
                    value={remoteUrl}
                    onChange={(event) => handleRemoteUrlChange(event.target.value)}
                    placeholder="100.64.0.1:17890 or tendi-sync://…"
                  />
                </label>

                <label className="dialogField">
                  <span>Token</span>
                  <input
                    className="dialogTextInput peerSyncMonoInput"
                    type="password"
                    value={syncToken}
                    onChange={(event) => setSyncToken(event.target.value)}
                    placeholder="Paste token from main"
                  />
                </label>
              </>
            )}

            {data.runtime.lastError && !feedback ? (
              <Toast tone="error" message={data.runtime.lastError} />
            ) : null}
            {feedback ? <Toast tone={feedback.tone} message={feedback.message} /> : null}

            {data.activity.length > 0 ? (
              <div className="dialogField">
                <span>Recent activity</span>
                <ul className="peerSyncSurfaceList peerSyncActivityList" aria-label="Recent sync activity">
                  {data.activity.slice(0, 5).map((entry) => (
                    <li className="peerSyncActivityRow" key={entry.id}>
                      <span className="peerSyncActivityMain">
                        <span className={`peerSyncDirection is-${entry.direction}`}>{entry.direction}</span>
                        <span className="peerSyncActivityName">{entry.displayName}</span>
                        <span className="peerSyncActivityKind">{entry.action}</span>
                      </span>
                      <span className="peerSyncActivityTime">
                        {formatRelativeTime(entry.createdAt * 1000, now) || "now"}
                      </span>
                    </li>
                  ))}
                </ul>
              </div>
            ) : null}
          </div>
        ) : (
          <div className="peerSyncDialogBody">
            {catalogLoading && !catalog ? (
              <LoadingState label="Scanning items…" />
            ) : (
              <CollapsibleAccordion
                className="peerSyncAccordion"
                items={accordionItems}
                cornerRadius={ACCORDION_RADIUS}
                density="compact"
                contentPadding="inset"
                contentOverflow="auto"
                contentMaxHeight={216}
              />
            )}
            {feedback ? <Toast tone={feedback.tone} message={feedback.message} /> : null}
          </div>
        )}

        <div className="dialogActions">
          <div className="dialogActionsLeading">
            {dialogTab === "connection" && role === "peer" ? (
              <DialogActionButton
                variant="secondary"
                disabled={testing || !remoteUrl.trim() || !syncToken.trim()}
                aria-busy={testing}
                aria-label={testing ? "Testing connection" : "Test connection"}
                onClick={() => { void runTest(); }}
              >
                {testing ? <LoadingIcon size={14} /> : "Test"}
              </DialogActionButton>
            ) : dialogTab === "items" ? (
              <span className="settingsMuted">
                {itemTotals.total > 0 ? `${itemTotals.selected} of ${itemTotals.total} items synced` : "No items found"}
              </span>
            ) : (
              <span className="settingsMuted">
                {data.runtime.trackedItems} {data.runtime.trackedItems === 1 ? "item" : "items"} tracked
              </span>
            )}
          </div>
          <div className="dialogActionsMain">
            {dialogTab === "connection" && role === "peer" ? (
              <>
                <DialogActionButton variant="secondary" disabled={saving} onClick={closeDialog}>
                  Cancel
                </DialogActionButton>
                <DialogActionButton
                  variant="primary"
                  disabled={saving || !remoteUrl.trim() || !syncToken.trim()}
                  aria-busy={saving}
                  aria-label={saving ? "Connecting to main" : "Connect"}
                  onClick={() => { void saveConnection(); }}
                >
                  {saving ? <LoadingIcon size={14} /> : "Connect"}
                </DialogActionButton>
              </>
            ) : (
              <DialogActionButton variant="primary" onClick={closeDialog}>
                Done
              </DialogActionButton>
            )}
          </div>
        </div>
      </DialogShell>
    </div>
  );
}
