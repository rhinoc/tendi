import type { ReactNode } from "react";
import { Dialog } from "radix-ui";

import { formatUserPath } from "../../lib/strings.ts";
import { AgentOptionLabel } from "./AgentOptionLabel.tsx";
import { BadgeList } from "./BadgeList.tsx";
import { DialogActionBar } from "./DialogActionBar.tsx";
import { DialogActionButton } from "./DialogActionButton.tsx";
import { DialogApplyButton } from "./DialogApplyButton.tsx";
import { DialogShell } from "./DialogShell.tsx";
import { LoadingIcon } from "./LoadingIcon.tsx";
import {
  MultiSelect,
  MultiSelectContent,
  MultiSelectEmpty,
  MultiSelectItem,
  MultiSelectList,
  MultiSelectTrigger,
  MultiSelectValue,
} from "./MultiSelect.tsx";
import { Toast } from "./Toast.tsx";
import { Tooltip } from "./Tooltip.tsx";

type LocationOption = {
  id: string;
  agent: string;
  label: string;
  path?: string;
  disabled?: boolean;
};

type LocationStatus =
  | { kind: "loading" }
  | { kind: "unavailable"; message: string; onRetry?: () => void };

export function ManageLocationsDialog({
  open,
  names,
  namesLabel,
  options,
  locationStatus,
  selection,
  onSelectionChange,
  busy,
  applyDisabledReason,
  notice,
  error,
  onOpenChange,
  onApply,
}: {
  open: boolean;
  names: string[];
  namesLabel: string;
  options: LocationOption[];
  locationStatus?: LocationStatus;
  selection: string[];
  onSelectionChange: (paths: string[]) => void;
  busy: boolean;
  applyDisabledReason: string;
  notice?: ReactNode;
  error?: string;
  onOpenChange: (open: boolean) => void;
  onApply: () => void;
}) {
  const locationById = new Map(options.map((option) => [option.id, option]));
  const loadingLocations = locationStatus?.kind === "loading";
  const retryLocations = locationStatus?.kind === "unavailable" ? locationStatus.onRetry : undefined;
  const placeholder = loadingLocations
    ? <span role="status" aria-label="Loading locations"><LoadingIcon size={14} /></span>
    : locationStatus?.message ?? "";
  return (
    <DialogShell
      open={open}
      onOpenChange={(next) => { if (!busy) onOpenChange(next); }}
      className="confirmDialogPanel skillLocationDialog"
      descriptionId="manage-locations-description"
    >
      <Dialog.Title className="confirmDialogTitle">Manage locations</Dialog.Title>
      <Dialog.Description id="manage-locations-description" className="dialogVisuallyHidden">
        Choose where this content is available.
      </Dialog.Description>
      <div className="skillLocationBody">
        <BadgeList items={names} ariaLabel={namesLabel} active={open} className="skillLocationSkillList" />
        {(options.length > 0 || locationStatus) && (
          <div className="skillLocationField" aria-busy={loadingLocations || undefined}>
            <span>Locations</span>
            <MultiSelect value={selection} disabled={busy || Boolean(locationStatus)} onValueChange={onSelectionChange}>
              <MultiSelectTrigger className="skillLocationTrigger">
                <MultiSelectValue placeholder={placeholder} hidePlaceholderWhenOpen={false}>
                  {(value) => {
                    const option = locationById.get(value);
                    return option && <AgentOptionLabel agent={option.agent} label={option.label} />;
                  }}
                </MultiSelectValue>
              </MultiSelectTrigger>
              <MultiSelectContent>
                <MultiSelectList ariaLabel="Locations" className="selectViewport">
                  {options.map(({ id, agent, label, path, disabled }) => (
                    <MultiSelectItem
                      key={id}
                      value={id}
                      textValue={label}
                      keywords={path ? [path] : []}
                      disabled={busy || disabled}
                      className="menuItem skillLocationMenuItem"
                    >
                      <span className="skillLocationTargetDetails">
                        <AgentOptionLabel agent={agent} label={label} />
                        {path ? <span className="skillLocationTargetPath">({formatUserPath(path)})</span> : null}
                      </span>
                    </MultiSelectItem>
                  ))}
                  <MultiSelectEmpty>No locations found.</MultiSelectEmpty>
                </MultiSelectList>
              </MultiSelectContent>
            </MultiSelect>
          </div>
        )}
        {notice}
        {error ? <Toast message={error} tone="error" /> : null}
      </div>
      <DialogActionBar
        onCancel={() => onOpenChange(false)}
        cancelDisabled={busy}
        leading={retryLocations && <DialogActionButton variant="secondary" onClick={retryLocations}>Retry</DialogActionButton>}
      >
        <Tooltip content={applyDisabledReason}>
          <span className="skillLocationApplyTooltipTarget">
            <DialogApplyButton
              label="Apply"
              busyLabel="Applying location changes"
              ariaLabel={applyDisabledReason || "Apply location changes"}
              busy={busy}
              disabled={Boolean(applyDisabledReason)}
              onClick={onApply}
            />
          </span>
        </Tooltip>
      </DialogActionBar>
    </DialogShell>
  );
}
