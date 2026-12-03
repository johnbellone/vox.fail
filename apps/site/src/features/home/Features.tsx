// What you do in Vox, in four short cards: the home page's middle.

import { Container, Paper, SimpleGrid, Stack, Text, Title } from "@mantine/core";

const FEATURES: [string, string][] = [
  ["Build together", "Every block you place is there for everyone, and stays when you leave."],
  ["Earn authority", "Time spent building earns standing. Spend it to claim plots, open portals or found a currency."],
  ["Travel between worlds", "Walk through doorways from the orbital station to the yard, the islands and the Dark Sea."],
  ["Raid with friends", "Form a party of up to eight and take on dungeons, each a copy of its own."],
];

export function Features() {
  return (
    <Container size="lg" component="section" pb={{ base: "xl", sm: 80 }} aria-labelledby="features-title">
      <Title order={2} fz="xl" mb="lg" id="features-title" className="vox-visually-hidden">
        What you can do
      </Title>
      <SimpleGrid cols={{ base: 1, sm: 2, md: 4 }} spacing="lg">
        {FEATURES.map(([title, text]) => (
          <Paper key={title} shadow="xs" p="lg">
            <Stack gap={6}>
              <Title order={3} fz="md">
                {title}
              </Title>
              <Text c="moon.5" fz="sm">
                {text}
              </Text>
            </Stack>
          </Paper>
        ))}
      </SimpleGrid>
    </Container>
  );
}
