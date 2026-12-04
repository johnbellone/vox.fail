// The trigger form: the fields a trigger has (its name, the box or timer it watches, the events,
// the script's hash, the function, the parameters, and whether it is on), shared by the New
// trigger form and the trigger inspector. Apply sends one create with a fresh ref; the form closes
// when the create is done and shows the client's reason when it is refused.

import { Alert, Button, Checkbox, Group, Select, Stack, Text, Textarea, TextInput } from "@mantine/core";
import { useEffect, useState } from "react";
import type { Command, Vec3, Watch } from "../../game/editor";
import type { Edits } from "./state";
import { retryCommand } from "./state";
import { type TriggerForm, triggerOf, newTriggerForm, withCorner } from "./triggers";

const CORNER_NAMES = ["x", "y", "z"] as const;

interface FieldsProps {
  form: TriggerForm;
  /** the script hashes kept this session */
  kept: readonly string[];
  /** the block the pointer last picked, which a corner can take */
  picked?: Vec3;
  disabled: boolean;
  onChange: (f: TriggerForm) => void;
}

/** The trigger's fields. A box's corners and a timer's period are typed; a kept watch shows what it is. */
export function TriggerFields({ form, kept, picked, disabled, onChange }: FieldsProps) {
  const set = (patch: Partial<TriggerForm>) => onChange({ ...form, ...patch });
  const corner = (which: "min" | "max", i: number, value: string) => {
    const next = [...form[which]] as [string, string, string];
    next[i] = value;
    set(which === "min" ? { min: next } : { max: next });
  };
  const keptWatch: Watch | null = form.keptWatch;

  return (
    <Stack gap="xs">
      <TextInput
        label="Name"
        description="Shown in the editor and the log; 32 characters at most"
        value={form.name}
        maxLength={32}
        disabled={disabled}
        onChange={(e) => set({ name: e.currentTarget.value })}
      />
      {form.kind === "kept" && keptWatch && (
        <Text fz="xs" c="moon.5">
          This trigger watches {"Prop" in keptWatch ? "a prop" : "a channel"}; its watch and events stay as they are.
        </Text>
      )}
      {form.kind === "box" && (
        <>
          <Text fz="sm" fw={600}>
            Box, in whole blocks
          </Text>
          {(["min", "max"] as const).map((which) => (
            <Group key={which} gap="xs" wrap="nowrap" align="flex-end">
              {form[which].map((v, i) => (
                <TextInput
                  key={CORNER_NAMES[i]}
                  label={`${which === "min" ? "Low" : "High"} ${CORNER_NAMES[i]}`}
                  value={v}
                  size="xs"
                  w={70}
                  disabled={disabled}
                  onChange={(e) => corner(which, i, e.currentTarget.value)}
                />
              ))}
              {picked && (
                <Button size="xs" variant="default" disabled={disabled} onClick={() => onChange(withCorner(form, which, picked))}>
                  {which === "min" ? "Low" : "High"} = picked
                </Button>
              )}
            </Group>
          ))}
          <Checkbox label="When a player walks in (Enter)" checked={form.enter} disabled={disabled} onChange={(e) => set({ enter: e.currentTarget.checked })} />
          <Checkbox label="When a player walks out (Leave)" checked={form.leave} disabled={disabled} onChange={(e) => set({ leave: e.currentTarget.checked })} />
        </>
      )}
      {form.kind === "timer" && (
        <TextInput
          label="Every (seconds)"
          description="1 to 3600"
          value={form.every}
          disabled={disabled}
          onChange={(e) => set({ every: e.currentTarget.value })}
        />
      )}
      <Select
        label="Kept script"
        placeholder={kept.length ? "Pick one of this session's scripts" : "Keep a script on the Scripts panel first"}
        data={kept.map((h) => ({ value: h, label: h }))}
        value={kept.includes(form.hash) ? form.hash : null}
        onChange={(v) => v && set({ hash: v })}
        disabled={disabled || kept.length === 0}
        clearable
      />
      <TextInput
        label="Script hash"
        description="32 hex characters, from the Scripts panel"
        value={form.hash}
        disabled={disabled}
        onChange={(e) => set({ hash: e.currentTarget.value.trim() })}
        styles={{ input: { fontFamily: "monospace" } }}
      />
      <TextInput
        label="Function"
        description="A global function of that script, a Luau name"
        value={form.func}
        maxLength={32}
        disabled={disabled}
        onChange={(e) => set({ func: e.currentTarget.value })}
      />
      <Textarea
        label="Parameters"
        description="A JSON object, given to the function as ctx.params"
        value={form.params}
        autosize
        minRows={2}
        maxRows={8}
        disabled={disabled}
        onChange={(e) => set({ params: e.currentTarget.value })}
        styles={{ input: { fontFamily: "monospace", fontSize: "0.8rem" } }}
      />
      <Checkbox label="On" checked={form.enabled} disabled={disabled} onChange={(e) => set({ enabled: e.currentTarget.checked })} />
    </Stack>
  );
}

interface Props {
  /** the box picked by the pointer's last block, if any */
  picked?: Vec3;
  kept: readonly string[];
  edits: Edits;
  submit: (make: (ref: number) => Command) => number;
  retry: (ref: number) => void;
  forget: (ref: number) => void;
  /** called when the create is done, or when the author lets go of the form */
  onClose: () => void;
}

export function NewTrigger({ picked, kept, edits, submit, retry, forget, onClose }: Props) {
  const [form, setForm] = useState<TriggerForm>(() => newTriggerForm());
  const [pending, setPending] = useState<number>();
  const [problem, setProblem] = useState<string>();
  const mine = pending === undefined ? undefined : edits.get(pending);

  // the create is done when its edit leaves the open edits
  useEffect(() => {
    if (pending !== undefined && !edits.has(pending)) onClose();
  }, [edits, pending, onClose]);

  const apply = () => {
    const built = triggerOf(form, null, null);
    if (!built.ok) {
      setProblem(built.error);
      return;
    }
    // a new try after a refusal is a new edit: let go of the old one first
    if (pending !== undefined) forget(pending);
    setProblem(undefined);
    const component = { Trigger: built.value };
    setPending(submit((ref) => ({ type: "create", component, ref })));
  };

  const busy = mine?.status === "sent";

  return (
    <Stack gap="sm" role="dialog" aria-label="New trigger">
      <Group justify="space-between" wrap="nowrap">
        <Text fw={700} fz="sm">
          New trigger
        </Text>
        <Button size="xs" variant="subtle" onClick={onClose}>
          Close
        </Button>
      </Group>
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
      <Button size="sm" onClick={apply} disabled={busy} w="fit-content">
        {busy ? "Sending…" : "Create trigger"}
      </Button>
    </Stack>
  );
}
