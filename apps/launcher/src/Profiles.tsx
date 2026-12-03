// The Profiles tab: edit a profile (name, channel, world, detail, far settings, intro, game
// folder, and the resource packs it turns on, in order) and save it. Rust checks every field again
// and builds the game's flags from the saved profile; a refusal comes back as the error shown here.

import { ActionIcon, Button, Checkbox, Group, NativeSelect, Paper, Select, Stack, Switch, Text, TextInput, Title } from "@mantine/core";
import { useEffect, useRef, useState } from "react";
import {
  CHANNELS,
  DETAILS,
  FAR_KEYS,
  deleteProfile,
  farFromRows,
  farValueOk,
  moveItem,
  newProfile,
  packNote,
  saveProfile,
  type PackInfo,
  type Profile,
  type Profiles as Book,
} from "./api";

interface Props {
  book: Book;
  packs: PackInfo[];
  protocol: number | null;
  running: boolean;
  onBook: (book: Book) => void;
  onError: (message: string | null) => void;
}

/** The editor's copy of a profile: far settings as rows, so a half-typed row can exist. */
interface Draft {
  profile: Profile;
  far: [string, string][];
}

function draftOf(profile: Profile): Draft {
  return { profile, far: Object.entries(profile.far) };
}

export function Profiles({ book, packs, protocol, running, onBook, onError }: Props) {
  // "" is a profile that is not saved yet.
  const [editing, setEditing] = useState(book.selected);
  const [draft, setDraft] = useState<Draft>(() => draftOf(book.profiles.find((p) => p.id === book.selected) ?? newProfile()));
  const [busy, setBusy] = useState(false);

  // Follows the saved profile when the one being edited changes on disk (a save, a delete, a removed
  // pack) or another one is picked here, but not when only the list around it changes (picking a
  // profile on the Play tab must not throw away a half-made edit).
  const synced = useRef<string>("");
  useEffect(() => {
    const saved = book.profiles.find((p) => p.id === editing);
    if (saved) {
      const key = `${editing}:${JSON.stringify(saved)}`;
      if (key !== synced.current) {
        synced.current = key;
        setDraft(draftOf(saved));
      }
    } else if (editing !== "") setEditing(book.selected);
  }, [book, editing]);

  const p = draft.profile;
  const set = (change: Partial<Profile>) => setDraft((d) => ({ ...d, profile: { ...d.profile, ...change } }));
  const farBad = draft.far.some(([, value]) => !farValueOk(value));

  async function run(task: () => Promise<Book>, after?: (next: Book) => void) {
    setBusy(true);
    onError(null);
    try {
      const next = await task();
      onBook(next);
      after?.(next);
    } catch (e) {
      onError(String(e));
    } finally {
      setBusy(false);
    }
  }

  const save = () =>
    run(
      () => saveProfile({ ...p, far: farFromRows(draft.far) }),
      (next) => {
        // A new profile is the last in the list; keep editing it under its new id.
        if (p.id === "") setEditing(next.profiles[next.profiles.length - 1]?.id ?? next.selected);
      },
    );

  const remove = () =>
    run(
      () => deleteProfile(p.id),
      (next) => setEditing(next.selected),
    );

  // Enabled packs first, in order, then the rest. A hash with no installed pack is not shown.
  const enabled = p.packs.map((h) => packs.find((k) => k.hash === h)).filter((k): k is PackInfo => k !== undefined);
  const others = packs.filter((k) => !p.packs.includes(k.hash));

  return (
    <Paper>
      <Stack>
        <Group justify="space-between">
          <Title order={2} size="h4">
            Profiles
          </Title>
          <Group>
            <Select
              aria-label="Profile to edit"
              value={editing === "" ? null : editing}
              placeholder="New profile"
              data={book.profiles.map((k) => ({ value: k.id, label: k.name }))}
              allowDeselect={false}
              onChange={(id) => id && setEditing(id)}
              w={200}
            />
            <Button
              variant="default"
              onClick={() => {
                setEditing("");
                setDraft(draftOf(newProfile()));
              }}
            >
              New
            </Button>
          </Group>
        </Group>

        <TextInput label="Name" value={p.name} maxLength={40} onChange={(e) => set({ name: e.currentTarget.value })} />
        <NativeSelect label="Channel" value={p.channel} data={CHANNELS.includes(p.channel) ? CHANNELS : [...CHANNELS, p.channel]} onChange={(e) => set({ channel: e.currentTarget.value })} />
        <TextInput
          label="World"
          description="A ws:// or wss:// address. Empty uses the game's own default. When you are signed in, the game sends your launch token to this world, so use only worlds you trust, and wss:// where you can."
          value={p.world ?? ""}
          maxLength={256}
          onChange={(e) => set({ world: e.currentTarget.value.trim() || null })}
        />
        <Select
          label="Detail"
          placeholder="Automatic"
          clearable
          value={p.detail}
          data={DETAILS}
          onChange={(value) => set({ detail: value })}
        />

        <Stack gap="xs">
          <Text size="sm" fw={500}>
            Far settings
          </Text>
          {draft.far.map(([key, value], i) => (
            <Group key={i} wrap="nowrap" align="flex-start">
              <NativeSelect
                aria-label="Setting"
                value={key}
                data={FAR_KEYS}
                onChange={(e) => {
                  const next = e.currentTarget.value;
                  setDraft((d) => ({ ...d, far: d.far.map((row, j) => (j === i ? [next, row[1]] : row)) }));
                }}
              />
              <TextInput
                aria-label="Value"
                value={value}
                error={farValueOk(value) ? undefined : "Digits and dots"}
                onChange={(e) => {
                  const next = e.currentTarget.value;
                  setDraft((d) => ({ ...d, far: d.far.map((row, j) => (j === i ? [row[0], next] : row)) }));
                }}
              />
              <Button variant="default" onClick={() => setDraft((d) => ({ ...d, far: d.far.filter((_, j) => j !== i) }))}>
                Remove
              </Button>
            </Group>
          ))}
          <div>
            <Button variant="default" onClick={() => setDraft((d) => ({ ...d, far: [...d.far, [FAR_KEYS[0] ?? "far", "0"]] }))}>
              Add a setting
            </Button>
          </div>
        </Stack>

        <Switch label="Play the intro" checked={p.intro} onChange={(e) => set({ intro: e.currentTarget.checked })} />
        <TextInput
          label="Game folder"
          description="An absolute path. Empty uses your own Vox folder."
          value={p.game_dir ?? ""}
          maxLength={1024}
          onChange={(e) => set({ game_dir: e.currentTarget.value.trim() || null })}
        />

        <Stack gap="xs">
          <Text size="sm" fw={500}>
            Resource packs
          </Text>
          {packs.length === 0 && (
            <Text size="sm" c="dimmed">
              No packs are installed. Add one in Packs.
            </Text>
          )}
          {enabled.map((pack, i) => (
            <Group key={pack.hash} wrap="nowrap">
              <Checkbox
                checked
                label={`${i + 1}. ${pack.name}`}
                description={packNote(pack, protocol) ?? undefined}
                onChange={() => set({ packs: p.packs.filter((h) => h !== pack.hash) })}
              />
              <ActionIcon variant="default" aria-label="Move up" disabled={i === 0} onClick={() => set({ packs: moveItem(p.packs, i, -1) })}>
                ↑
              </ActionIcon>
              <ActionIcon
                variant="default"
                aria-label="Move down"
                disabled={i === enabled.length - 1}
                onClick={() => set({ packs: moveItem(p.packs, i, 1) })}
              >
                ↓
              </ActionIcon>
            </Group>
          ))}
          {others.map((pack) => (
            <Checkbox
              key={pack.hash}
              checked={false}
              label={pack.name}
              description={packNote(pack, protocol) ?? undefined}
              onChange={() => set({ packs: [...p.packs, pack.hash] })}
            />
          ))}
          {enabled.length > 1 && (
            <Text size="sm" c="dimmed">
              The game reads the last pack first, so a later pack wins where two replace the same file.
            </Text>
          )}
        </Stack>

        <Group>
          <Button onClick={save} loading={busy} disabled={busy || farBad || p.name.trim() === ""}>
            Save
          </Button>
          <Button variant="default" onClick={remove} disabled={busy || p.id === "" || book.profiles.length < 2}>
            Delete
          </Button>
          {running && <Text size="sm">Changes apply the next time you start the game.</Text>}
        </Group>
      </Stack>
    </Paper>
  );
}
