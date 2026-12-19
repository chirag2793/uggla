import * as React from "react";

/**
 * A slowly turning ring of points joined by faint lines, drawn on a canvas behind a centrepiece
 * (the bot's avatar, or the Uggla mark). The points lean away from the pointer, so the ring feels
 * alive when you move over it. Colours come from the theme's tokens. With reduced motion turned
 * on, one still frame is drawn. Purely decorative: hidden from assistive technology.
 */

interface Point {
  /** Angle on the ring, radians. */
  readonly angle: number;
  /** Distance from the ring's centre line, as a fraction of the radius (-1..1). */
  readonly offset: number;
  /** Own wobble speed and phase, so the ring never looks mechanical. */
  readonly speed: number;
  readonly phase: number;
  /** Every few points is drawn as a small accent triangle. */
  readonly accent: boolean;
  readonly size: number;
}

export interface ConstellationProps {
  /** Width and height in CSS pixels. */
  readonly size: number;
  readonly points?: number;
  /** Ring thickness as a fraction of the radius. */
  readonly thickness?: number;
  /** Turns per minute; negative turns the other way. */
  readonly spin?: number;
  readonly className?: string;
  readonly children?: React.ReactNode;
}

/** A small deterministic generator, so a ring looks the same on every render. */
function seeded(seed: number): () => number {
  let s = seed >>> 0;
  return () => {
    s = (s * 1664525 + 1013904223) >>> 0;
    return s / 4294967296;
  };
}

export function makePoints(count: number): Point[] {
  const rand = seeded(count * 7919);
  return Array.from({ length: count }, (_, i) => ({
    angle: (i / count) * Math.PI * 2 + (rand() - 0.5) * 0.18,
    offset: (rand() - 0.5) * 2,
    speed: 0.4 + rand() * 0.8,
    phase: rand() * Math.PI * 2,
    accent: i % 7 === 3,
    size: 0.8 + rand() * 1.4,
  }));
}

function reducedMotion(): boolean {
  return (
    typeof window !== "undefined" &&
    typeof window.matchMedia === "function" &&
    window.matchMedia("(prefers-reduced-motion: reduce)").matches
  );
}

function themeColour(el: Element, name: string, fallback: string): string {
  const value = getComputedStyle(el).getPropertyValue(name).trim();
  return value === "" ? fallback : value;
}

/**
 * A ring size that fits the window: at most `share` of its width, and no taller than the height
 * left after `reserve` pixels for what sits around it (title, message box, banners). Kept between
 * `min` and `max`, and updated when the window is resized.
 */
export function useFitSize(min: number, max: number, reserve = 480, share = 0.35): number {
  const measure = React.useCallback((): number => {
    if (typeof window === "undefined") {
      return min;
    }
    const fit = Math.min(window.innerWidth * share, window.innerHeight - reserve);
    return Math.round(Math.min(max, Math.max(min, fit)));
  }, [min, max, reserve, share]);
  const [size, setSize] = React.useState(measure);
  React.useEffect(() => {
    let frame = 0;
    const onResize = (): void => {
      cancelAnimationFrame(frame);
      frame = requestAnimationFrame(() => {
        setSize(measure());
      });
    };
    onResize();
    window.addEventListener("resize", onResize);
    return () => {
      cancelAnimationFrame(frame);
      window.removeEventListener("resize", onResize);
    };
  }, [measure]);
  return size;
}

