import * as React from "react";

/** How long a new piece of a reply takes to fade in. Keep in step with `.fresh-text`. */
export const FADE_MS = 1000;

/** Text from `from` (a character offset in the reply as drawn) that arrived at `at`. */
export interface Arrival {
  readonly from: number;
  readonly at: number;
}

function textNodesOf(root: Node): Text[] {
  const walker = root.ownerDocument?.createTreeWalker(root, NodeFilter.SHOW_TEXT);
  const nodes: Text[] = [];
  for (let node = walker?.nextNode(); node; node = walker?.nextNode()) {
    nodes.push(node as Text);
  }
  return nodes;
}

/**
 * Wraps each still-fading piece of the text under `root` in a span. The reply's HTML is replaced
 * whenever it grows, so a piece that is part way through its fade is wrapped again with a
 * negative delay and carries on from where it was.
 */
export function markArrivals(root: HTMLElement, arrivals: readonly Arrival[], now: number): void {
  for (const span of root.querySelectorAll(".fresh-text")) {
    span.replaceWith(...span.childNodes);
  }
  root.normalize();
  const first = arrivals[0];
  if (!first) {
    return;
  }
  let offset = 0;
  for (const node of textNodesOf(root)) {
    const start = offset;
    offset += node.length;
    // Line breaks between blocks and table rows must not get a wrapper.
    if (offset <= first.from || node.data.trim() === "") {
      continue;
    }
    // Last piece first, so that splitting leaves the earlier offsets as they were.
    let end = node.length;
    for (let i = arrivals.length - 1; i >= 0 && end > 0; i -= 1) {
      const arrival = arrivals[i];
      if (!arrival) {
        continue;
      }
      const from = Math.max(0, arrival.from - start);
      if (from >= end) {
        continue;
      }
      const piece = node.splitText(from);
      if (end - from < piece.length) {
        piece.splitText(end - from);
      }
      const span = node.ownerDocument.createElement("span");
      span.className = "fresh-text";
      span.style.animationDelay = `${String(arrival.at - now)}ms`;
      piece.replaceWith(span);
      span.append(piece);
      end = from;
    }
  }
}

/** Fades in what is added to the reply drawn inside the returned ref, while `live`. */
export function useFreshText(live: boolean): React.RefObject<HTMLDivElement | null> {
  const ref = React.useRef<HTMLDivElement>(null);
  const seen = React.useRef(0);
  const arrivals = React.useRef<readonly Arrival[]>([]);
  React.useLayoutEffect(() => {
    const root = ref.current;
    if (!root || (!live && arrivals.current.length === 0)) {
      return;
    }
    const now = performance.now();
    const length = root.textContent.length;
    let next = arrivals.current.filter((a) => now - a.at < FADE_MS);
    if (length === 0 || (seen.current - length > 32 && length < seen.current * 0.5)) {
      // Reply cleared or replaced with much shorter content.
      next = [];
    } else if (length < seen.current) {
      // Closing markdown markers (e.g. **bold** or `code`) trims a few rendered characters;
      // clamp remaining fade spans instead of discarding active arrivals.
      next = next.filter((a) => a.from < length);
    } else if (live && length > seen.current) {
      next = [...next, { from: seen.current, at: now }];
    }
    seen.current = length;
    arrivals.current = next;
    if (next.length === 0 && root.querySelector(".fresh-text") === null) {
      return;
    }
    markArrivals(root, next, now);
  });
  return ref;
}
