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
        const below = Math.max(...frames.map(s => s.h - s.anchor.y));
        row.forEach((item, index) => {
            const sprite = frames[index];
            const factor = fit || index === 0 ? 1 : state.zoom;
            const fig = element('figure',strip);
            const c = element('canvas',fig);
            c.width = sprite.w;
            c.height = fit ? Math.ceil(baseline + below) : sprite.h;
            c.style.width = c.width * factor + 'px';
            c.style.height = c.height * factor + 'px';
            if (state.floor || fit) {
                c.className = 'tiles';
                c.style.setProperty('--spacing', 2 * unit * scale * factor / Math.sqrt(5) + 'px');
                c.style.backgroundPosition = sprite.anchor.x * factor + 'px ' + (fit ? baseline : sprite.anchor.y) * factor + 'px';
                if (fit) fig.style.padding = '0';
            }
            const ctx = c.getContext('2d');
            ctx.imageSmoothingEnabled = false;
            ctx.drawImage(item.pages[sprite.page],sprite.x,sprite.y,sprite.w,sprite.h,0,
                fit ? Math.round(baseline-sprite.anchor.y) : 0,sprite.w,sprite.h);
            const fp = sprite.footprint;
            const height = item.parts.reduce((z,p) => Math.max(z,p.max[2]),0);
            element('figcaption', fig, fit ? item.name + ' · ' + [fp.width,fp.depth,height].join(' × ')
                : (index ? 'Увеличение ' + factor + '×' : 'Игровой размер 1×') + ' · ' + sprite.w + ' × ' + sprite.h + ' px');
        });
        info.textContent = 'Масштаб ' + scale + ' px/ед. · плитка ' + unit + ' × ' + unit + ' ед.';
        if (fit) measurements(root, items, state);
    }
    paint();
}

function measurements(root, items, state) {
    element('h3',root,'Высоты от пола');
    for (const [label, edge] of [['Сиденье','max'],['Столешница','max'],['Просвет под столом','min']]) {
        const tools = element('div',root);
        tools.className = 'tools';
        const mark = state.marks[label] ||= { object:0, part:null };
        if (!items[mark.object]) { mark.object = 0; mark.part = null; }
        const refresh = () => { tools.replaceChildren(); fill(); };
        function fill() {
            choice(tools,label,items.map((it,i) => [i,it.name]),mark.object,
                v => { mark.object = Number(v); mark.part = null; refresh(); });
            const item = items[mark.object];
            const options = item.parts.map((p,i) => [i, '#' + (i+1) + ' ' + (p.material || '—') +
                ' · ' + p.min.join(',') + ' → ' + p.max.join(',')]);
            choice(tools,edge === 'min' ? 'Нижняя грань детали' : 'Верхняя грань детали',
                [['','Выберите деталь'],...options],mark.part ?? '',
                v => { mark.part = v === '' ? null : Number(v); refresh(); });
            const part = item.parts[mark.part];
            if (part) element('strong',tools,part[edge][2] + ' ед.').className = 'readout';
        }
        fill();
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
