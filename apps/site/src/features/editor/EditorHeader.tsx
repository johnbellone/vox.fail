// The top bar: the world's name, the Basic/Advanced switch (only for those who may use it),
// Undo and Redo (of your own changes; the client keeps them and says when there is nothing to
// undo), and whether the link to the world is up, with who else is here.

import { Badge, Button, Group, SegmentedControl, Text } from "@mantine/core";

export type Mode = "basic" | "advanced";

interface Props {
  world: string;
  mode: Mode;
  onMode: (m: Mode) => void;
  /** whether this account may use Advanced controls in this world */
  canAdvanced: boolean;
  /** the other players' names (the client's list, already cleaned) */
  players: string[];
  /** the link to the world: null until the client has said */
  up: boolean | null;
  onUndo: () => void;
  onRedo: () => void;
}

export function EditorHeader({ world, mode, onMode, canAdvanced, players, up, onUndo, onRedo }: Props) {
  return (
    <Group justify="space-between" wrap="wrap" px="md" py="sm" gap="sm">
      <Group gap="sm" wrap="wrap">
        <Text fw={700} fz="lg">
          {world}
        </Text>
        {canAdvanced ? (
          <SegmentedControl
            size="xs"
            value={mode}
            onChange={(v) => onMode(v as Mode)}
            data={[
              { label: "Basic", value: "basic" },
              { label: "Advanced", value: "advanced" },
            ]}
          />
        ) : (
          <Text c="moon.5" fz="sm">
            Basic
          </Text>
        )}
      </Group>
      <Group gap="xs">
        {/* with the link down the world cannot take the command, so both wait for it. The client does
            not report undo depth yet, so they stay enabled when there is nothing to undo. */}
        <Button size="xs" variant="default" onClick={onUndo} disabled={up === false}>
          Undo
        </Button>
        <Button size="xs" variant="default" onClick={onRedo} disabled={up === false}>
          Redo
        </Button>
        {up === false ? (
          <Badge color="ember" variant="light" aria-live="polite">
            offline — reconnecting
          </Badge>
        ) : up === null ? (
          <Badge color="moon" variant="light" aria-live="polite">
            connecting…
          </Badge>
        ) : (
          <Badge
            color="gate"
            variant="light"
            aria-live="polite"
            title={players.length > 0 ? players.join(", ") : "No one else is here"}
          >
            ● live · {players.length} here
          </Badge>
        )}
      </Group>
    </Group>
  );
}
