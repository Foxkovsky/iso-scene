'use strict';

const furnitureState = { file: '', name: '', angle: 0, zoom: 2, floor: true, marks: {} };
let furnitureGeneration = 0;

function element(tag, parent, text) {
    const node = document.createElement(tag);
    if (text !== undefined) node.textContent = text;
    parent.append(node);
    return node;
}

function choice(parent, label, options, value, change) {
    const field = element('label', parent, label);
    const select = element('select', field);
    for (const [key, text] of options) select.add(new Option(text, key));
    select.value = String(value);
    select.onchange = () => change(select.value);
    return select;
}

async function showFurniture(message, api, info) {
    const generation = ++furnitureGeneration;
    const root = document.querySelector('#furniture');
    const state = furnitureState;
    if (message.file !== state.file) {
        Object.assign(state, { file: message.file, name: '', marks: {} });
    }
    const items = [];
    try {
        for (const { manifest, images, inspection } of message.sheets) {
            const pages = await Promise.all(images.map(async data => {
                const image = new Image();
                image.src = 'data:image/png;base64,' + data;
                await image.decode();
                return image;
            }));
            for (const name of new Set(manifest.sprites.map(s => s.name))) {
                items.push({ name, pages, sprites: manifest.sprites.filter(s => s.name === name), parts: inspection.parts[name] });
            }
        }
    } catch (error) {
        if (generation === furnitureGeneration) info.textContent = String(error);
        return;
    }
    if (generation !== furnitureGeneration || root.hidden || tab !== message.kind) return;
    const scale = message.sheets[0].manifest.scale;
    const unit = Math.max(1, Math.round(32 / scale));
    const fit = message.kind === 'fit';
    function paint() {
        root.replaceChildren();
        const tools = element('div', root);
        tools.className = 'tools';
        const selected = items.find(i => i.name === state.name) || items[0];
        if (!fit) choice(tools, 'Предмет', items.map(i => [i.name,i.name]), selected.name,
            v => { state.name = v; paint(); });
        if (message.kind === 'materials') {
            materialPanel(root, tools, selected, message, api, paint);
            info.textContent = 'Масштаб ' + scale + ' px/ед. · четыре ракурса';
            return;
        }
        choice(tools, 'Ракурс', [0,90,180,270].map(n => [n,n+'°']), state.angle,
            v => { state.angle = Number(v); paint(); });
        if (fit) {
            choice(tools, 'Добавить из objects/', [['','Только персонаж'], ...message.entries.map(v => [v,v])],
                message.reference, name => api.postMessage({ type:'reference', name }));
        } else {
            choice(tools, 'Увеличение', [2,3,4].map(n => [n,n+'×']), state.zoom,
                v => { state.zoom = Number(v); paint(); });
            const label = element('label', tools, 'Тайлы пола');
            const check = element('input', label);
            check.type = 'checkbox';
            check.checked = state.floor;
            check.onchange = () => { state.floor = check.checked; paint(); };
        }
        const scroll = element('div',root);
        scroll.className = 'scroll';
        const strip = element('div',scroll);
        strip.className = 'strip';
        const row = fit ? items : [selected, selected];
        const frames = row.map(it => it.sprites.find(s => s.rotation === state.angle));
        const baseline = Math.max(...frames.map(s => s.anchor.y));
        const below = Math.max(...frames.map(s => s.h - s.anchor.y + 12));
        if (fit) {
            strip.classList.add('tiles','comparison');
            strip.style.setProperty('--spacing', 2 * unit * scale / Math.sqrt(5) + 'px');
        }
        row.forEach((item, index) => {
            const sprite = frames[index];
            const factor = fit || index === 0 ? 1 : state.zoom;
            const fig = element('figure',strip);
            const c = element('canvas',fig);
            const fp = sprite.footprint;
            const radius = (fp.width + fp.depth) * scale / 2 + 3;
            // The declared footprint can dwarf the actual solid. Clip guides
            // outside the cell margin instead of allocating a world-sized bitmap.
            const left = fit ? Math.min(24, Math.max(0, Math.ceil(radius - sprite.anchor.x))) : 0;
            c.width = fit ? left + Math.min(sprite.w + 24, Math.max(sprite.w,Math.ceil(sprite.anchor.x + radius))) : sprite.w;
            c.height = fit ? Math.ceil(baseline + below) : sprite.h;
            c.style.width = c.width * factor + 'px';
            c.style.height = c.height * factor + 'px';
            if (state.floor && !fit) {
                c.className = 'tiles';
                c.style.setProperty('--spacing', 2 * unit * scale * factor / Math.sqrt(5) + 'px');
                c.style.backgroundPosition = sprite.anchor.x * factor + 'px ' + (fit ? baseline : sprite.anchor.y) * factor + 'px';
            }
            const ctx = c.getContext('2d');
            ctx.imageSmoothingEnabled = false;
            const project = fit && floorProjection(sprite, left, baseline, scale);
            if (fit) {
                ctx.strokeStyle = '#b7c8b6';
                ctx.setLineDash([3,3]);
                rectangle(ctx,project,[0,0],[fp.width,fp.depth],0);
                ctx.setLineDash([]);
            }
            ctx.drawImage(item.pages[sprite.page],sprite.x,sprite.y,sprite.w,sprite.h,left,
                fit ? Math.round(baseline-sprite.anchor.y) : 0,sprite.w,sprite.h);
            if (fit) {
                for (const [label,edge,color] of measureTypes) {
                    const mark = state.marks[label];
                    const part = mark?.object === index && item.parts[mark.part];
                    if (!part) continue;
                    ctx.strokeStyle = color;
                    rectangle(ctx,project,part.min,part.max,part[edge][2]);
                    const floor = project(part.min[0],part.min[1],0);
                    const face = project(part.min[0],part.min[1],part[edge][2]);
                    ctx.beginPath();
                    ctx.moveTo(...floor);
                    ctx.lineTo(...face);
                    ctx.stroke();
                }
            }
            const height = item.parts.reduce((z,p) => Math.max(z,p.max[2]),0);
            element('figcaption', fig, fit ? item.name + ' · ' + [fp.width,fp.depth,height].join(' × ')
                : (index ? 'Увеличение ' + factor + '×' : 'Игровой размер 1×') + ' · ' + sprite.w + ' × ' + sprite.h + ' px');
        });
        info.textContent = 'Масштаб ' + scale + ' px/ед. · плитка ' + unit + ' × ' + unit + ' ед.';
        if (fit) measurements(root, items, state, paint);
    }
    paint();
}

