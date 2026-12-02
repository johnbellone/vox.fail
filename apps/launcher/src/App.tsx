// The launcher's one window: the version and platform, the launcher's own update, and the Play
// panel (Play.tsx) that installs and starts the game.

import { Alert, Button, Container, Group, Paper, Stack, Text, Title } from "@mantine/core";
import { useCallback, useEffect, useState } from "react";
import {
  checkUpdate,
  describeUpdate,
  installUpdate,
  launcherInfo,
  type LauncherInfo,
  type UpdateInfo,
} from "./api";
import { Account, type AccountStatus } from "./Account";
import { Play } from "./Play";

export function App() {
  const [info, setInfo] = useState<LauncherInfo | null>(null);
  const [update, setUpdate] = useState<UpdateInfo | null>(null);
  const [checked, setChecked] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [account, setAccount] = useState<AccountStatus>({ signedIn: false, signingIn: false });
  const accountError = useCallback((message: string | null) => setError(message), []);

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
        <Group justify="space-between" align="center">
          <Group align="baseline" gap="md">
            <Title order={1}>Vox</Title>
            {info && (
              <Text c="dimmed" size="sm">
                Launcher {info.version} · {info.platform}
              </Text>
            )}
          </Group>
          <Account onStatus={setAccount} onError={accountError} />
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

        <Play signedIn={account.signedIn} locked={account.signingIn} />
      </Stack>
    </Container>
  );
}
