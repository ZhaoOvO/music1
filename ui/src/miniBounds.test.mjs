import test from 'node:test';
import assert from 'node:assert/strict';
import { miniBounds } from './miniBounds.ts';

const area = { position: { x: -1920, y: 40 }, size: { width: 1920, height: 1040 } };

test('all four tabs sit on the work area edge, inside the restored window at fractional DPI', () => {
  for (const [edge, x, y] of [['left', -1900, 400], ['right', -300, 400], ['top', -900, 58], ['bottom', -900, 948]]) {
    const b = miniBounds(area, 1.25, { x, y });
    assert.equal(b.edge, edge);
    for (const r of [b, b.tab]) {
      assert.equal(({ left: r.x, right: r.x + r.width, top: r.y, bottom: r.y + r.height })[edge],
        ({ left: -1920, right: 0, top: 40, bottom: 1080 })[edge]);
      assert.ok(r.x >= b.x && r.y >= b.y && r.x + r.width <= b.x + b.width && r.y + r.height <= b.y + b.height);
    }
  }
});

test('free drag detaches, manual collapse uses the nearest edge and stale positions stay reachable', () => {
  const point = { x: -500, y: 380 };
  assert.equal(miniBounds(area, 1, point).edge, null);
  assert.equal(miniBounds(area, 1, point, true).edge, 'right');
  const restored = miniBounds(area, 1, { x: 9000, y: -1080 });
  assert.equal(restored.y, 40);
  assert.equal(restored.x + restored.width, 0);
  assert.equal(miniBounds(area, 1).edge, null);
});
