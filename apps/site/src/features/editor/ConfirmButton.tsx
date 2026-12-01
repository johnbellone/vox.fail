// A button that asks first. Pressing it opens a small Mantine modal with the question (see
// `confirmTextFor` in state.ts) and two buttons: Cancel, which has focus when the modal opens, and
// the confirm. The modal traps focus and returns it to the trigger when it closes, so both are
// reachable from the keyboard.

import { Button, Group, Modal, Text } from "@mantine/core";
import { useState } from "react";
import { type ConfirmKind, confirmTextFor } from "./state";

interface Props {
  /** the trigger's text */
  label: string;
  /** the confirm button's text, e.g. "Remove" or "Build" */
  confirmLabel: string;
  kind: ConfirmKind;
  /** a paid (keyed) portal: the question says the removal refunds only in its first minute */
  keyed?: boolean;
  color?: string;
  disabled?: boolean;
  /** the trigger's size (the header's buttons are small) */
  size?: "xs" | "sm";
  onConfirm: () => void;
  /** marks the trigger so a key can open this same confirm (see EditorPage): Delete for the remove,
   *  Ctrl+Z and Ctrl+Y for a paid undo or redo (stepAction in state.ts decides it) */
  shortcut?: "remove" | "undo" | "redo";
}

export function ConfirmButton({ label, confirmLabel, kind, keyed = false, color, disabled, size = "sm", onConfirm, shortcut }: Props) {
  const [open, setOpen] = useState(false);
  return (
    <>
      <Button size={size} variant="default" color={color} onClick={() => setOpen(true)} disabled={disabled} data-shortcut={shortcut}>
        {label}
      </Button>
      <Modal opened={open} onClose={() => setOpen(false)} title={confirmLabel} size="sm" centered>
        <Text fz="sm">{confirmTextFor(kind, keyed)}</Text>
        <Group justify="flex-end" mt="md" gap="xs">
          <Button variant="default" onClick={() => setOpen(false)} data-autofocus>
            Cancel
          </Button>
          <Button
            color={color}
            onClick={() => {
              setOpen(false);
              onConfirm();
            }}
          >
            {confirmLabel}
          </Button>
        </Group>
      </Modal>
    </>
  );
}
