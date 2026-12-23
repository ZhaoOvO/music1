type Point = { x: number; y: number };
type Area = { position: Point; size: { width: number; height: number } };
export type Edge = "left" | "right" | "top" | "bottom";

// The desktop uses physical pixels, including negative coordinates on secondary screens.
export function miniBounds(area: Area, scale: number, point?: Point, force = false, queue = false) {
  const { x: left, y: top } = area.position;
  const px = (n: number) => Math.round(n * scale);
  const width = px(352), height = queue ? Math.min(px(312), area.size.height, 1024) : px(106);
  const right = left + Math.max(0, area.size.width - width);
  const bottom = top + Math.max(0, area.size.height - height);
  let x = Math.max(left, Math.min(point?.x ?? right - px(40), right));
  let y = Math.max(top, Math.min(point?.y ?? bottom - px(54), bottom));
  const distances = { left: x - left, right: right - x, top: y - top, bottom: bottom - y };
  const nearest = Math.min(distances.left, distances.right, distances.top, distances.bottom);
  let edge: Edge | null = null;
  if (force || nearest <= px(16)) {
    if (nearest === distances.left) { x = left; edge = "left"; }
    else if (nearest === distances.right) { x = right; edge = "right"; }
    else if (nearest === distances.top) { y = top; edge = "top"; }
    else { y = bottom; edge = "bottom"; }
  }
  const side = edge === "left" || edge === "right";
  const w = px(side ? 24 : 76), h = px(side ? 68 : 24);
  return { x, y, width, height, edge, tab: {
    x: x + (side ? (edge === "right" ? width - w : 0) : Math.round((width - w) / 2)),
    y: y + (side ? Math.round((height - h) / 2) : (edge === "bottom" ? height - h : 0)),
    width: w, height: h,
  } };
}
