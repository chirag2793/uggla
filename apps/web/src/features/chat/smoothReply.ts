import * as React from "react";
import { prefersReducedMotion } from "../../tokens/themes";

/**
 * A reply arrives in pieces of whatever size the model and the network make them: nothing for a
 * while, then a burst. Drawn as it comes, that looks like text landing in lumps. This hook
 * draws what has arrived a little at a time instead, at a pace that follows the reply, so the
 * text flows and a soft edge trails the cursor.
 */

/** The slowest pace, in characters per second, so a short reply never crawls. */
export const MIN_RATE = 70;
/**
 * The fastest. A very fast model sends a burst at once; drawn at this pace it still flows for
 * a second or two instead of snapping into place.
 */
export const MAX_RATE = 900;
/** Redraw at most this often. The reply's HTML is rebuilt each time. */
export const STEP_MS = 16;

/**
 * Characters per second to draw at when `backlog` characters have arrived but are not drawn.
 * The more that is waiting, the faster it drains, so the drawn text never falls far behind and
 * there is nothing to set: a quick model is followed quickly, a slow one slowly.
 */
export function drawRate(backlog: number): number {
  return Math.min(MAX_RATE, finishRate(backlog));
}

/**
 * The pace once nothing more will arrive: the same without a fastest, so the rest is drawn within
 * about two seconds however long it is. Text that goes on for ten looks as if the bot were still
 * writing, with no way to stop it.
 */
export function finishRate(backlog: number): number {
  return Math.max(MIN_RATE, 55 + backlog * 4);
}

/**
 * Where a piece of `count` characters drawn from `from` should end. It never splits a character
 * made of two code units, or a pair of markdown marks such as `**` (which would show as two
 * stray stars for one frame).
 */
export function cutPoint(text: string, from: number, count: number): number {
  let end = Math.min(text.length, from + Math.max(1, Math.floor(count)));
  if (end >= text.length) {
    return text.length;
  }
  const last = text.charCodeAt(end - 1);
  if (last >= 0xd800 && last <= 0xdbff) {
    end += 1;
  }
  const mark = text.charAt(end - 1);
  if ((mark === "*" || mark === "_" || mark === "`" || mark === "~") && text.charAt(end) === mark) {
    end += 1;
  }
  return Math.min(end, text.length);
}

/**
 * The part of `reply` to draw now. A reply that is already complete when its row first appears
 * (history), a run that was not seen being written, and a person who asked for less motion all
 * get the whole text at once. So does a reply that was stopped: nothing may move after that.
 */
export function useSmoothedReply(reply: string, smooth: boolean, complete = false): string {
  const [shown, setShown] = React.useState(reply.length);
  const latest = React.useRef(reply);
  const drawn = React.useRef(reply.length);
  const rate = React.useRef(drawRate);
  React.useLayoutEffect(() => {
    latest.current = reply;
    rate.current = complete ? finishRate : drawRate;
  });
  const wanted = smooth && !prefersReducedMotion();
  const total = reply.length;
  const visible = wanted ? Math.min(shown, total) : total;
  const drawing = wanted && visible < total;

  React.useEffect(() => {
    if (!drawing) {
      return;
    }
    let frame = 0;
    let last = performance.now();
    let owed = 0;
    const tick = (now: number): void => {
      const text = latest.current;
      const elapsed = now - last;
      if (elapsed >= STEP_MS) {
        last = now;
        const from = Math.min(drawn.current, text.length);
        owed += (rate.current(text.length - from) * Math.min(elapsed, 100)) / 1000;
        const count = Math.floor(owed);
        if (count >= 1) {
          owed -= count;
          drawn.current = cutPoint(text, from, count);
          setShown(drawn.current);
        }
        if (drawn.current >= text.length) {
          return;
        }
      }
      frame = requestAnimationFrame(tick);
    };
    frame = requestAnimationFrame(tick);
    return () => {
      cancelAnimationFrame(frame);
    };
  }, [drawing]);

  return visible === total ? reply : reply.slice(0, visible);
}
