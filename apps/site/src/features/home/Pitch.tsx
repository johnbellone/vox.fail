// What Vox is, in a few lines: the left half of the home page, and the offline page's (apps/edge).

import { Stack, Text } from "@mantine/core";
import { Wordmark } from "../../components/Wordmark";

export function Pitch() {
  return (
    <Stack gap="md">
      <Wordmark />
      <Text fz={{ base: "xl", sm: 26 }} fw={700} c="moon.9" lh={1.25}>
        One world of blocks, shared by everyone in it. What you build stays.
      </Text>
      <Text c="moon.6" fz="lg">
        Start in Limbo, rise to a station in orbit, then fall to the planet below. Build with friends, claim land,
        open portals to new worlds and lead raids into dungeons.
      </Text>
      <Text c="moon.5">Free to play, in your browser or on the desktop.</Text>
    </Stack>
  );
}
