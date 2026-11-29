// The closed alpha's banner across the top of every page (wording and switch in report/alpha.ts).
// On the pages that are mostly a game canvas it floats as a slim strip at the top centre instead
// of pushing the page down, so it sits clear of the in-game hotbar and menus.

import { Anchor, CloseButton, Group, Text } from "@mantine/core";
import { useState } from "react";
import { ALPHA, bannerShown, dismissBanner } from "../report/alpha";

export function AlphaBanner({ overlay = false, onReport }: { overlay?: boolean; onReport?: () => void }) {
  const [shown, setShown] = useState(() => bannerShown());
  if (!shown) return null;
  const close = () => {
    dismissBanner();
    setShown(false);
  };
  return (
    <Group
      component="aside"
      role="note"
      aria-label={ALPHA.label}
      className={overlay ? "vox-alpha vox-alpha-overlay" : "vox-alpha"}
      gap="xs"
      justify="center"
      wrap="nowrap"
    >
      <Text span fz="xs" fw={700} tt="uppercase" style={{ letterSpacing: "0.06em", whiteSpace: "nowrap" }}>
        {ALPHA.label}
      </Text>
      <Text span fz="sm">
        {ALPHA.text}
        {onReport && (
          <>
            {" "}
            <Anchor component="button" type="button" fz="sm" c="inherit" fw={700} onClick={onReport}>
              Report a problem or suggest something
            </Anchor>
          </>
        )}
      </Text>
      <CloseButton size="sm" variant="transparent" c="inherit" aria-label="Hide this notice for now" onClick={close} />
    </Group>
  );
}
