import { Dialog } from "radix-ui";

import { DialogActionButton } from "./DialogActionButton.tsx";
import { SelectionCheckbox } from "./SelectionCheckbox.tsx";
import { DialogShell } from "./DialogShell.tsx";
import { DialogStatefulButton } from "./DialogStatefulButton.tsx";
import { deleteConfirmationDescription, selectionDeleteLoadingLabel } from "../../lib/action-labels.ts";
import { AsyncStatus } from "../../lib/async-status.ts";

export function DeleteConfirmationDialog({
  open,
  items,
  formatItem = (item) => item,
  selection,
  itemLabel,
  title,
  description,
  confirmLabel,
  loadingLabel,
  busy = false,
  onOpenChange,
  onConfirm,
}: {
  open: boolean;
  items: readonly string[];
  formatItem?: (item: string) => string;
  selection?: { items: readonly string[]; onChange: (items: string[]) => void };
  itemLabel: string;
  title?: string;
  description?: string;
  confirmLabel?: string;
  loadingLabel?: string;
  busy?: boolean;
  onOpenChange: (open: boolean) => void;
  onConfirm: () => void;
}) {
  const count = selection?.items.length ?? items.length;
  const plural = count === 1 ? "" : "s";
  const actionLabel = confirmLabel ?? `Delete ${itemLabel}${plural}`;
  const dialogTitle = title ?? `Delete ${itemLabel}${plural}?`;
  return (
    <DialogShell
      open={open}
      onOpenChange={(nextOpen) => {
        if (!busy) onOpenChange(nextOpen);
      }}
      descriptionId="delete-confirmation-description"
    >
      <Dialog.Title className="confirmDialogTitle">{dialogTitle}</Dialog.Title>
      <p id="delete-confirmation-description" className="confirmDialogDescription">
        {description ?? deleteConfirmationDescription(itemLabel, count)}
      </p>
      <div className="deleteConfirmationNames" data-selectable-text>
        {items.map((item, index) => {
          const label = formatItem(item);
          const key = `${item}-${index}`;
          if (!selection) return <span key={key}>{label}</span>;
          return (
            <div className="deleteConfirmationChoice" key={key}>
              <SelectionCheckbox
                checked={selection.items.includes(item)}
                disabled={busy}
                label={label}
                onChange={(checked) => selection.onChange(
                  checked ? [...selection.items, item] : selection.items.filter((value) => value !== item),
                )}
              />
              <span>{label}</span>
            </div>
          );
        })}
      </div>
      <div className="confirmDialogActions">
        <DialogActionButton variant="secondary" disabled={busy} onClick={() => onOpenChange(false)}>Cancel</DialogActionButton>
        <DialogStatefulButton
          state={busy ? AsyncStatus.Loading : AsyncStatus.Idle}
          loadingLabel={loadingLabel ?? selectionDeleteLoadingLabel(itemLabel, count)}
          variant="danger"
          aria-label={actionLabel}
          autoFocus={!busy && !selection}
          disabled={count === 0}
          onClick={onConfirm}
        >
          {actionLabel}
        </DialogStatefulButton>
      </div>
    </DialogShell>
  );
}
