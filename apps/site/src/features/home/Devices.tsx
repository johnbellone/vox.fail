// The desktop launchers signed in to this account, with a way to remove one.

import { Alert, Group, Loader, Stack, Text, Title } from "@mantine/core";
import { useState } from "react";
import { messageOf, post, when } from "../../api/client";
import { useApi } from "../../api/hooks";
import { ConfirmButton } from "../../components/ConfirmButton";
import { Problem } from "../../components/Problem";

/** One launcher, as /api/launcher/devices lists it (bins/vox-directory/src/launcher.rs). */
interface Device {
  id: number;
  name: string;
  /** Unix seconds: when it was signed in. */
  created: number;
  /** Unix seconds: when it last started the game. */
  used: number;
}

export function Devices() {
  const devices = useApi<Device[]>("/api/launcher/devices");
  const [error, setError] = useState<string>();

  if (devices.loading && !devices.data) return <Loader size="sm" />;
  if (devices.error) return <Problem error={devices.error} />;
  const list = devices.data ?? [];

  return (
    <Stack gap="xs">
      <Title order={3} fz="md">
        Your launchers
      </Title>
      {list.length === 0 && (
        <Text c="moon.5" fz="sm">
          No desktop launcher is signed in. Sign one in from the launcher and it appears here.
        </Text>
      )}
      {list.map((d) => (
        <Group key={d.id} justify="space-between" wrap="nowrap" gap="sm">
          <div>
            <Text fz="sm">{d.name}</Text>
            <Text c="moon.5" fz="xs">
              Signed in {when(d.created)}, last used {when(d.used)}
            </Text>
          </div>
          <ConfirmButton
            size="xs"
            confirm="Remove it?"
            onConfirm={async () => {
              setError(undefined);
              try {
                await post("/api/launcher/revoke", { id: d.id });
                await devices.reload();
              } catch (err) {
                setError(messageOf(err));
              }
            }}
          >
            Remove
          </ConfirmButton>
        </Group>
      ))}
      {error && (
        <Alert color="ember" role="alert">
          {error}
        </Alert>
      )}
    </Stack>
  );
}
