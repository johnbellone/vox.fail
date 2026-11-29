// The desktop app for people who aren't signed in yet: the downloads the directory lists
// (`--download`; on vox.fail, the release's own builds), under the home page's door. Signed-in
// players get the same buttons beside their launch code (SignedIn).

import { Anchor, Button, Container, Group, Paper, Stack, Text, Title } from "@mantine/core";
import type { Download } from "../../api/types";

/** Every release, with its checksums and the versions before it. */
export const RELEASES = "https://github.com/johnbellone/vox.fail/releases";

export function Downloads({ downloads }: { downloads: Download[] }) {
  if (downloads.length === 0) return null;
  return (
    <Container size="lg" component="section" pb={{ base: "xl", sm: 80 }} aria-labelledby="downloads-title">
      <Paper shadow="sm">
        <Stack gap="xs">
          <Title order={2} fz="lg" id="downloads-title">
            Play on your desktop
          </Title>
          <Text c="moon.5" fz="sm">
            The desktop app looks better and runs faster. Download it, sign in here, then paste your launch code into
            it.
          </Text>
          <Group gap="xs">
            {downloads.map((d) => (
              <Button key={d.url} component="a" href={d.url} variant="default">
                Download for {d.label}
              </Button>
            ))}
          </Group>
          <Anchor href={RELEASES} fz="sm" c="moon.5">
            Checksums and earlier versions
          </Anchor>
        </Stack>
      </Paper>
    </Container>
  );
}
