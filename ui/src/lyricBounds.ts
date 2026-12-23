type Point = { x: number; y: number };
type Area = { position: Point; size: { width: number; height: number } };

export const widths = [640, 820, 1040, 1280];
export const heights = [520, 640, 760, 920, 1120];

export function lyricBounds(area: Area, scale: number, vertical: boolean, length: number, saved?: Point) {
  const { position, size } = area;
  const px = (value: number) => Math.round(value * scale);
  const width = Math.min(size.width, px(vertical ? 212 : length));
  const height = Math.min(size.height, px(vertical ? length : 180));
  const left = size.width - width;
  const top = size.height - height;
  return {
    x: position.x + Math.max(0, Math.min(left, saved ? saved.x - position.x : vertical ? left - px(12) : Math.round(left / 2))),
    y: position.y + Math.max(0, Math.min(top, saved ? saved.y - position.y : vertical ? Math.round(top / 2) : top - px(32))),
    width, height,
  };
}
