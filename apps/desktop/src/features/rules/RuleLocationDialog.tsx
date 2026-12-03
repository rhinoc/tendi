import { useEffect, useState } from "react";

import { ManageLocationsDialog } from "../../components/shared/ManageLocationsDialog.tsx";
import { friendlyAgent } from "../../lib/agents.ts";
import type { RuleLocation } from "../../lib/generated/runtime-types.ts";
import { ruleTitle, type RuleRecord } from "../../lib/rules.ts";
import { getRuleLocations, updateRuleLocations } from "../../lib/runtime-gateway.ts";

export function RuleLocationDialog({
  open,
  rule,
  onClose,
  onApplied,
  onBeginMutation,
}: {
  open: boolean;
  rule: RuleRecord;
  onClose: () => void;
  onApplied: (previousPath: string, rule: RuleRecord) => void;
  onBeginMutation: () => () => void;
}) {
  const [locations, setLocations] = useState<RuleLocation[]>();
  const [selected, setSelected] = useState<string[]>([]);
  const [loadFailed, setLoadFailed] = useState(false);
  const [attempt, setAttempt] = useState(0);
  const [applying, setApplying] = useState(false);
  const [error, setError] = useState("");
  const path = rule.resolved_path;

  useEffect(() => {
    if (!open) return;
    let active = true;
    getRuleLocations(path).then(
      (rows) => {
        if (!active) return;
        setLocations(rows);
        setSelected(rows.filter((location) => location.state === "current").map((location) => location.path));
      },
      () => { if (active) setLoadFailed(true); },
    );
    return () => { active = false; };
  }, [open, path, attempt]);

  const addPaths = (locations ?? []).filter((location) =>
    location.state === "available" && selected.includes(location.path)).map((location) => location.path);
  const removePaths = (locations ?? []).filter((location) =>
    location.state === "current" && !selected.includes(location.path)).map((location) => location.path);
  const loadingLocations = !loadFailed && !locations;
  const applyDisabledReason = applying
    ? "Applying location changes"
    : loadingLocations
      ? "Loading locations"
      : !locations?.length
        ? "No locations to change"
        : !selected.length
          ? "Keep at least one location."
          : (addPaths.length || removePaths.length) ? "" : "Select a location to add or remove.";

  async function apply() {
    if (applyDisabledReason) return;
    setApplying(true);
    setError("");
    const release = onBeginMutation();
    try {
      const updated = await updateRuleLocations({ resolved_path: path, add_paths: addPaths, remove_paths: removePaths });
      onApplied(path, updated);
      onClose();
    } catch (applyError) {
      setError(String(applyError));
    } finally {
      release();
      setApplying(false);
    }
  }

  return (
    <ManageLocationsDialog
      open={open}
      names={[ruleTitle(rule)]}
      namesLabel="Selected rule"
      options={(locations ?? []).map((location) => ({
        id: location.path,
        agent: location.agent,
        label: friendlyAgent(location.agent) + (location.state === "occupied" ? " · Occupied" : ""),
        path: location.path,
        disabled: location.state === "occupied",
      }))}
      selection={selected}
      onSelectionChange={setSelected}
      busy={applying}
      applyDisabledReason={applyDisabledReason}
      locationStatus={loadFailed ? {
        kind: "unavailable",
        message: "Could not load locations.",
        onRetry: () => {
          setLoadFailed(false);
          setAttempt((current) => current + 1);
        },
      } : loadingLocations ? { kind: "loading" }
        : locations?.length === 0 ? { kind: "unavailable", message: "No editable global locations." }
          : undefined}
      error={error}
      onOpenChange={(open) => { if (!open) onClose(); }}
      onApply={() => { void apply(); }}
    />
  );
}
