// The launcher's one window: the version and platform, and the launcher's own update. The Play
// panel is a placeholder until the game install is built.

import { Alert, Button, Container, Group, Paper, Stack, Text, Title } from "@mantine/core";
import { useEffect, useState } from "react";
import {
  checkUpdate,
  describeUpdate,
  installUpdate,
  launcherInfo,
  type LauncherInfo,
  type UpdateInfo,
} from "./api";

export function App() {
  const [info, setInfo] = useState<LauncherInfo | null>(null);
  const [update, setUpdate] = useState<UpdateInfo | null>(null);
  const [checked, setChecked] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    launcherInfo().then(setInfo).catch((e: unknown) => setError(String(e)));
  }, []);

  async function run(task: () => Promise<void>) {
    setBusy(true);
    setError(null);
    try {
      await task();
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  }

  const check = () =>
    run(async () => {
      setUpdate(await checkUpdate());
      setChecked(true);
    });

  // On success the launcher restarts, so this only returns on failure.
  const install = () => run(() => installUpdate());

  return (
    <Container size="sm" py="xl">
      <Stack gap="lg">
        <Group justify="space-between" align="baseline">
          <Title order={1}>Vox</Title>
          {info && (
            <Text c="dimmed" size="sm">
              Launcher {info.version} · {info.platform}
            </Text>
          )}
        </Group>

        {error && (
          <Alert color="ember" title="Something went wrong">
            {error}
          </Alert>
        )}

        <Paper>
          <Stack>
            <Title order={2} size="h4">
              Launcher updates
            </Title>
            <Group>
              <Button onClick={check} disabled={!info?.updates || busy} loading={busy}>
                Check for launcher updates
              </Button>
              {update && (
                <Button onClick={install} disabled={busy}>
                  Install {update.version}
                </Button>
              )}
            </Group>
            {info && !info.updates && (
              <Text size="sm" c="dimmed">
                updates are not set up in this build
              </Text>
            )}
            {checked && <Text size="sm">{describeUpdate(update)}</Text>}
          </Stack>
        </Paper>

        <Paper>
          <Stack>
            <Title order={2} size="h4">
              Play
            </Title>
            <Text size="sm" c="dimmed">
              Not set up yet.
            </Text>
          </Stack>
        </Paper>
      </Stack>
    </Container>
  );
}
