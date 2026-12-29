'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const { project, unproject, zoomAt, move, snap, pick } = require('../media/layout_math');
const camera = { x: 118.75, y: -7.5, s: 14.5 };

test('projection and dragging invert the 2:1 ISO camera at any height', () => {
    for (const point of [[0, 0, 0], [-9, 3.25, 16], [11.5, -8, -2.25]]) {
        const pixel = project(point, camera);
        assert.deepEqual(unproject(pixel, point[2], camera), point);
        const target = [point[0] + 4, point[1] - .5, point[2]];
        assert.deepEqual(move(point, pixel, project(target, camera), camera, 0, false), target);
    }
});

test('zoom keeps the cursor over the same world location', () => {
    const cam = { ...camera };
    const position = [3.5, 6, 9.5];
    const cursor = project(position, cam);
    zoomAt(cam, cursor, 31.25);
    assert.deepEqual(project(position, cam), cursor);
});

test('height drag ignores horizontal motion and planar drag leaves Z unchanged', () => {
    const at = [1.12, 3.68, -.75];
    assert.deepEqual(move(at, [5, 23], [500, 7], camera, .25, true), [1.12, 3.68, .25]);
    assert.deepEqual(move(at, [5, 23], [5, 9], camera, .5, false), [0, 2.5, -.75]);
    assert.equal(snap(-.27, .1), -.3);
    assert.equal(snap(.12715, 0), .1272);
});

test('pick prioritizes furniture inside a room and cycles to overlapping items', () => {
    const room = { min: [0,0,0], max: [10,10,10] };
    const chair = { min: [1,1,1], max: [3,3,3] };
    const plant = { min: [4,4,4], max: [5,5,5] };
    const items = [room, chair, plant];
    const ray = project([2,2,2], camera);
    assert.deepEqual(pick(items, ray, camera), [2,1,0]);
    assert.deepEqual(pick([...items,plant], ray, camera), [3,2,1,0]);
    assert.deepEqual(pick(items, project([0,24,0], camera), camera), []);
});
