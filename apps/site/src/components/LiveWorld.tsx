// The front page's hero: a live world as it is right now, watched from a camera drifting round
// where people arrive. The still backdrop shows first and stays when the live view can't
// run (no WebGPU, reduced motion, a phone, data saver) or the world can't be reached.
//
// The live view wakes the servers and keeps them awake while it runs (a watcher's socket counts
// as use: vox-edge's container.ts). So it doesn't start on the page view: a visitor asks for it
// with "Watch live", and it doesn't start while the tab is hidden. The client can't be stopped
// once it runs (no stop export yet), so it stays until the page is left.

import { Button } from "@mantine/core";
import { useEffect, useRef, useState } from "react";
import { worldUrl } from "../api/client";
import type { WorldEntry, Worlds } from "../api/types";
import { canShowLive, loadClient } from "../game/wasm";

/**
 * The world the live view would watch: the first one the directory lists that isn't Limbo.
 * Limbo is the empty white place before you spawn, with nothing to watch, so it is watched
 * only when it is the one world listed.
 */
export function watchTarget(list: Worlds | undefined): WorldEntry | undefined {
  const worlds = list?.worlds ?? [];
  return worlds.find((w) => w.id !== "limbo") ?? worlds[0];
}

/**
 * Whether the live view should start now. The directory's list doesn't say who is in a world
 * (WorldEntry has no player count), so only a click asks for it, and only in a tab that's showing.
 */
export function shouldWatch(list: Worlds | undefined, asked: boolean, hidden: boolean): boolean {
  return asked && !hidden && watchTarget(list) !== undefined;
}

export function LiveWorld({ worlds }: { worlds?: Worlds }) {
  const [live, setLive] = useState(false);
  const [capable, setCapable] = useState(false);
  const [asked, setAsked] = useState(false);
  const [visible, setVisible] = useState(() => typeof document === "undefined" || document.visibilityState !== "hidden");
  const started = useRef(false);
  const mounted = useRef(false);

  useEffect(() => {
    mounted.current = true;
    window.vox_ready = () => mounted.current && setLive(true);
    window.vox_status = () => {};
    window.vox_error = (text) => console.warn("live view:", text);
    void canShowLive().then((ok) => mounted.current && setCapable(ok));
    const onVisibility = () => setVisible(document.visibilityState !== "hidden");
    document.addEventListener("visibilitychange", onVisibility);
    return () => {
      mounted.current = false;
      document.removeEventListener("visibilitychange", onVisibility);
    };
  }, []);

  const watch = capable && shouldWatch(worlds, asked, !visible);
  useEffect(() => {
    const world = watchTarget(worlds);
    if (!watch || !world || started.current) return;
    started.current = true;
    loadClient()
      .then((start) => {
        if (!mounted.current) return;
        // hidden while the client loaded: don't start it; the next time the tab shows, this runs again
        if (document.visibilityState === "hidden") {
          started.current = false;
          return;
        }
        start({ canvas: "#live", url: worldUrl(world.url), watch: true });
      })
      .catch((err) => {
        started.current = false;
        console.warn("no live view:", err);
      });
  }, [watch, worlds]);

  const offer = capable && !asked && watchTarget(worlds) !== undefined;

  return (
    <>
      <div className={`vox-live${live ? " on" : ""}`} aria-hidden="true">
        <canvas id="live" tabIndex={-1} />
        <div className="veil" />
      </div>
      {offer && (
        <Button
          variant="subtle"
          size="xs"
          onClick={() => setAsked(true)}
          style={{ position: "fixed", right: 16, bottom: 16, zIndex: 1 }}
        >
          Watch live
        </Button>
      )}
    </>
  );
}
