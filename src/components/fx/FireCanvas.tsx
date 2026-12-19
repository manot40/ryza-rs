// Rising hearth embers over the whole screen (legacy `lib/fx/fire.svelte`,
// widened from one small flame to drifting embers). Pointer-transparent. The
// frame loop runs only while `fireActive()` is true and stops the moment it
// is not, so an inactive canvas costs nothing (`draw` reads `fireActive()`,
// so switching off redraws once, empty, by itself).
import { Canvas, cleanup, effect, signal, token } from "nsh";
import { activeOverlay } from "../../state/views";
import { fireActive } from "../../state/fx";

const EMBERS = 22;
const MAX_STEP_S = 0.05;

export function FireCanvas() {
  const active = () => fireActive() || activeOverlay()?.kind === "title";
  const frame = signal(0);
  let frames = 0;
  let elapsed = 0;
  let raf: number | undefined;
  let last = 0;

  const tick = (now: number) => {
    const dt = last === 0 ? 0 : Math.min(MAX_STEP_S, (now - last) / 1000);
    last = now;
    elapsed += dt;
    frame.set(++frames);
    raf = active() ? requestAnimationFrame(tick) : undefined;
    if (raf === undefined) last = 0;
  };

  effect(() => {
    if (active()) {
      if (raf === undefined) raf = requestAnimationFrame(tick);
    } else if (raf !== undefined) {
      cancelAnimationFrame(raf);
      raf = undefined;
      last = 0;
    }
  });
  cleanup(() => {
    if (raf !== undefined) cancelAnimationFrame(raf);
  });

  return (
    <Canvas
      testID="fx-fire"
      class="absolute inset-0"
      style={{ pointerEvents: "none" }}
      draw={(cx, size) => {
        frame();
        if (!active() || size.height <= 0 || size.width <= 0) return;
        const rise = size.height * 0.55;
        for (let i = 0; i < EMBERS; i++) {
          const lane = (i + 0.5) / EMBERS;
          const speed = 18 + (i % 5) * 7;
          const progress = ((elapsed * speed + i * 31) % rise) / rise;
          const flicker = Math.sin(elapsed * 8 + i * 1.7) * 0.5 + 0.5;
          const x =
            size.width * lane + Math.sin(elapsed * 1.6 + i) * (6 + (i % 4) * 4);
          const y = size.height - progress * rise;
          const radius = 2 + (i % 3) + flicker * 1.5;
          cx.globalAlpha = (1 - progress) * (0.35 + flicker * 0.4);
          cx.fillStyle = token(i % 2 === 0 ? "ember" : "gold");
          cx.beginPath();
          cx.ellipse(x, y, radius * 0.6, radius, 0, 0, Math.PI * 2);
          cx.fill();
        }
      }}
    />
  );
}
