// The trigger inspector: a selected trigger's fields, edited with Save (a set that carries the
// seq the page last saw), and two actions that need no form: Pause or Resume (a set that changes
// only the switch, which any editor may do), and Remove. The server sets the owner when a field
// changes; the page sends back the owner it read.

import { Alert, Button, Group, Stack, Text } from "@mantine/core";
import { useEffect, useState } from "react";
import type { Command, Trigger, Vec3 } from "../../game/editor";
import { ConfirmButton } from "./ConfirmButton";
import type { Edits, Row } from "./state";
import { retryCommand } from "./state";
import { TriggerFields } from "./NewTrigger";
import { triggerFormOf, type TriggerForm, triggerOf } from "./triggers";

interface Props {
  row: Row & { component: { Trigger: Trigger } };
  picked?: Vec3;
  kept: readonly string[];
  edits: Edits;
  submit: (make: (ref: number) => Command) => number;
  retry: (ref: number) => void;
  forget: (ref: number) => void;
}

export function TriggerInspector({ row, picked, kept, edits, submit, retry, forget }: Props) {
  const trigger = row.component.Trigger;
  const [form, setForm] = useState<TriggerForm>(() => triggerFormOf(trigger));
  const [pending, setPending] = useState<number>();
  const [problem, setProblem] = useState<string>();
  const mine = pending === undefined ? undefined : edits.get(pending);
  const busy = mine?.status === "sent";

  // a new row (another trigger, or this one changed by someone) shows its own fields
  useEffect(() => {
    setForm(triggerFormOf(trigger));
    setPending(undefined);
    setProblem(undefined);
  }, [row.entity, row.seq, trigger]);

  const send = (next: Trigger) => {
    if (pending !== undefined) forget(pending);
    setProblem(undefined);
    setPending(submit((ref) => ({ type: "set", entity: row.entity, component: { Trigger: next }, expect: row.seq, ref })));
  };

  const save = () => {
    const built = triggerOf(form, trigger.owner, trigger.off);
    if (!built.ok) {
      setProblem(built.error);
      return;
    }
    send(built.value);
  };

  // pausing changes only the switch; resuming clears the reason the runtime gave for switching it off
  const pause = () => send({ ...trigger, enabled: !trigger.enabled, off: trigger.enabled ? trigger.off : null });

  const remove = () => {
    if (pending !== undefined) forget(pending);
    setProblem(undefined);
    setPending(submit((ref) => ({ type: "remove", entity: row.entity, expect: row.seq, ref })));
  };

  return (
    <Stack gap="sm" role="region" aria-label={`Trigger ${trigger.name}`}>
      <Text fw={700} fz="sm">
        Trigger
      </Text>
      {trigger.off && (
        <Alert color="ember" role="status">
          Switched off by the world: {trigger.off}
        </Alert>
      )}
      <TriggerFields form={form} kept={kept} picked={picked} disabled={busy} onChange={setForm} />
      {problem && (
        <Alert color="ember" role="alert">
          {problem}
        </Alert>
      )}
      {mine?.status === "refused" && pending !== undefined && (
        <Alert color="ember" role="alert">
          <Stack gap="xs">
            <Text fz="sm">{mine.text}</Text>
            {retryCommand(edits, pending) !== undefined && (
              <Button size="xs" variant="default" onClick={() => retry(pending)} w="fit-content">
                Try again
              </Button>
            )}
          </Stack>
        </Alert>
      )}
      <Group gap="xs">
        <Button size="sm" onClick={save} disabled={busy} w="fit-content">
          {busy ? "Sending…" : "Save"}
        </Button>
        <Button size="sm" variant="default" onClick={pause} disabled={busy} w="fit-content">
          {trigger.enabled ? "Pause" : "Resume"}
        </Button>
        <ConfirmButton label="Remove" confirmLabel="Remove" kind="remove" color="ember" disabled={busy} onConfirm={remove} />
      </Group>
    </Stack>
  );
}
