// The Play panel: pick a channel, install or update its version, start the game, and read what
// it prints. All network work and the game process are in Rust; this only calls the commands
// in api.ts and listens to their events.

import { Alert, Button, Code, Group, Paper, Progress, ScrollArea, SegmentedControl, Stack, Text, Title } from "@mantine/core";
import { useCallback, useEffect, useRef, useState } from "react";
import {
  describeExit,
  gameLogTail,
  installChannel,
  onGameExit,
  onGameLine,
  onInstallProgress,
  percent,
  playButton,
  startGame,
  versionsState,
  type InstallProgress,
  type VersionsState,
} from "./api";

const CHANNELS = ["stable", "beta"];
/** The lines of game output the page keeps; the launcher keeps the same number. */
const KEEP_LINES = 500;

interface Props {
  /** Whether a player is signed in; if not, the game starts as a guest. */
  signedIn: boolean;
  /** A sign-in is waiting in the browser: Play waits too. */
  locked: boolean;
}

export function Play({ signedIn, locked }: Props) {
  const [channel, setChannel] = useState("stable");
  const [state, setState] = useState<VersionsState | null>(null);
  const [installing, setInstalling] = useState<InstallProgress | null>(null);
  const [running, setRunning] = useState(false);
  const [lines, setLines] = useState<string[]>([]);
  const [stopped, setStopped] = useState<string | null>(null);
  const [logTail, setLogTail] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  // A late answer for another channel must not replace the one on screen.
  const latest = useRef(channel);

  const refresh = useCallback(async (name: string) => {
    latest.current = name;
    setState(null);
    try {
      const next = await versionsState(name);
      if (latest.current === name) setState(next);
    } catch (e) {
      if (latest.current === name) setError(String(e));
    }
  }, []);

  useEffect(() => {
    void refresh(channel);
  }, [channel, refresh]);

  const showLog = useCallback(async () => {
    try {
      setLogTail(await gameLogTail());
    } catch (e) {
      setError(String(e));
    }
  }, []);

  useEffect(() => {
    const unlisten = [
      onInstallProgress(setInstalling),
      onGameLine(({ stream, line }) =>
        setLines((old) => [...old, stream === "stderr" ? `! ${line}` : line].slice(-KEEP_LINES)),
      ),
      onGameExit((exit) => {
        setRunning(false);
        const message = describeExit(exit);
        setStopped(message);
        if (message) void showLog();
      }),
    ];
    return () => {
      for (const u of unlisten) void u.then((off) => off());
    };
  }, [showLog]);

  const button = playButton(state, running);

  async function press() {
    setError(null);
    if (button.action === "install") {
      setInstalling({ version: state?.version?.id ?? "", done_bytes: 0, total_bytes: 0 });
      try {
        await installChannel(channel);
      } catch (e) {
        setError(String(e));
      } finally {
        setInstalling(null);
      }
      await refresh(channel);
    } else if (button.action === "play") {
      setLines([]);
      setStopped(null);
      setLogTail(null);
      // Set before the call: the game can exit (and send game-exit) before the call returns.
      setRunning(true);
      try {
        await startGame(channel);
      } catch (e) {
        setRunning(false);
        setError(String(e));
      }
    }
  }

  return (
    <Paper>
      <Stack>
        <Group justify="space-between">
          <Title order={2} size="h4">
            Play
          </Title>
          <SegmentedControl
            value={channel}
            onChange={setChannel}
            data={CHANNELS}
            disabled={running || installing !== null}
          />
        </Group>

        <Text size="sm" c="dimmed">
          {summary(state)}
        </Text>
        {button.note && <Text size="sm">{button.note}</Text>}
        {!signedIn && (
          <Text size="sm">You are not signed in. Sign in above to play as your character; without it you can join guest worlds only.</Text>
        )}
        {state?.error && state.version && <Text size="sm" c="ember">{state.error}</Text>}
        {error && <Alert color="ember" title="Something went wrong">{error}</Alert>}
        {stopped && <Alert color="ember" title={stopped} />}

        <Group>
          <Button onClick={press} disabled={button.action === "none" || installing !== null || locked} loading={installing !== null}>
            {button.label}
          </Button>
          <Button variant="default" onClick={showLog}>
            Show vox.log
          </Button>
          {running && <Text size="sm">The game is running.</Text>}
        </Group>

        {installing && (
          <Progress value={percent(installing.done_bytes, installing.total_bytes)} aria-label="Install progress" />
        )}

        {lines.length > 0 && (
          <ScrollArea h={160} type="auto">
            <Code block>{lines.join("\n")}</Code>
          </ScrollArea>
        )}
        {logTail !== null && (
          <ScrollArea h={200} type="auto">
            <Code block>{logTail || "vox.log is empty or not there yet."}</Code>
          </ScrollArea>
        )}
      </Stack>
    </Paper>
  );
}

/** The state in a sentence: the version, whether it is here, and whether it matches the worlds. */
function summary(state: VersionsState | null): string {
  if (!state) return "Checking for the latest version…";
  if (!state.version) return "No version to show.";
  const here = state.current_installed ? "installed" : "not installed";
  const worlds =
    state.compatible === null
      ? "worlds' version unknown"
      : state.compatible
        ? "matches the worlds"
        : "does not match the worlds";
  return `${state.version.id}: ${here}, ${worlds}.`;
}
