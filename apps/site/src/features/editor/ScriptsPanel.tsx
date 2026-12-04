// The Scripts panel (Advanced, editors only): a monospace box for a script the editor writes.
// Check and keep sends it to the world, which compiles it and keeps it under its hash; the hash
// is then offered by the trigger form. The world's answer comes back as script_done or
// script_refused, and the page passes it in as `result`. This is the only check: the world compiles
// the script, it does not run it, and a dry run is not in this version.

import { Accordion, Alert, Button, Group, Stack, Text, Textarea } from "@mantine/core";
import { useEffect, useRef, useState } from "react";
import { type Command, MAX_SCRIPT_SOURCE } from "../../game/editor";
import { HOST_API, refusalHint, scriptProblem } from "./scripts";

/** The world's answer to the last script the page sent (a new object for each answer). */
export type ScriptResult = { kind: "done"; hash: string } | { kind: "refused"; why: string; message: string };

interface Props {
  result: ScriptResult | undefined;
  /** called with each hash the world keeps, so the trigger form can offer it */
  onKept: (hash: string) => void;
  send: (c: Command) => void;
  onClose: () => void;
}

export function ScriptsPanel({ result, onKept, send, onClose }: Props) {
  const [source, setSource] = useState("");
  const [problem, setProblem] = useState<string>();
  const [busy, setBusy] = useState(false);
  const [shown, setShown] = useState<ScriptResult>();
  // the answer that was current when this check was sent: only a newer one is this check's
  const before = useRef<ScriptResult | undefined>(undefined);

  useEffect(() => {
    if (!busy || result === before.current) return;
    setBusy(false);
    setShown(result);
    if (result?.kind === "done") onKept(result.hash);
  }, [result, busy, onKept]);

  const check = () => {
    const bad = scriptProblem(source);
    setProblem(bad ?? undefined);
    if (bad) return;
    setShown(undefined);
    before.current = result;
    setBusy(true);
    try {
      send({ type: "put_script", source });
    } catch (err) {
      setBusy(false);
      setProblem(err instanceof Error ? err.message : "The editor is not running.");
    }
  };

  const bytes = new TextEncoder().encode(source).length;
  const hint = shown?.kind === "refused" ? refusalHint(shown.why) : undefined;

  return (
    <Stack gap="sm" role="region" aria-label="Scripts">
      <Group justify="space-between" wrap="nowrap">
        <Text fw={700} fz="sm">
          Script
        </Text>
        <Button size="xs" variant="subtle" onClick={onClose}>
          Close
        </Button>
      </Group>
      <Textarea
        aria-label="Script source"
        value={source}
        onChange={(e) => setSource(e.currentTarget.value)}
        autosize
        minRows={12}
        maxRows={28}
        maxLength={MAX_SCRIPT_SOURCE}
        styles={{ input: { fontFamily: "monospace", fontSize: "0.85rem" } }}
        disabled={busy}
      />
      <Text fz="xs" c="moon.5">
        {bytes.toLocaleString()} of {(MAX_SCRIPT_SOURCE / 1024).toString()} KiB
      </Text>
      {problem && (
        <Alert color="ember" role="alert">
          {problem}
        </Alert>
      )}
      {shown?.kind === "done" && (
        <Alert role="status">
          Kept as <Text component="span" ff="monospace">{shown.hash}</Text>. A trigger can now run it.
        </Alert>
      )}
      {shown?.kind === "refused" && (
        <Alert color="ember" role="alert">
          {shown.message}
          {hint && <Text fz="xs" mt={4}>{hint}</Text>}
        </Alert>
      )}
      <Button size="sm" onClick={check} disabled={busy} w="fit-content">
        {busy ? "Checking…" : "Check and keep"}
      </Button>
      <Text fz="xs" c="moon.5">
        The world compiles the script and keeps it; it does not run it.
      </Text>
      <Accordion variant="contained">
        <Accordion.Item value="api">
          <Accordion.Control>Host API names</Accordion.Control>
          <Accordion.Panel>
            <Text fz="xs" c="moon.5" mb="xs">
              Each is a function under the global vox. Their signatures are in data/scripting/vox.d.luau.
            </Text>
            <Stack gap={2}>
              {HOST_API.map((name) => (
                <Text key={name} ff="monospace" fz="xs">
                  vox.{name}
                </Text>
              ))}
            </Stack>
          </Accordion.Panel>
        </Accordion.Item>
      </Accordion>
    </Stack>
  );
}
