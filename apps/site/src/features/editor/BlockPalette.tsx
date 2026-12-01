// The block palette, shown in the left column while the Blocks tool is held: the fill mode (what a
// box fill writes, and the block a Replace fill writes over), the brush size, then every block of the
// world (the names the client sent with `ready`), in a scrollable grid. Choosing one tells the
// client to paint with it; the choice is the page's, the client checks the name against the
// world's palette again. The fill mode alone is also shown while the Box tool is held (FillModes).

import { Box, Button, SegmentedControl, Select, SimpleGrid, Stack, Text } from "@mantine/core";
import type { Brush, Command, FillChoice } from "../../game/editor";

/** The command that makes `name` the block to paint with. */
export function chooseBlock(name: string): Command {
  return { type: "block", name };
}

const FILL_MODES: { value: FillChoice; label: string }[] = [
  { value: "solid", label: "Solid" },
  { value: "hollow", label: "Hollow" },
  { value: "walls", label: "Walls" },
  { value: "replace", label: "Replace" },
  { value: "clear", label: "Clear" },
];

const BRUSHES: { value: Brush; label: string }[] = [
  { value: "block", label: "1 block" },
  { value: "m1", label: "1 m" },
  { value: "m2", label: "2 m" },
  { value: "m4", label: "4 m" },
];

interface FillProps {
  palette: string[];
  fillMode: FillChoice;
  /** the block a Replace fill writes over, or null until one is chosen */
  replaceFrom: string | null;
  /** the page's choice of mode and, for Replace, the block it writes over */
  onFillMode: (mode: FillChoice, from: string | null) => void;
}

/** The fill-mode picker. Replace shows a second select for the block it replaces. */
export function FillModes({ palette, fillMode, replaceFrom, onFillMode }: FillProps) {
  return (
    <Stack gap="xs">
      <Text fw={700} fz="sm">
        Fill
      </Text>
      <Select
        size="xs"
        aria-label="Fill mode"
        allowDeselect={false}
        data={FILL_MODES}
        value={fillMode}
        onChange={(v) => {
          if (v !== null) onFillMode(v as FillChoice, replaceFrom);
        }}
      />
      {fillMode === "replace" && (
        <Select
          size="xs"
          label="Replace from"
          placeholder="Choose a block"
          searchable
          data={palette}
          value={replaceFrom}
          onChange={(v) => onFillMode("replace", v)}
        />
      )}
    </Stack>
  );
}

interface Props {
  palette: string[];
  chosen?: string;
  onChoose: (name: string) => void;
  fillMode: FillChoice;
  replaceFrom: string | null;
  onFillMode: (mode: FillChoice, from: string | null) => void;
  brush: Brush;
  onBrush: (size: Brush) => void;
}

export function BlockPalette({ palette, chosen, onChoose, fillMode, replaceFrom, onFillMode, brush, onBrush }: Props) {
  return (
    <Box>
      <FillModes palette={palette} fillMode={fillMode} replaceFrom={replaceFrom} onFillMode={onFillMode} />
      <Text fw={700} fz="sm" mt="md" mb="xs">
        Brush
      </Text>
      <SegmentedControl
        size="xs"
        fullWidth
        aria-label="Brush size"
        data={BRUSHES}
        value={brush}
        onChange={(v) => onBrush(v as Brush)}
      />
      <Text fw={700} fz="sm" mt="md" mb="xs">
        Blocks
      </Text>
      {palette.length === 0 ? (
        <Text c="moon.5" fz="sm">
          The world's blocks appear once it is open.
        </Text>
      ) : (
        <Box mah={260} style={{ overflowY: "auto" }} aria-label="Block palette">
          <SimpleGrid cols={2} spacing={4}>
            {palette.map((name) => (
              <Button
                key={name}
                size="compact-xs"
                variant={name === chosen ? "filled" : "default"}
                aria-pressed={name === chosen}
                title={name}
                onClick={() => onChoose(name)}
                styles={{ label: { overflow: "hidden", textOverflow: "ellipsis" } }}
              >
                {name}
              </Button>
            ))}
          </SimpleGrid>
        </Box>
      )}
    </Box>
  );
}