export function Constellation({
  size,
  points = 90,
  thickness = 0.28,
  spin = 1.2,
  className,
  children,
}: ConstellationProps): React.ReactElement {
  const canvasRef = React.useRef<HTMLCanvasElement | null>(null);
  const pointer = React.useRef<{ x: number; y: number } | null>(null);
  const ring = React.useMemo(() => makePoints(points), [points]);

  React.useEffect(() => {
    const canvas = canvasRef.current;
    if (canvas === null) {
      return undefined;
    }
    let ctx: CanvasRenderingContext2D | null = null;
    try {
      ctx = canvas.getContext("2d");
    } catch {
      ctx = null;
    }
    if (ctx === null) {
      return undefined;
    }
    const dpr = Math.min(window.devicePixelRatio || 1, 2);
    canvas.width = Math.round(size * dpr);
    canvas.height = Math.round(size * dpr);
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);

    const centre = size / 2;
    const radius = size * 0.36;
    const band = radius * thickness;
    const link = size * 0.11;
    const still = reducedMotion();
    let frame = 0;
    const start = performance.now();
    let colours = { line: "gray", dot: "black", accent: "teal" };
    let drawn = 0;
    let onScreen = true;
    const canRun = (): boolean => !still && onScreen && document.visibilityState === "visible";

    const draw = (now: number): void => {
      const t = (now - start) / 1000;
      // Theme colours rarely change; read them about once a second, not every frame.
      if (drawn % 60 === 0) {
        colours = {
          line: themeColour(canvas, "--text-muted", "gray"),
          dot: themeColour(canvas, "--text-primary", "black"),
          accent: themeColour(canvas, "--accent-primary", "teal"),
        };
      }
      drawn += 1;
      const { line, dot, accent } = colours;
      const turn = (spin / 60) * Math.PI * 2 * t;

      const placed = ring.map((p) => {
        const wobble = still ? 0 : Math.sin(t * p.speed + p.phase) * 0.25;
        const r = radius + band * (p.offset + wobble) * 0.5;
        const a = p.angle + turn;
        let x = centre + Math.cos(a) * r;
        let y = centre + Math.sin(a) * r;
        // Lean away from the pointer.
        const at = pointer.current;
        if (at !== null) {
          const dx = x - at.x;
          const dy = y - at.y;
          const d = Math.hypot(dx, dy);
          const reach = size * 0.18;
          if (d < reach && d > 0.01) {
            const push = (1 - d / reach) * size * 0.04;
            x += (dx / d) * push;
            y += (dy / d) * push;
          }
        }
        return { x, y, p };
      });

      ctx.clearRect(0, 0, size, size);
      ctx.lineWidth = 0.6;
      ctx.strokeStyle = line;
      for (let i = 0; i < placed.length; i += 1) {
        const a = placed[i];
        if (a === undefined) continue;
        // Only neighbours along the ring can be close, so look a few ahead.
        for (let j = i + 1; j < Math.min(i + 9, placed.length + 8); j += 1) {
          const b = placed[j % placed.length];
          if (b === undefined) continue;
          const d = Math.hypot(a.x - b.x, a.y - b.y);
          if (d < link) {
            ctx.globalAlpha = (1 - d / link) * 0.55;
            ctx.beginPath();
            ctx.moveTo(a.x, a.y);
            ctx.lineTo(b.x, b.y);
            ctx.stroke();
          }
        }
      }

      for (const { x, y, p } of placed) {
        if (p.accent) {
          const s = p.size * 2.4;
          const a = p.phase + turn * 2;
          ctx.globalAlpha = 0.9;
          ctx.fillStyle = accent;
          ctx.beginPath();
          for (let k = 0; k < 3; k += 1) {
            const ang = a + (k * Math.PI * 2) / 3;
            const px = x + Math.cos(ang) * s;
            const py = y + Math.sin(ang) * s;
            if (k === 0) ctx.moveTo(px, py);
            else ctx.lineTo(px, py);
          }
          ctx.closePath();
          ctx.fill();
        } else {
          ctx.globalAlpha = 0.75;
          ctx.fillStyle = dot;
          ctx.beginPath();
          ctx.arc(x, y, p.size, 0, Math.PI * 2);
          ctx.fill();
        }
      }
      ctx.globalAlpha = 1;

      if (canRun()) {
        frame = requestAnimationFrame(draw);
      }
    };

    // A hidden tab stops drawing; coming back picks up where it was.
    const resume = (): void => {
      cancelAnimationFrame(frame);
      if (canRun()) {
        frame = requestAnimationFrame(draw);
      }
    };
    document.addEventListener("visibilitychange", resume);
    // The chat view stays mounted behind the other pages, and a canvas that is not on screen
    // (display: none) has nobody watching it, so it stops drawing until it is shown again.
    let observer: IntersectionObserver | null = null;
    if (typeof IntersectionObserver !== "undefined") {
      observer = new IntersectionObserver((entries) => {
        const last = entries[entries.length - 1];
        if (last !== undefined) {
          onScreen = last.isIntersecting;
          resume();
        }
      });
      observer.observe(canvas);
    }
    frame = requestAnimationFrame(draw);
    return () => {
      cancelAnimationFrame(frame);
      document.removeEventListener("visibilitychange", resume);
      observer?.disconnect();
    };
  }, [ring, size, spin, thickness]);

  return (
    <div
      className={`constellation${className ? ` ${className}` : ""}`}
      style={{ width: size, height: size }}
      onPointerMove={(event) => {
        const box = event.currentTarget.getBoundingClientRect();
        pointer.current = { x: event.clientX - box.left, y: event.clientY - box.top };
      }}
      onPointerLeave={() => {
        pointer.current = null;
      }}
    >
      <canvas
        ref={canvasRef}
        className="constellation__canvas"
        style={{ width: size, height: size }}
        aria-hidden="true"
      />
      {children !== undefined ? <div className="constellation__centre">{children}</div> : null}
    </div>
  );
}
