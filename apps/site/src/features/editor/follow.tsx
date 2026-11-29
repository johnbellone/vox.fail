// The shared pieces of an advanced form that sends one edit: following the edit it sent (its
// sending, refusal and done), taking the seq the world now has after its own Apply, following an
// entity that changes underneath a form (useFollowEntity, MovedNotice), and the notice for a refusal. The portal inspector, the spawn and objective forms and the settings form all use
// them, so each adopts the row's new seq after its own edit and never after someone else's.

import { Alert, Button, Stack, Text } from "@mantine/core";
import { useEffect, useRef, useState } from "react";
import type { Command } from "../../game/editor";
import { type Edits, followState, refusalLine, retryCommand, sameValue } from "./state";

export type Submit = (make: (ref: number) => Command) => number;

/** One panel's edit, followed by its ref: the open edit, its refusal, and whether it is sending.
 *  A done edit lets go (the panel is free again); a refusal stays with its text. */
export function useEditFollow(edits: Edits, submit: Submit, forget: (ref: number) => void) {
  const [pending, setPending] = useState<number>();
  const [problem, setProblem] = useState<string>();
  // counts the edits this panel saw go through (the client's `done`), so the panel can take the
  // seq the world now has (see useAdoptSaved)
  const [doneTick, setDoneTick] = useState(0);
  useEffect(() => {
    if (pending !== undefined && !edits.has(pending)) {
      setPending(undefined);
      setDoneTick((t) => t + 1);
    }
  }, [edits, pending]);

  const start = (make: (ref: number) => Command) => {
    if (pending !== undefined) forget(pending);
    setProblem(undefined);
    setPending(submit(make));
  };
  // lets go of the open edit and any problem, after a reload or before a new form
  const clear = () => {
    if (pending !== undefined) forget(pending);
    setPending(undefined);
    setProblem(undefined);
  };
  const mine = pending === undefined ? undefined : edits.get(pending);
  return { pending, problem, setProblem, busy: mine?.status === "sent", doneTick, start, clear };
}

/** After this panel's own edit goes through, the form expects the seq the row now has, so a second
 *  Apply is not refused as Changed. Waits for the row to show a seq other than the one the form
 *  holds (the `done` may arrive before the row does), then calls `adopt` with the row. A change by
 *  someone else, with no edit of ours settled, is not taken. */
export function useAdoptSaved<R extends { seq: number }>(
  row: R | undefined,
  seq: number,
  doneTick: number,
  adopt: (row: R) => void,
) {
  const seenDone = useRef(0);
  const waiting = useRef(false);
  useEffect(() => {
    if (doneTick > seenDone.current) {
      seenDone.current = doneTick;
      waiting.current = true;
    }
    if (!waiting.current || !row || row.seq === seq) return;
    waiting.current = false;
    adopt(row);
  }, [row, seq, doneTick]);
}

/** A form that follows the entity it edits (the portal, prop and node inspectors). The entity can
 *  change underneath the form: a drag with the handles sends its own Set and the page gets no
 *  `done` for it. A form with no edits of its own takes the new value and seq (`followState`); a
 *  form with edits keeps them and `moved` is set, so the panel offers a Reload. The form's own
 *  Apply coming back takes only the seq, as useAdoptSaved does. `noteSent` records what an Apply
 *  sent; `synced` is called after a reload, when the form again holds the entity's value. */
export function useFollowEntity<F, T>({
  seq,
  value,
  toForm,
  form,
  setForm,
  expectSeq,
  setExpectSeq,
  doneTick,
}: {
  seq: number;
  value: T;
  toForm: (v: T) => F;
  form: F;
  setForm: (f: F) => void;
  expectSeq: number;
  setExpectSeq: (n: number) => void;
  /** the panel's count of its own edits that went through (useEditFollow) */
  doneTick: number;
}) {
  const [moved, setMoved] = useState(false);
  // the form of the value the form was last in step with (the reference for "has edits")
  const base = useRef<F | undefined>(undefined);
  if (base.current === undefined) base.current = toForm(value);
  // the Apply in flight: its form and value, and whether its `done` has come. The server's `done`
  // and the entity's new value can arrive in either order, so either one marks the change as ours.
  const sent = useRef<{ form: F; value: T; done: boolean } | null>(null);
  const seenDone = useRef(doneTick);
  useEffect(() => {
    if (doneTick !== seenDone.current) {
      seenDone.current = doneTick;
      if (sent.current) sent.current.done = true;
    }
    const own = sent.current !== null && (sent.current.done || sameValue(sent.current.value, value, true));
    const r = followState({ form, base: base.current as F, fresh: toForm(value), seq, expectSeq, own });
    if (r.action === "keep") return;
    if (r.action === "conflict") {
      setMoved(true);
      return;
    }
    if (r.form !== undefined) {
      setForm(r.form);
      base.current = r.form;
    } else if (sent.current) {
      base.current = sent.current.form;
    }
    sent.current = null;
    setExpectSeq(r.expect);
    setMoved(false);
  }, [seq, value, doneTick]);
  return {
    moved,
    noteSent: (f: F, v: T) => {
      sent.current = { form: f, value: v, done: false };
    },
    synced: (f: F) => {
      base.current = f;
      sent.current = null;
      setMoved(false);
    },
  };
}

/** The notice for a form whose entity changed under its edits: the form keeps its edits, and a
 *  Reload takes the entity's values. */
export function MovedNotice({ moved, reload }: { moved: boolean; reload: () => void }) {
  if (!moved) return null;
  return (
    <Alert color="ember" role="alert">
      <Stack gap="xs">
        <Text fz="sm">This changed underneath (someone moved it). Reload to take its new values</Text>
        <Button size="xs" variant="default" onClick={reload} w="fit-content">
          Reload
        </Button>
      </Stack>
    </Alert>
  );
}

/** The refusal of a panel's open edit: its line, a Reload after a Changed refusal, and a retry
 *  after one the client calls Unavailable (the same ref, so nothing is charged twice). */
export function EditNotice({
  edits,
  pending,
  retry,
  reload,
}: {
  edits: Edits;
  pending: number | undefined;
  retry: (ref: number) => void;
  reload: () => void;
}) {
  const mine = pending === undefined ? undefined : edits.get(pending);
  if (pending === undefined || mine?.status !== "refused") return null;
  return (
    <Alert color="ember" role="alert">
      <Stack gap="xs">
        <Text fz="sm">{refusalLine(mine)}</Text>
        {mine.why === "Changed" ? (
          <Button size="xs" variant="default" onClick={reload} w="fit-content">
            Reload
          </Button>
        ) : (
          retryCommand(edits, pending) !== undefined && (
            <Button size="xs" variant="default" onClick={() => retry(pending)} w="fit-content">
              Try again
            </Button>
          )
        )}
      </Stack>
    </Alert>
  );
}