const measureTypes = [
    ['Сиденье','max','#b7ddad'],
    ['Столешница','max','#edc684'],
    ['Просвет под столом','min','#9acde8']
];

function floorProjection(sprite, left, baseline, scale) {
    return (x,y,z) => {
        let dx = x - sprite.footprint.width / 2;
        let dy = y - sprite.footprint.depth / 2;
        switch (sprite.rotation) {
            case 90: [dx,dy] = [-dy,dx]; break;
            case 180: [dx,dy] = [-dx,-dy]; break;
            case 270: [dx,dy] = [dy,-dx]; break;
        }
        return [left + sprite.anchor.x + (dx-dy)*scale, baseline + ((dx+dy)/2-z)*scale];
    };
}

function rectangle(ctx,project,min,max,z) {
    ctx.beginPath();
    ctx.moveTo(...project(min[0],min[1],z));
    ctx.lineTo(...project(max[0],min[1],z));
    ctx.lineTo(...project(max[0],max[1],z));
    ctx.lineTo(...project(min[0],max[1],z));
    ctx.closePath();
    ctx.stroke();
}

function measurements(root, items, state, paint) {
    element('h3',root,'Высоты от пола');
    for (const [label,edge,color] of measureTypes) {
        const tools = element('div',root);
        tools.className = 'tools';
        const mark = state.marks[label] ||= { object:0, part:null };
        if (!items[mark.object]) { mark.object = 0; mark.part = null; }
        choice(tools,label,items.map((it,i) => [i,it.name]),mark.object,
            v => { mark.object = Number(v); mark.part = null; paint(); });
        const item = items[mark.object];
        const options = item.parts.map((p,i) => [i, '#' + (i+1) + ' ' + (p.material || '—') +
            ' · ' + p.min.join(',') + ' → ' + p.max.join(',')]);
        choice(tools,edge === 'min' ? 'Низ габарита детали' : 'Верх габарита детали',
            [['','Выберите деталь'],...options],mark.part ?? '',
            v => { mark.part = v === '' ? null : Number(v); paint(); });
        const part = item.parts[mark.part];
        if (part) {
            const value = element('strong',tools,part[edge][2] + ' ед.');
            value.className = 'readout';
            value.style.borderColor = color;
        }
    }
}

function materialPanel(root, tools, item, message, api, paint) {
    const aliases = [...new Set(item.parts.map(p => p.material))].filter(name => Object.hasOwn(message.controls,name));
    const name = aliases.includes(furnitureState.material) ? furnitureState.material : aliases[0];
    const record = message.controls[name];
    const send = (type,extra = {}) => api.postMessage({type, file:message.file, name, ...extra});
    if (record) {
        choice(tools,'Материал',aliases.map(n => [n,n]),name,v => {furnitureState.material = v; paint();});
        const fields = element('div',root);
        fields.className = 'tools';
        for (const [key,label] of [['color','Базовый цвет'],['outline','Контур'],['strength','Сила фактуры'],['specular','Блик']]) {
            const value = record.values[key];
            const field = element('label',fields,label);
            const input = element('input',field);
            if (key === 'color' || key === 'outline') {
                input.type = 'color'; input.value = value;
            } else {
                input.type = 'number'; input.step = '0.01'; input.min = '0';
                if (key === 'specular') input.max = '1';
                input.value = value ?? ''; input.disabled = value === null;
            }
            input.oninput = () => {
                if (input.value && input.validity.valid) {
                    save.disabled = true;
                    reset.disabled = false;
                    send('materialChange',{key,value:input.type === 'color' ? input.value : Number(input.value)});
                }
            };
        }
        const save = element('button',fields,'Сохранить ' + record.filename);
        save.disabled = !record.dirty;
        save.onclick = () => {save.disabled = true; send('materialSave');};
        const reset = element('button',fields,'Сбросить');
        reset.disabled = !record.dirty;
        reset.onclick = () => send('materialReset');
    } else element('p',root,'У предмета нет материалов из TOML.');
    const grid = element('div',root);
    grid.className = 'swatches';
    for (const s of item.sprites) {
        const fig = element('figure',grid);
        const c = element('canvas',fig);
        c.width = s.w; c.height = s.h;
        c.getContext('2d').drawImage(item.pages[s.page],s.x,s.y,s.w,s.h,0,0,s.w,s.h);
        element('figcaption',fig,s.rotation+'°');
    }
}
