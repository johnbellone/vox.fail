// The foot of the home page: where to find help, the code and the releases.

import { Anchor, Container, Divider, Group, Text } from "@mantine/core";
import { RELEASES } from "../features/home/Downloads";

const SOURCE = "https://github.com/johnbellone/vox.fail";

const LINKS: [string, string][] = [
  ["/help", "Help"],
  ["/help#getting-started", "Getting started"],
  ["/help#launcher", "The launcher"],
  ["/help#verify-downloads", "Checking a download"],
  [RELEASES, "Releases"],
  [SOURCE, "Source on GitHub"],
];

export function Footer() {
  return (
    <Container size="lg" component="footer" pb={72}>
      <Divider mb="md" color="moon.2" />
      <Group justify="space-between" gap="md" wrap="wrap">
        <Text c="moon.5" fz="sm">
          Vox, a shared world of blocks.
        </Text>
        <Group component="nav" aria-label="More" gap="lg">
          {LINKS.map(([href, label]) => (
            <Anchor key={href} href={href} c="moon.6" fz="sm">
              {label}
            </Anchor>
          ))}
        </Group>
      </Group>
    </Container>
  );
}
