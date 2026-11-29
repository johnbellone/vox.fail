// Painted biomes (Advanced only, docs/design/biomes.md): the form that paints one, opened by the
// Paint biome button, and the inspector for a selected one. A painted biome is a rectangle of 4 m
// cells that is the chosen biome, over whatever the world's map says: its look, weather, sounds,
// rules and plants change there; its blocks don't. Apply sends one `create` or `set` with a fresh
// ref, Remove one `remove`, followed as the node forms follow theirs. Regrow ground is the one
// thing that changes blocks: a `build` of the painting, which the server turns into rewriting the
// natural ground's top blocks under it as the biome's own (a build like a node's, undone the same
// way); a refusal comes back on the page's refusal line.
import { Alert, Button, Group, Select, Stack, Text, TextInput } from "@mantine/core";
import { useEffect, useMemo, useState } from "react";
import { messageOf } from "../../api/client";
import { BIOME_IDS, type BiomePaint, type Command, MAX_PAINT_SIDE, sendCommand } from "../../game/editor";
import { EditNotice, type Submit, useAdoptSaved, useEditFollow } from "./follow";
import {
  type BiomeForm,
  biomeFormOf,
  biomeName,
  biomePaintOf,
  createEntity,
  type Edits,
  newBiomeFormOf,
  removeEntity,
  retryCommand,
  setEntity,
  type Spot,
} from "./state";

const BIOMES = BIOME_IDS.map((id) => ({ value: id, label: biomeName(id) }));

/** The biome, corner and size fields, shared by the form and the inspector. */
function BiomeFields({ form, busy, set }: { form: BiomeForm; busy: boolean; set: (p: Partial<BiomeForm>) => void }) {
  const pair = (key: "at" | "size", i: number, v: string) => {
    const next = [...form[key]] as [string, string];
    next[i] = v;
    set({ [key]: next });
  };
  return (
    <>
      <Select
        label="Biome"
        data={BIOMES}
        value={form.biome}
        allowDeselect={false}
        disabled={busy}
        onChange={(v) => v && set({ biome: v })}
      />
      <Group gap="xs" grow>
        <TextInput label="Corner x (cells)" inputMode="numeric" value={form.at[0]} disabled={busy} onChange={(e) => pair("at", 0, e.currentTarget.value)} />
        <TextInput label="Corner z (cells)" inputMode="numeric" value={form.at[1]} disabled={busy} onChange={(e) => pair("at", 1, e.currentTarget.value)} />
      </Group>
      <Group gap="xs" grow>
        <TextInput label="Size x (cells)" inputMode="numeric" value={form.size[0]} disabled={busy} onChange={(e) => pair("size", 0, e.currentTarget.value)} />
        <TextInput label="Size z (cells)" inputMode="numeric" value={form.size[1]} disabled={busy} onChange={(e) => pair("size", 1, e.currentTarget.value)} />
      </Group>
      <Text c="moon.5" fz="xs">
        A cell is 4 m (16 blocks); each side is 1 to {MAX_PAINT_SIDE} cells. Its middle must be within your reach.
      </Text>
    </>
  );
}

interface NewProps {
  /** the spot the Portal tool last marked: the painting is centred on it */
  spot?: Spot;
  edits: Edits;
  submit: Submit;
  retry: (ref: number) => void;
  forget: (ref: number) => void;
  /** called when the create is done, or when the author lets go of the form */
  onClose: () => void;
}

export function NewBiomePaint({ spot, edits, submit, retry, forget, onClose }: NewProps) {
  const [form, setForm] = useState<BiomeForm>(() => newBiomeFormOf(spot));
  const [pending, setPending] = useState<number>();
  const [problem, setProblem] = useState<string>();
  const mine = pending === undefined ? undefined : edits.get(pending);

  // the create is done when its edit leaves the open edits
  useEffect(() => {
    if (pending !== undefined && !edits.has(pending)) onClose();
  }, [edits, pending, onClose]);

  const apply = () => {
    const built = biomePaintOf(form);
    if (!built.ok) {
      setProblem(built.error);
      return;
    }
    if (pending !== undefined) forget(pending);
    setProblem(undefined);
    const paint = built.value;
    setPending(submit((ref: number): Command => createEntity({ BiomePaint: paint }, ref)));
  };
  const busy = mine?.status === "sent";
  const set = (patch: Partial<BiomeForm>) => setForm((f) => ({ ...f, ...patch }));

  return (
    <Stack gap="sm">
      <Text fw={700} fz="sm">
        Paint a biome
      </Text>
      <BiomeFields form={form} busy={busy} set={set} />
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
        <Button size="sm" onClick={apply} disabled={busy}>
          {busy ? "Sending…" : "Paint"}
        </Button>
        <Button size="sm" variant="default" onClick={onClose} disabled={busy}>
          Cancel
        </Button>
      </Group>
    </Stack>
  );
}

interface InspectorProps {
  entity: number;
  /** the seq the page holds for this painting now: what a reload takes */
  seq: number;
  paint: BiomePaint;
  edits: Edits;
  submit: Submit;
  retry: (ref: number) => void;
  forget: (ref: number) => void;
}

export function BiomePaintInspector({ entity, seq, paint, edits, submit, retry, forget }: InspectorProps) {
  const [form, setForm] = useState<BiomeForm>(() => biomeFormOf(paint));
  const [expectSeq, setExpectSeq] = useState<number>(seq);
  const follow = useEditFollow(edits, submit, forget);
  const current = useMemo(() => ({ seq }), [seq]);
  useAdoptSaved(current, expectSeq, follow.doneTick, (r) => setExpectSeq(r.seq));

  const apply = () => {
    const built = biomePaintOf(form);
    if (!built.ok) return follow.setProblem(built.error);
    const next = built.value;
    follow.start((ref) => setEntity(entity, { BiomePaint: next }, expectSeq, ref));
  };
  const remove = () => follow.start((ref) => removeEntity(entity, expectSeq, ref));
  const [regrowProblem, setRegrowProblem] = useState<string>();
  // regrows the ground under the painting as the server holds it
  const regrow = () => {
    setRegrowProblem(undefined);
    try {
      sendCommand({ type: "build", node: entity });
    } catch (err) {
      setRegrowProblem(messageOf(err));
    }
  };
  const reload = () => {
    follow.clear();
    setForm(biomeFormOf(paint));
    setExpectSeq(seq);
  };
  const busy = follow.busy;
  const set = (patch: Partial<BiomeForm>) => setForm((f) => ({ ...f, ...patch }));

  return (
    <Stack gap="sm">
      <Text fw={700} fz="sm">
        Painted biome
      </Text>
      <BiomeFields form={form} busy={busy} set={set} />
      {follow.problem && (
        <Alert color="ember" role="alert">
          {follow.problem}
        </Alert>
      )}
      {regrowProblem && (
        <Alert color="ember" role="alert">
          {regrowProblem}
        </Alert>
      )}
      <EditNotice edits={edits} pending={follow.pending} retry={retry} reload={reload} />
      <Group gap="xs">
        <Button size="sm" onClick={apply} disabled={busy}>
          {busy ? "Sending…" : "Apply"}
        </Button>
        <Button size="sm" variant="default" onClick={regrow} disabled={busy}>
          Regrow ground
        </Button>
        <Button size="sm" variant="default" color="ember" onClick={remove} disabled={busy}>
          Remove
        </Button>
      </Group>
      <Text size="xs" c="dimmed">
        Regrow ground makes the natural ground under the painting this biome's own (up to 16 × 16 cells;
        placed blocks, water and plots stay). Apply your changes first.
      </Text>
    </Stack>
  );
}
