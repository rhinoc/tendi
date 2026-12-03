import { useEffect, useMemo, useState } from "react";
import { ManageLocationsDialog } from "../../components/shared/ManageLocationsDialog.tsx";
import { agentIdentityKey, isVisibleAgent } from "../../lib/index.ts";
import type { NormalizedSkill, RawSkillRecord } from "../../lib/index.ts";
import { distributeSkills, removeSkillLocations, SkillDistributionMode, SkillScope } from "../../lib/runtime-gateway.ts";
import { mergeSkillRows } from "../../controllers/skill-controller.ts";

type SkillTargetOption = {
  id: string;
  displayName: string;
  supportsGlobal: boolean;
  globalPath?: string;
};

enum SkillLocationBusyAction {
  Idle = "",
  Apply = "apply",
}

export type SkillLocationDialogProps = {
  open: boolean;
  skill?: NormalizedSkill | null;
  skills?: NormalizedSkill[];
  initialAgent?: string;
  installedAgentKeys: string[];
  targetOptions?: SkillTargetOption[];
  onOpenChange: (open: boolean) => void;
  onApplied: (skills?: RawSkillRecord[], options?: { patch?: boolean; deleted?: string[] }) => void | Promise<void>;
  onBeginMutation: () => () => void;
};

function sourcePathForSkill(skill: NormalizedSkill, initialAgent: string | undefined, singleSkill: boolean): string {
  const sourceOptions = skill.paths.filter((path) => path.path);
  const preferred = initialAgent && singleSkill
    ? sourceOptions.find((path) => path.install_target.split(":")[0].toLowerCase() === initialAgent.toLowerCase())
    : undefined;
  return preferred?.path ?? sourceOptions[0]?.path ?? "";
}

function targetOptionsForDialog(options: SkillTargetOption[]): SkillTargetOption[] {
  return options.filter((option) => option.id !== "universal" && (option.id === "shared" || isVisibleAgent(option.id)));
}

function skillHasTarget(skill: NormalizedSkill, target: SkillTargetOption): boolean {
  return skill.paths.some((path) => {
    const scope = `${path.scope ?? ""}`.toLowerCase();
    if (scope && scope !== SkillScope.Global) return false;
    if (target.globalPath) return path.root === target.globalPath;
    const agent = path.install_target.split(":")[0];
    return agentIdentityKey(agent) === agentIdentityKey(target.id);
  });
}

