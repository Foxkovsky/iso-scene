'use strict';
// Drawing and camera use the same world coordinates as scene_backend_iso.
function createStage(canvas) {
    const { project, unproject, zoomAt, corners } = LayoutMath;
    const ctx = canvas.getContext('2d');
    const camera = { x: 0, y: 0, s: 16 };
    const screen = p => project(p, camera);
    let width = 0, height = 0, ratio = 1, auto = true, frame = 0;
    let scene, image, imageSize, ghost, step = 1, grid = true, selected, hover, box, handle;
    const green = '#66e8c5', blue = '#89bdff', orange = '#f6bc73';

    function fit() {
        auto = true;
        if (!scene || !width || !height) return;
        const w = image ? image.width : 20 * scene.scale;
        const h = image ? image.height : 12 * scene.scale;
        const zoom = Math.max(.001, Math.min(Math.max(48,width-42)/w, Math.max(48,height-126)/h, 6));
        camera.s = scene.scale * zoom;
        camera.x = width/2 + (image ? (scene.origin[0] - w/2) * zoom : 0);
        camera.y = height/2 + (image ? (scene.origin[1] - h/2) * zoom : 0);
        invalidate();
    }
    function resize() {
        const rect = canvas.getBoundingClientRect();
        ratio = Math.min(3, window.devicePixelRatio || 1);
        canvas.width = Math.round(ratio * rect.width);
        canvas.height = Math.round(ratio * rect.height);
        camera.x += (rect.width - width) / 2;
        camera.y += (rect.height - height) / 2;
        width = rect.width;
        height = rect.height;
        if (auto) fit();
        invalidate();
    }
    const observer = new ResizeObserver(resize);
    observer.observe(canvas);
    function zoom(factor, point = [width/2,height/2]) {
        if (!scene) return;
        auto = false;
        zoomAt(camera, point, Math.min(32*scene.scale, Math.max(.001*scene.scale, camera.s*factor)));
        invalidate();
    }
    function pan(dx,dy) {
        auto = false;
        camera.x += dx;
        camera.y += dy;
        invalidate();
    }
    function center(item) {
        const [u,v] = screen(item.min.map((a,i) => (a + item.max[i])/2));
        pan(width/2-u, height/2-v);
    }
    function line(a,b) { ctx.moveTo(...a); ctx.lineTo(...b); }
    function plane() {
        const { s } = camera;
        let space = step || 1;
        while (space*s < 17) space *= 2;
        const center = unproject([width/2,height/2], 0, camera);
        const extent = Math.ceil((height + width) / (s*space));
        for (let major = 0; major < 2; major++) {
            ctx.beginPath();
            for (let axis = 0; axis < 2; axis++) {
                const mid = Math.floor(center[axis]/space), far = extent * space;
                const across = center[1-axis];
                for (let i = mid-extent; i <= mid+extent; i++) {
                    if (Number(i%4===0) !== major) continue;
                    const x = i * space;
                    const point = delta => screen(axis ? [across+delta,x,0] : [x,across+delta,0]);
                    line(point(-far), point(far));
                }
            }
            ctx.strokeStyle = major ? '#94b0cf28' : '#94b0cf13';
            ctx.lineWidth = 1;
            ctx.stroke();
        }
    }
    function polygon(points) {
        ctx.beginPath();
        for (const p of points) ctx.lineTo(...p);
        ctx.closePath();
    }
    function circle(x,y,r,fill) {
        ctx.beginPath();
        ctx.arc(x,y,r,0,Math.PI*2);
        ctx.fillStyle = fill;
        ctx.fill();
    }
    function highlight(item, color, active, moving) {
        const p = corners(item.min, item.max).map(screen);
        const [a,b,c,d,e,f,g,h] = p;
        ctx.save();
        ctx.strokeStyle = color;
        ctx.lineWidth = active ? 1.65 : 1;
        ctx.lineJoin = 'round';
        if (!active) ctx.globalAlpha = .67;
        ctx.setLineDash([4,4]);
        ctx.beginPath(); line(a,e); line(a,b); line(a,d); ctx.stroke();
        ctx.setLineDash([]);
        polygon([a,b,c,d]);
        ctx.fillStyle = color + (active ? '38' : '12');
        ctx.fill();
        ctx.beginPath();
        for (const [v,u] of [[b,c],[c,d],[b,f],[d,h],[c,g],[e,f],[f,g],[g,h],[h,e]]) line(v,u);
        ctx.stroke();
        if (active) {
            for (const [x,y] of [b,c,d,e,f,g,h]) circle(x,y,2.4,color);
            const [px,py] = screen(item.at);
            circle(px,py,4.5,'#10232b'); circle(px,py,3,color);
            if (item.editable && !moving) {
                const x = (e[0]+g[0])/2, y = Math.min(e[1],g[1]);
                handle = [x, y-28];
                ctx.beginPath(); line([x,y],handle); ctx.strokeStyle = blue; ctx.stroke();
                circle(...handle,10,'#101d2e'); circle(...handle,8.5,blue);
                ctx.font = 'bold 11px sans-serif'; ctx.textAlign = 'center'; ctx.fillStyle = '#12233b';
                ctx.fillText('Z',x,y-24);
            }
        }
        ctx.restore();
    }
    function compass() {
        if (width < 265 || height < 215) return;
        ctx.save();
        ctx.translate(39,height-32);
        ctx.lineWidth = 1.6;
        ctx.font = 'bold 10px sans-serif';
        ctx.textAlign = 'center';
        for (const [x,y,color,label] of [[20,10,'#fa9a86','X'],[-20,10,'#9ed79b','Y'],[0,-21,blue,'Z']]) {
            ctx.strokeStyle = color;
            ctx.fillStyle = color;
            ctx.beginPath(); line([0,0],[x,y]); ctx.stroke();
            ctx.fillText(label,x*1.35, y*1.35+3);
        }
        circle(0,0,2.4,'#c7d6e0');
        ctx.restore();
    }
    function draw() {
        frame = 0;
        if (!scene) return;
        ctx.setTransform(ratio,0,0,ratio,0,0);
        ctx.clearRect(0,0,width,height);
        if (grid) plane();
        const pic = ghost || { image, origin:scene.origin, displayWidth:imageSize?.w, displayHeight:imageSize?.h, draft:imageSize?.draft };
        const zoom = camera.s / scene.scale;
        if (pic.image) {
            const drawW = (pic.displayWidth || pic.image.width) * zoom;
            const drawH = (pic.displayHeight || pic.image.height) * zoom;
            ctx.imageSmoothingEnabled = !pic.draft && zoom < 1;
            ctx.drawImage(pic.image, camera.x-pic.origin[0]*zoom, camera.y-pic.origin[1]*zoom, drawW, drawH);
        }
        if (grid && box && pic.image) {
            ctx.save(); ctx.globalAlpha = .68; plane(); ctx.restore();
        }
        handle = undefined;
        if (!box && hover && hover !== selected) highlight(hover, hover.editable ? green : orange, false);
        if (box || selected) {
            const item = box || selected;
            highlight(item,item.editable ? green : orange,true,!!box);
        }
        compass();
        document.getElementById('percent').textContent = Number((zoom*100).toFixed(zoom<.1?1:0)) + '%';
    }
    function invalidate() { if (!frame) frame = requestAnimationFrame(draw); }
    return {
        camera, zoom, fit, pan, center,
        load(data, img) {
            const refit = !scene || (!image && img) || scene.scale !== data.scale;
            scene = data; image = img; imageSize = undefined; ghost = box = hover = undefined;
            if (refit) fit();
            invalidate();
        },
        setImage(img, origin, displayWidth, displayHeight, draft) {
            if (!scene) return;
            image = img;
            imageSize = (displayWidth && displayHeight) ? { w: displayWidth, h: displayHeight, draft: Boolean(draft) } : undefined;
            if (Array.isArray(origin) && origin.length === 2) scene.origin = origin;
            invalidate();
        },
        grid(show,value) { grid=show; step=value; invalidate(); },
        select(item) { selected=item; invalidate(); },
        hover(item) { if (hover!==item) { hover=item; invalidate(); } },
        ghost(value) { ghost=value; invalidate(); },
        box(value) { box=value; invalidate(); },
        onHandle(point) { return handle && Math.hypot(point[0]-handle[0],point[1]-handle[1]) < 13; }
    };
}
