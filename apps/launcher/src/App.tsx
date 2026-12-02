// The launcher's one window: the version and platform, the launcher's own update, and four tabs:
// Play (Play.tsx: installs and starts the game), Profiles (Profiles.tsx), Settings (Settings.tsx: the
// game's own files) and Packs (Packs.tsx).

import { Alert, Button, Container, Group, Paper, Stack, Tabs, Text, Title } from "@mantine/core";
import { useCallback, useEffect, useState } from "react";
import {
  checkUpdate,
  describeUpdate,
  installUpdate,
  launcherInfo,
  listPacks,
  listProfiles,
  selectProfile,
  type LauncherInfo,
  type PackInfo,
  type Profiles as Book,
  type UpdateInfo,
} from "./api";
import { Account, type AccountStatus } from "./Account";
import { Packs } from "./Packs";
import { Play } from "./Play";
import { Profiles } from "./Profiles";
import { Settings } from "./Settings";

export function App() {
  const [info, setInfo] = useState<LauncherInfo | null>(null);
  const [update, setUpdate] = useState<UpdateInfo | null>(null);
  const [checked, setChecked] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [account, setAccount] = useState<AccountStatus>({ signedIn: false, signingIn: false });
  const accountError = useCallback((message: string | null) => setError(message), []);
  const [book, setBook] = useState<Book | null>(null);
  const [packs, setPacks] = useState<PackInfo[]>([]);
  const [protocol, setProtocol] = useState<number | null>(null);
  const [running, setRunning] = useState(false);
  const [tab, setTab] = useState<string | null>("play");

  useEffect(() => {
    launcherInfo().then(setInfo).catch((e: unknown) => setError(String(e)));
    // Packs first: the profiles are checked against what is installed.
    listPacks()
      .then(setPacks)
      .then(() => listProfiles())
      .then(setBook)
      .catch((e: unknown) => setError(String(e)));
  }, []);

  const select = useCallback((id: string) => {
    selectProfile(id)
      .then(setBook)
      .catch((e: unknown) => setError(String(e)));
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

        <Tabs value={tab} onChange={setTab} keepMounted>
          <Tabs.List mb="md">
            <Tabs.Tab value="play">Play</Tabs.Tab>
            <Tabs.Tab value="profiles">Profiles</Tabs.Tab>
            <Tabs.Tab value="settings">Settings</Tabs.Tab>
            <Tabs.Tab value="packs">Packs</Tabs.Tab>
          </Tabs.List>
          {/* Kept mounted: the Play panel holds the game's output and the install's progress. */}
          <Tabs.Panel value="play">
            <Play
              signedIn={account.signedIn}
              locked={account.signingIn}
              book={book}
              packs={packs}
              onSelect={select}
              onProtocol={setProtocol}
              onRunning={setRunning}
            />
          </Tabs.Panel>
          <Tabs.Panel value="profiles">
            {book && <Profiles book={book} packs={packs} protocol={protocol} running={running} onBook={setBook} onError={setError} />}
          </Tabs.Panel>
          <Tabs.Panel value="settings">
            {book && <Settings book={book} active={tab === "settings"} running={running} onError={setError} />}
          </Tabs.Panel>
          <Tabs.Panel value="packs">
            <Packs packs={packs} protocol={protocol} running={running} onPacks={setPacks} onBook={setBook} onError={setError} />
          </Tabs.Panel>
        </Tabs>
      </Stack>
    </Container>
  );
}
