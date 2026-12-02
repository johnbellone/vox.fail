// The account control in the header: Sign in, Signing in… with Cancel, or the name with Sign
// out. The sign-in itself (the browser, the keychain, the vox:// link) is in Rust; this only
// calls the commands in api.ts and listens for `signed-out`.

import { Button, Group, Text } from "@mantine/core";
import { useCallback, useEffect, useRef, useState } from "react";
import {
  accountName,
  accountState,
  accountView,
  cancelSignIn,
  onSignedOut,
  signIn,
  signOut,
  type AccountState,
} from "./api";

export interface AccountStatus {
  signedIn: boolean;
  signingIn: boolean;
}

interface Props {
  onStatus: (status: AccountStatus) => void;
  onError: (message: string | null) => void;
}

export function Account({ onStatus, onError }: Props) {
  const [state, setState] = useState<AccountState | null>(null);
  const [signingIn, setSigningIn] = useState(false);
  // Set by Cancel, so a cancelled sign-in is not shown as an error.
  const cancelled = useRef(false);
  // Set while Sign out runs, so the player's own sign-out is not announced as a surprise.
  const leaving = useRef(false);

  const refresh = useCallback(async () => {
    try {
      setState(await accountState());
    } catch (e) {
      onError(String(e));
    }
  }, [onError]);

  useEffect(() => {
    void refresh();
    const unlisten = onSignedOut(() => {
      setState({ signed_in: false, name: null });
      if (!leaving.current) onError("You were signed out. Sign in again to play with your character.");
    });
    return () => {
      void unlisten.then((off) => off());
    };
  }, [refresh, onError]);

  useEffect(() => {
    onStatus({ signedIn: state?.signed_in ?? false, signingIn });
  }, [state, signingIn, onStatus]);

  async function start() {
    cancelled.current = false;
    onError(null);
    setSigningIn(true);
    try {
      setState(await signIn());
    } catch (e) {
      if (!cancelled.current) onError(String(e));
    } finally {
      setSigningIn(false);
    }
  }

  async function cancel() {
    cancelled.current = true;
    try {
      await cancelSignIn();
    } catch (e) {
      onError(String(e));
    }
  }

  async function leave() {
    onError(null);
    leaving.current = true;
    try {
      await signOut();
    } catch (e) {
      onError(String(e));
    } finally {
      leaving.current = false;
    }
    await refresh();
  }

  const view = accountView(state, signingIn);
  return (
    <Group gap="sm">
      {view === "signed-out" && <Button onClick={start}>Sign in</Button>}
      {view === "signing-in" && (
        <>
          <Text size="sm">Signing in… finish in your browser.</Text>
          <Button variant="default" onClick={cancel}>
            Cancel
          </Button>
        </>
      )}
      {view === "signed-in" && state && (
        <>
          <Text size="sm">{accountName(state)}</Text>
          <Button variant="default" onClick={leave}>
            Sign out
          </Button>
        </>
      )}
    </Group>
  );
}
