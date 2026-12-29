'use strict';
// A camera is the world origin in CSS pixels and the scale after zooming.
const LayoutMath = (() => {
    function project([x, y, z], { x: ox, y: oy, s }) {
        return [ox + (x - y) * s, oy + ((x + y) / 2 - z) * s];
    }
    function unproject([u, v], z, { x, y, s }) {
        const half = (u - x) / (2 * s);
        const mid = (v - y) / s + z;
        return [mid + half, mid - half, z];
    }
    function zoomAt(camera, point, scale) {
        const f = scale / camera.s;
        camera.x = point[0] + (camera.x - point[0]) * f;
        camera.y = point[1] + (camera.y - point[1]) * f;
        camera.s = scale;
    }
    function snap(value, step) {
        return Number((step ? Math.round(value / step) * step : value).toFixed(4));
    }
    function move(at, start, end, camera, step, vertical) {
        if (vertical) return [at[0], at[1], snap(at[2] + (start[1] - end[1]) / camera.s, step)];
        const a = unproject(start, at[2], camera);
        const b = unproject(end, at[2], camera);
        return [snap(at[0] + b[0] - a[0], step), snap(at[1] + b[1] - a[1], step), at[2]];
    }
    function pick(items, point, camera) {
        // An orthographic ray has direction (1,1,1). Intersect it with
        // evaluated world boxes, even when a model uses a free-angle turn.
        const [x, y] = unproject(point, 0, camera);
        const hits = [];
        for (let i = 0; i < items.length; i++) {
            const { min, max } = items[i];
            const near = Math.max(min[0] - x, min[1] - y, min[2]);
            const far = Math.min(max[0] - x, max[1] - y, max[2]);
            if (near <= far + 1e-8) hits.push({ index: i, near, far });
        }
        // An enclosing room or transparent surround must not intercept
        // selection of every item inside it. Alt-click cycles all candidates.
        const front = hits.sort((a, b) => b.far - a.far || b.index - a.index);
        let back = Infinity;
        const outside = [], inside = [];
        for (let j = front.length - 1; j >= 0; j--) {
            const ray = front[j];
            if (ray.near < back - 1e-7 && back !== Infinity) outside.push(ray.index);
            else inside.push(ray.index);
            back = Math.min(back, ray.near);
        }
        return inside.reverse().concat(outside.reverse());
    }
    function corners(min, max) {
        const [x, y, z] = min, [u, v, w] = max;
        return [[x,y,z],[u,y,z],[u,v,z],[x,v,z],[x,y,w],[u,y,w],[u,v,w],[x,v,w]];
    }
    return { project, unproject, zoomAt, snap, move, pick, corners };
})();
if (typeof module !== 'undefined') module.exports = LayoutMath;
