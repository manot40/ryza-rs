// Stamina as five apples, each drained from the top by its fill. The shapes and
// colors are the shipped `.assets/icons/stamina_apple_{filled,empty}.svg` art,
// drawn here so the row needs no files and looks the same on every platform.
import { Canvas, Path2D, type CanvasPaint, type CanvasRenderingContext2D } from 'nsh';

const APPLES = 5;
/** The SVGs' view box. */
const BOX = { x: -5.05, y: -9.08, width: 95.85, height: 108.16 };

const BODY =
  'M51.8764 12.2885C67.8762 8.2885 79.3762 6.2824 87.0649 16.1908C94.6248 25.9336 97.998 42.0949 90.6879 57.6898C83.3779 73.2845 78.8791 79.7844 71.3793 80.2846C67.0488 80.5733 63.3202 79.6329 59.7279 78.7269C57.0989 78.0639 54.5423 77.4195 51.8764 77.2885C49.2104 77.4195 46.6539 78.0639 44.0248 78.7269C40.4326 79.6329 36.7039 80.5733 32.3735 80.2846C24.8736 79.7844 20.3748 73.2845 13.0649 57.6898C5.75474 42.0949 9.12794 25.9336 16.6879 16.1908C24.3766 6.28243 35.8765 8.2885 51.8764 12.2885Z';
const SHINE = 'M13.5002 4.00095C9.50015 5.00095 4.50015 10.0009 4.00015 17.5009';
const STEM = 'M23.0013 27.5013C23.0013 20.5013 23.0013 10.0013 5.00127 5.00127';
const LEAF =
  'M11.335 9.94635C16.8553 4.61776 25.1783 3.21147 35.9688 5.66217L39.3311 6.42584L39.4688 9.87115C39.8027 18.2526 37.4356 24.9395 31.4775 29.2286C25.9266 33.2245 18.07 34.4922 9 34.4922H4.5V29.9922C4.5 22.7251 6.03144 15.0658 11.335 9.94635Z';

interface Shape {
  x: number;
  y: number;
  path: string;
  stroke: string;
  width: number;
  fill?: CanvasPaint;
}

function drawShape(cx: CanvasRenderingContext2D, shape: Shape): void {
  cx.save();
  cx.translate(shape.x, shape.y);
  const path = new Path2D(shape.path);
  if (shape.fill) {
    cx.fillStyle = shape.fill;
    cx.fill(path);
  }
  cx.strokeStyle = shape.stroke;
  cx.lineWidth = shape.width;
  cx.lineCap = 'round';
  cx.lineJoin = 'round';
  cx.stroke(path);
  cx.restore();
}

/** One apple in view-box coordinates. */
function drawApple(cx: CanvasRenderingContext2D, filled: boolean): void {
  let body: CanvasPaint = '#585858';
  let leaf: CanvasPaint = '#585858';
  if (filled) {
    body = cx.createLinearGradient(27.5014, -19.2115, 52.0014, 111.288);
    body.addColorStop(0.394231, '#A71212');
    body.addColorStop(1, '#FEDC37');
    leaf = cx.createLinearGradient(22, 8.99224, 22, 29.9922);
    leaf.addColorStop(0, '#1CB414');
    leaf.addColorStop(1, '#0C4E09');
  }
  drawShape(cx, { x: -9.004, y: 13.71, path: BODY, stroke: '#000000', width: 7, fill: body });
  if (filled) drawShape(cx, { x: 12.379, y: 31.504, path: SHINE, stroke: '#FFFFFF', width: 5.5 });
  drawShape(cx, { x: 18.376, y: -3.508, path: STEM, stroke: '#000000', width: 7 });
  drawShape(cx, { x: 32.874, y: -8.993, path: LEAF, stroke: '#000000', width: 6.5, fill: leaf });
}

/** Five fills in `0..1`; missing or non-finite ones (before Rust's state arrives) are empty. */
export function normalizeAppleFills(fills: readonly number[] | undefined): number[] {
  return Array.from({ length: APPLES }, (_, i) => {
    const fill = fills?.[i] ?? 0;
    return Number.isFinite(fill) ? Math.min(1, Math.max(0, fill)) : 0;
  });
}

/** The stamina apples, `size` points tall. Decorative: label the control or row around it. */
export function StaminaAppleRow(props: { fills: readonly number[]; size: number; testID?: string }) {
  const appleWidth = () => Math.round((props.size * BOX.width) / BOX.height);
  const step = () => appleWidth() + Math.max(1, Math.round(props.size * 0.12));
  return (
    <Canvas
      testID={props.testID}
      class="shrink-0"
      style={{
        width: step() * (APPLES - 1) + appleWidth(),
        height: props.size,
        pointerEvents: 'none',
      }}
      draw={(cx) => {
        const scale = props.size / BOX.height;
        normalizeAppleFills(props.fills).forEach((fill, i) => {
          cx.save();
          cx.translate(i * step(), 0);
          cx.scale(scale, scale);
          cx.translate(-BOX.x, -BOX.y);
          drawApple(cx, false);
          if (fill > 0) {
            cx.beginPath();
            cx.rect(BOX.x, BOX.y + BOX.height * (1 - fill), BOX.width, BOX.height * fill);
            cx.clip();
            drawApple(cx, true);
          }
          cx.restore();
        });
      }}
    />
  );
}
