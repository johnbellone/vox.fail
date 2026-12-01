// The top bar: the world's name, the Basic/Advanced switch (only for those who may use it),
// Undo and Redo (of your own changes; the client keeps them and says when there is nothing to
// undo), and whether the link to the world is up, with who else is here.

import { Badge, Button, Group, NumberInput, SegmentedControl, Switch, Text } from "@mantine/core";
import type { ViewChoice } from "../../game/editor";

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
  /** the layer slice's top layer, or null when it is off */
  slice: number | null;
  onSlice: (top: number | null) => void;
  view: ViewChoice;
  onView: (mode: ViewChoice) => void;
  /** play mode: the controls drive the body, not the editor's camera */
  playing: boolean;
  onPlay: (on: boolean) => void;
}

export function EditorHeader({
  world,
  mode,
  onMode,
  canAdvanced,
  players,
  up,
  onUndo,
  onRedo,
  slice,
  onSlice,
  view,
  onView,
  playing,
  onPlay,
}: Props) {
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
      <Group gap="xs" wrap="wrap">
        {/* the slice is off until its switch is on; its layer is typed in only then */}
        <Switch
          size="xs"
          label="Slice"
          checked={slice !== null}
          onChange={(e) => onSlice(e.currentTarget.checked ? 0 : null)}
        />
        <NumberInput
          size="xs"
          w={90}
          aria-label="Slice layer"
          disabled={slice === null}
          allowDecimal={false}
          value={slice ?? ""}
          onChange={(v) => {
            if (typeof v === "number") onSlice(v);
          }}
        />
        <SegmentedControl
          size="xs"
          value={view}
          onChange={(v) => onView(v as ViewChoice)}
          data={[
            { label: "Orbit", value: "orbit" },
            { label: "Plan", value: "plan" },
          ]}
        />
        <Button size="xs" variant={playing ? "filled" : "default"} aria-pressed={playing} onClick={() => onPlay(!playing)}>
          {playing ? "Edit" : "Play"}
        </Button>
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
