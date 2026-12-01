// Signed in: who you are, the way into the Void, and the desktop app.

import { Anchor, Avatar, Button, CopyButton, Divider, Group, Stack, Text, Title } from "@mantine/core";
import { useEffect, useState } from "react";
import { api, findCast, messageOf, post } from "../../api/client";
import { useApi } from "../../api/hooks";
import type { Catalogue, Me, Token, Wallet, Worlds } from "../../api/types";
import { Devices } from "./Devices";
import { launchUrl } from "./launchUrl";
import { NameChange } from "./NameChange";
import { SITES } from "./SignIn";

export function SignedIn({ me, onSignOut, onChanged }: { me: Me; onSignOut: () => void; onChanged: () => void }) {
  const cat = useApi<Catalogue>("/api/catalogue");
  const worlds = useApi<Worlds>("/api/worlds");
  const [authority, setAuthority] = useState<number>();
  useEffect(() => {
    api<Wallet>("/api/wallet")
      .then((w) => setAuthority(w.balances[0]?.amount))
      .catch(() => {});
  }, []);
  const c = findCast(cat.data, me.character?.model);
  const offered = me.sign_in_with ?? [];
  const linked = me.linked ?? [];
  const downloads = worlds.data?.downloads ?? [];

  return (
    <Stack gap="lg">
      <Group gap="md" wrap="nowrap">
        <Avatar src={c ? `/assets/${c.portrait}` : undefined} size={72} radius="md" bg="moon.1" alt="" />
        <div>
          <Title order={2} fz="xl">
            {me.name}
          </Title>
          {c && <Text c="moon.5">as {c.name}</Text>}
        </div>
      </Group>

      <NameChange me={me} onChanged={onChanged} />

      <Stack gap="xs">
        <Button component="a" href="/play" size="lg">
          Enter the Void
        </Button>
        <Button component="a" href="/create" variant="default">
          Change your character
        </Button>
        <Button component="a" href="/edit" variant="default">
          Open the level editor
        </Button>
      </Stack>

      <Group justify="center" gap="xl">
        <Anchor href="/inventory">{authority !== undefined ? `${authority} authority, inventory` : "Inventory"}</Anchor>
        <Anchor href="/friends">Friends and raids</Anchor>
      </Group>

      <Divider />

      <Stack gap="xs">
        <Title order={3} fz="md">
          Play on your desktop
        </Title>
        <Text c="moon.5" fz="sm">
          {downloads.length
            ? "The desktop app looks better and runs faster. Download it, then copy your launch code and paste it after --token when you start it."
            : "Running the desktop app from source? Copy your launch code and start it with: vox-client --token <code>"}
        </Text>
        {downloads.length > 0 && (
          <Group gap="xs">
            {downloads.map((d) => (
              <Button key={d.url} component="a" href={d.url} variant="default" size="xs">
                Download for {d.label}
              </Button>
            ))}
          </Group>
        )}
        {/* keyed by name: after a rename, a code copied earlier carries the old name */}
        <LaunchCode key={me.name} />
      </Stack>

      <Divider />

      <Devices />

      <Group gap="md" justify="center" c="moon.5" fz="sm">
        {linked.length > 0 && <span>You sign in with {linked.map((s) => SITES[s] ?? s).join(" and ")}.</span>}
        {offered
          .filter((s) => !linked.includes(s))
          .map((s) => (
            <Anchor key={s} href={`/auth/${s}`} fz="sm">
              Link your {SITES[s] ?? s} account
            </Anchor>
          ))}
      </Group>

      <Button
        variant="subtle"
        color="moon"
        onClick={async () => {
          await post("/api/signout");
          onSignOut();
        }}
      >
        Sign out
      </Button>
    </Stack>
  );
}

/**
 * A launch code (a sign-in token for the desktop app). Copying it is the main way in: the app
 * takes it after --token. The app button is secondary, and only works where the installer has
 * registered the vox:// link.
 */
function LaunchCode() {
  const [code, setCode] = useState<string>();
  const [note, setNote] = useState<string>();
  // one code per visit: the first button to need it fetches it, the others reuse it
  const fetchCode = async () => {
    if (code) return code;
    const t = await post<Token>("/api/token");
    setCode(t.token);
    return t.token;
  };
  return (
    <Stack gap="xs">
      <Group gap="sm">
        {code ? (
          <CopyButton value={code}>
            {({ copied, copy }) => (
              <Button size="xs" onClick={copy}>
                {copied ? "Copied" : "Copy launch code"}
              </Button>
            )}
          </CopyButton>
        ) : (
          <Button
            size="xs"
            onClick={async () => {
              try {
                const token = await fetchCode();
                await navigator.clipboard.writeText(token);
                setNote("Copied.");
              } catch (err) {
                setNote(messageOf(err));
              }
            }}
          >
            Copy launch code
          </Button>
        )}
        <Button
          variant="default"
          size="xs"
          onClick={async () => {
            try {
              const url = launchUrl(await fetchCode());
              if (!url) {
                setNote("This code can't be opened in the app. Copy it and run vox-client --token <code>.");
                return;
              }
              setNote("If nothing happens, copy the code instead.");
              window.location.href = url;
            } catch (err) {
              setNote(messageOf(err));
            }
          }}
        >
          Open in the desktop app (if installed)
        </Button>
        {code && (
          <Text c="moon.5" fz="sm">
            It works for a day.
          </Text>
        )}
      </Group>
      <Text c="moon.5" fz="sm">
        The open button works only where the desktop app's installer has registered the vox:// link.
      </Text>
      {note && (
        <Text c="moon.5" fz="sm">
          {note}
        </Text>
      )}
    </Stack>
  );
}
