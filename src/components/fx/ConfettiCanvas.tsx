// A full-screen, pointer-transparent confetti burst (legacy
// `lib/fx/confetti.svelte`). A burst is requested with `triggerConfetti()`;
// the frame loop runs only while particles are alive, so an idle canvas costs
// nothing. Colors come from the theme tokens, never raw values.
import { Canvas, cleanup, effect, signal, token, untracked, type CanvasSize } from 'nsh';
import { burstIsFresh, confettiBursts } from '../../state/fx';

type Swatch = 'gold' | 'ember' | 'leaf' | 'accent' | 'foreground';
const SWATCHES: readonly Swatch[] = ['gold', 'ember', 'leaf', 'accent', 'foreground'];

interface Particle {
  x: number;
  y: number;
  vx: number;
  vy: number;
  rot: number;
  vr: number;
  w: number;
  h: number;
  life: number;
  color: Swatch;
}

const COUNT = 56;
const LIFE_S = 2.2;
const GRAVITY = 520;
const MAX_STEP_S = 0.05;

function spawn(size: CanvasSize): Particle[] {
  const particles: Particle[] = [];
  for (let i = 0; i < COUNT; i++) {
    const angle = (Math.PI * 2 * i) / COUNT + Math.random() * 0.4;
    particles.push({
      x: size.width / 2,
      y: size.height * 0.42,
      vx: Math.cos(angle) * (180 + Math.random() * 220),
      vy: Math.sin(angle) * (80 + Math.random() * 160) - 220,
      rot: Math.random() * 6,
      vr: (Math.random() - 0.5) * 10,
      w: 6 + Math.random() * 7,
      h: 10 + Math.random() * 10,
      life: LIFE_S,
      color: SWATCHES[i % SWATCHES.length] ?? 'gold',
    });
  }
  return particles;
}

/** Advances every particle by `dt` seconds and drops the finished ones in place. */
function step(particles: Particle[], dt: number): void {
  let kept = 0;
  for (const p of particles) {
    p.life -= dt;
    if (p.life <= 0) continue;
    p.vy += GRAVITY * dt;
    p.x += p.vx * dt;
    p.y += p.vy * dt;
    p.rot += p.vr * dt;
    particles[kept++] = p;
  }
  particles.length = kept;
}

export function ConfettiCanvas() {
  const particles: Particle[] = [];
  const frame = signal(0);
  let frames = 0;
  let size: CanvasSize = { width: 360, height: 640 };
  let raf: number | undefined;
  let last = 0;
  // A burst requested before this canvas mounted is history, not a new one,
  // unless it was just now: the canvas remounts on the topmost layer when the
  // quest-clear overlay opens in the same turn as its burst.
  let handled = untracked(confettiBursts) - (burstIsFresh() ? 1 : 0);

  const tick = (now: number) => {
    const dt = last === 0 ? 0 : Math.min(MAX_STEP_S, (now - last) / 1000);
    last = now;
    step(particles, dt);
    frame.set(++frames);
    if (particles.length > 0) {
      raf = requestAnimationFrame(tick);
    } else {
      raf = undefined;
      last = 0;
    }
  };

  effect(() => {
    const requested = confettiBursts();
    if (requested === handled) return;
    handled = requested;
    particles.splice(0, particles.length, ...spawn(size));
    if (raf === undefined) raf = requestAnimationFrame(tick);
  });
  cleanup(() => {
    if (raf !== undefined) cancelAnimationFrame(raf);
  });

  return (
    <Canvas
      testID="fx-confetti"
      class="absolute inset-0"
      style={{ pointerEvents: 'none' }}
      draw={(cx, canvasSize) => {
        frame();
        size = canvasSize;
        for (const p of particles) {
          cx.save();
          cx.translate(p.x, p.y);
          cx.rotate(p.rot);
          cx.globalAlpha = Math.max(0, p.life / LIFE_S);
          cx.fillStyle = token(p.color);
          cx.fillRect(-p.w / 2, -p.h / 2, p.w, p.h);
          cx.restore();
        }
      }}
    />
  );
}