export function SkillLocationDialog({
  open,
  skill,
  skills,
  initialAgent,
  installedAgentKeys,
  targetOptions = [],
  onOpenChange,
  onApplied,
  onBeginMutation,
}: SkillLocationDialogProps) {
  const selectedSkills = useMemo(
    () => skills?.length ? skills : skill ? [skill] : [],
    [skill, skills],
  );
  const [targetOverrides, setTargetOverrides] = useState<Record<string, boolean>>({});
  const [busy, setBusy] = useState<SkillLocationBusyAction>(SkillLocationBusyAction.Idle);
  const [error, setError] = useState("");

  const visibleTargets = useMemo(() => {
    const installed = new Set(installedAgentKeys);
    return targetOptionsForDialog(targetOptions)
      .filter((option) => option.supportsGlobal && option.id !== "universal")
      .map((option, index) => ({
        option,
        index,
        installed: installed.has(agentIdentityKey(option.id)),
      }))
      .sort((left, right) => {
        if (left.option.id === "shared") return -1;
        if (right.option.id === "shared") return 1;
        if (left.installed !== right.installed) return left.installed ? -1 : 1;
        return left.index - right.index;
      })
      .map(({ option }) => option);
  }, [installedAgentKeys, targetOptions]);
  const currentTargetCounts = useMemo(
    () => new Map(visibleTargets.map((option) => [
      option.id,
      selectedSkills.filter((item) => skillHasTarget(item, option)).length,
    ])),
    [selectedSkills, visibleTargets],
  );
  const targetState = (targetId: string): "checked" | "mixed" | "unchecked" => {
    const override = targetOverrides[targetId];
    if (override !== undefined) return override ? "checked" : "unchecked";
    const count = currentTargetCounts.get(targetId) ?? 0;
    if (count === selectedSkills.length && count > 0) return "checked";
    if (count > 0) return "mixed";
    return "unchecked";
  };
  const selectedLocationIds = useMemo(
    () => visibleTargets
      .filter((option) => targetState(option.id) !== "unchecked")
      .map((option) => option.id),
    [targetOverrides, visibleTargets, currentTargetCounts, selectedSkills.length],
  );
  const sourcePathsBySkill = useMemo(
    () => selectedSkills.map((item) => sourcePathForSkill(item, initialAgent, selectedSkills.length === 1)),
    [initialAgent, selectedSkills],
  );
  const sourcePaths = sourcePathsBySkill.filter(Boolean);
  const selectedSkillsKey = useMemo(() => selectedSkills.map((item) => item.id).sort().join("\u0000"), [selectedSkills]);
  const selectedSkillNames = useMemo(() => selectedSkills.map((item) => item.name), [selectedSkills]);
  const locationChanges = useMemo(() => {
    const addedTargetIds = new Set<string>();
    const removedTargetIds = new Set<string>();
    for (const option of visibleTargets) {
      const override = targetOverrides[option.id];
      if (override === undefined) continue;
      for (const item of selectedSkills) {
        const installed = skillHasTarget(item, option);
        if (override && !installed) addedTargetIds.add(option.id);
        if (!override && installed) removedTargetIds.add(option.id);
      }
    }
    return {
      addedTargetIds: [...addedTargetIds],
      removedTargetIds: [...removedTargetIds],
    };
  }, [selectedSkills, targetOverrides, visibleTargets]);

  useEffect(() => {
    if (!open || selectedSkills.length === 0) return;
    setTargetOverrides({});
    setError("");
  }, [initialAgent, open, selectedSkillsKey]);

  const missingSource = locationChanges.addedTargetIds.length > 0 && sourcePaths.length !== selectedSkills.length;
  const hasLocationChanges = locationChanges.addedTargetIds.length > 0 || locationChanges.removedTargetIds.length > 0;
  const hasSelectedLocations = selectedLocationIds.length > 0;
  const canApply = hasLocationChanges
    && hasSelectedLocations
    && !missingSource
    && !busy;
  const applyDisabledReason = busy
    ? "Applying location changes"
    : !hasSelectedLocations
      ? "Select at least one location."
      : missingSource
        ? "One selected skill has no source to link."
        : !hasLocationChanges
          ? "Select a location to add or remove."
          : "";

  const apply = async () => {
    if (!canApply) return;
    setBusy(SkillLocationBusyAction.Apply);
    setError("");
    const releaseMutation = onBeginMutation();
    try {
      let updatedSkills: RawSkillRecord[] = [];
      let deleted: string[] = [];
      if (locationChanges.addedTargetIds.length > 0) {
        const response = await distributeSkills({
          sourcePaths,
          targets: locationChanges.addedTargetIds,
          scope: SkillScope.Global,
          mode: SkillDistributionMode.Symlink,
          dryRun: false,
        });
        updatedSkills = mergeSkillRows(updatedSkills, response.updated ?? response.skills ?? []);
      }
      if (locationChanges.removedTargetIds.length > 0) {
        const response = await removeSkillLocations({
          ids: selectedSkills.map((item) => item.id),
          targets: locationChanges.removedTargetIds,
          scope: SkillScope.Global,
        });
        updatedSkills = mergeSkillRows(updatedSkills, response.updated ?? response.skills ?? []);
        deleted = response.deleted ?? [];
      }
      onOpenChange(false);
      await onApplied(updatedSkills.length > 0 ? updatedSkills : undefined, { patch: true, deleted: deleted.length > 0 ? deleted : undefined });
    } catch (applyError) {
      setError(String(applyError));
    } finally {
      releaseMutation();
      setBusy(SkillLocationBusyAction.Idle);
    }
  };

  return (
    <ManageLocationsDialog
      open={open}
      names={selectedSkillNames}
      namesLabel="Selected skills"
      options={visibleTargets.map((option) => ({
        id: option.id,
        agent: option.id,
        label: option.displayName,
        path: option.globalPath,
      }))}
      selection={selectedLocationIds}
      onSelectionChange={(nextValues) => {
        const next = new Set(nextValues);
        const previous = new Set(selectedLocationIds);
        setTargetOverrides((current) => {
          const updated = { ...current };
          for (const option of visibleTargets) {
            if (previous.has(option.id) !== next.has(option.id)) updated[option.id] = next.has(option.id);
          }
          return updated;
        });
      }}
      busy={busy === SkillLocationBusyAction.Apply}
      applyDisabledReason={applyDisabledReason}
      notice={missingSource ? <small className="skillLocationHint">One selected skill has no source to link.</small> : null}
      error={error}
      onOpenChange={onOpenChange}
      onApply={() => { void apply(); }}
    />
  );
}
