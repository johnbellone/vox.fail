// The right column: a selected portal or prop gets its form, and a node its form in Advanced; any
// other entity shows its raw data.

import { Button, Code, Stack, Text } from "@mantine/core";
import type { Item, WorldEntry } from "../../api/types";
import type { Command, NodePreview, Tool } from "../../game/editor";
import { BiomePaintInspector } from "./BiomePaint";
import { NodeInspector } from "./NodeInspector";
import { PortalInspector } from "./PortalInspector";
import { PropInspector } from "./PropInspector";
import {
  BLOCK_M,
  type BoxSpan,
  boxSize,
  type Edits,
  type FillDone,
  labelOf,
  type PropEntry,
  propNameOf,
  type Row,
} from "./state";

interface Props {
  row: Row | undefined;
  /** the client's preview of the selected node, if it has sent one */
  nodePreview?: NodePreview;
  /** the catalogue's props, for a prop's name */
  catalogue: readonly PropEntry[];
  advanced: boolean;
  worlds: readonly WorldEntry[];
  items: readonly Item[];
  itemsError?: string;
  edits: Edits;
  submit: (make: (ref: number) => Command) => number;
  retry: (ref: number) => void;
  forget: (ref: number) => void;
  /** the active tool: the Box tool shows the box */
  tool: Tool;
  box: BoxSpan | null;
  /** the last box fill the client finished, if any */
  lastFill: FillDone | null;
  /** sends the box as a fill */
  onFill: () => void;
}

/** The Box tool's box: its size, its cells, why the rules refuse it (if they do), and the Fill button. */
function BoxSection({ box, lastFill, onFill }: { box: BoxSpan | null; lastFill: FillDone | null; onFill: () => void }) {
  const filled = lastFill && (
    <Text fz="sm" aria-live="polite">
      {`Filled: ${lastFill.changed} changed, ${lastFill.left} left`}
    </Text>
  );
  if (box === null) {
    return (
      <Stack gap="xs">
        <Text c="moon.5" fz="sm">
          Press on a block face and drag to mark a box.
        </Text>
        {filled}
      </Stack>
    );
  }
  const [w, h, d] = boxSize(box);
  return (
    <Stack gap="xs">
      <Text fz="sm">
        {`${w} × ${h} × ${d} blocks (${w * BLOCK_M} m × ${h * BLOCK_M} m × ${d * BLOCK_M} m)`}
      </Text>
      <Text fz="sm">{box.cells} cells</Text>
      {box.why !== null && (
        <Text c="ember" fz="sm">
          {box.why}
        </Text>
      )}
      <Button size="sm" onClick={onFill} disabled={box.why !== null}>
        Fill
      </Button>
      {filled}
    </Stack>
  );
}

export function Inspector({
  row,
  nodePreview,
  catalogue,
  advanced,
  worlds,
  items,
  itemsError,
  edits,
  submit,
  retry,
  forget,
  tool,
  box,
  lastFill,
  onFill,
}: Props) {
  return (
    <Stack gap="xs" p="sm" w={{ base: "100%", md: 280 }} style={{ flexShrink: 0 }}>
      <Text fw={700} fz="sm">
        Inspector
      </Text>
      {tool === "box" && <BoxSection box={box} lastFill={lastFill} onFill={onFill} />}
      {row && "Portal" in row.component ? (
        <PortalInspector
          key={row.entity}
          entity={row.entity}
          seq={row.seq}
          portal={row.component.Portal}
          advanced={advanced}
          worlds={worlds}
          items={items}
          itemsError={itemsError}
          edits={edits}
          submit={submit}
          retry={retry}
          forget={forget}
        />
      ) : row && "Prop" in row.component ? (
        <PropInspector
          key={row.entity}
          entity={row.entity}
          seq={row.seq}
          prop={row.component.Prop}
          name={propNameOf(row.component.Prop.prop, catalogue)}
          advanced={advanced}
          edits={edits}
          submit={submit}
          retry={retry}
          forget={forget}
        />
      ) : row && "Node" in row.component && advanced ? (
        <NodeInspector
          key={row.entity}
          entity={row.entity}
          seq={row.seq}
          node={row.component.Node}
          blocks={nodePreview?.node === row.entity ? (nodePreview.blocks ?? undefined) : undefined}
          tooBig={nodePreview?.node === row.entity && nodePreview.tooBig}
          edits={edits}
          submit={submit}
          retry={retry}
          forget={forget}
        />
      ) : row && "BiomePaint" in row.component && advanced ? (
        <BiomePaintInspector
          key={row.entity}
          entity={row.entity}
          seq={row.seq}
          paint={row.component.BiomePaint}
          edits={edits}
          submit={submit}
          retry={retry}
          forget={forget}
        />
      ) : row ? (
        <>
          <Text fz="sm">{labelOf(row, catalogue)}</Text>
          <Code block fz="xs">
            {JSON.stringify(row.component, null, 2)}
          </Code>
        </>
      ) : (
        <Text c="moon.5" fz="sm">
          Select something in the world or in the list below.
        </Text>
      )}
    </Stack>
  );
}
