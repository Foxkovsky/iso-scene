'use strict';
const host = acquireVsCodeApi();
const $ = id => document.getElementById(id);
const canvas = $('board');
const stage = createStage(canvas);
const { move, unproject, pick, snap } = LayoutMath;

const paths = {
    box:'M12 2 22 7.5v10L12 23 2 17.5v-10Z M2 7.5 12 13 22 7.5M12 13v10M7 5l10 5',
    save:'M4 3h12l5 5v13H3V3h1ZM8 3v6h8V3M7 21v-8h10v8',
    undo:'m8 4-5 5 5 5M3 9h11a6 6 0 0 1 0 12h-2',
    redo:'m16 4 5 5-5 5M21 9H10a6 6 0 0 0 0 12h2',
    rotate:'M20 10a8.5 8.5 0 1 1-3-5l3 3m0-6v6h-6',
    copy:'M9 9h12v12H9zM15 5V3H3v12h2',
    delete:'M4 6h16M9 6V3h6v3m-9 0 1 15h10l1-15m-8 4v7m4-7v7',
    code:'M7 6l-6 6 6 6m10-12 6 6-6 6M14 3l-4 18',
    folder:'M2 5h8l2 3h10v12H2zM12 11v6m-3-3h6',
    grid:'m12 2 10 5v10l-10 5-10-5V7ZM2 7l20 10M2 17 22 7M12 2v20',
    hand:'M7 13V6a1.5 1.5 0 0 1 3 0v5-7a1.5 1.5 0 0 1 3 0v7-6a1.5 1.5 0 0 1 3 0v7-4a1.5 1.5 0 0 1 3 0v8c0 8-10 8-13 3l-4-7c-.5-2 2-3 3-1l2 2Z',
    point:'M4 3l16 9-7 1-4 7Z',
    fit:'M3 9V3h6m6 0h6v6m0 6v6h-6m-6 0H3v-6',
    target:'M5 12a7 7 0 1 1 14 0 7 7 0 1 1-14 0M12 1v6m0 10v6M1 12h6m10 0h6',
    side:'M3 4h18v16H3zM15 4v16',
    minus:'M5 12h14', plus:'M5 12h14M12 5v14',
    lock:'M5 10h14v11H5zM8 10V7a4 4 0 1 1 8 0v3M12 14v3',
    search:'M3 10a7 7 0 1 1 14 0 7 7 0 1 1-14 0M15 15l6 6'
};
function icon(name) {
    const ns='http://www.w3.org/2000/svg';
    const svg=document.createElementNS(ns,'svg'), path=document.createElementNS(ns,'path');
    for (const [k,v] of Object.entries({viewBox:'0 0 24 24',fill:'none',stroke:'currentColor',
        'stroke-width':1.7,'stroke-linecap':'round','stroke-linejoin':'round','aria-hidden':'true'})) svg.setAttribute(k,v);
    path.setAttribute('d',paths[name]);
    svg.append(path);
    return svg;
}
for (const el of document.querySelectorAll('[data-icon]')) {
    el.prepend(icon(el.dataset.icon));
    if (el.title) el.setAttribute('aria-label', el.title);
}

let scene, selected = -1, gesture, placing, busy = true, valid = false, hand = false, space = false;
let grid = true, matches = [], page = 0, seq = 0, pending, loadId = 0, consoleFrameId = 0;
const consolePanel = typeof mountConsolePanel === 'function'
    ? mountConsolePanel($('consoleMount'), {
        onUpdate(state, phase) {
            send('consoleChange', { state, phase });
        },
        onReset(state) {
            send('consoleReset', { state });
        },
        onHoldOriginal(active) {
            send('consoleHold', { active });
        }
    })
    : null;
const pageSize = 100;
const fields = ['x','y','z','rotation','turn'];
const item = () => scene?.instances[selected];
const step = () => Number($('step').value);
const precise = event => event.shiftKey ? 0 : step();
const ready = () => valid && !busy;
const pressed = (id,on) => $(id).setAttribute('aria-pressed',String(on));
const send = (type,extra = {}) => host.postMessage({type, id:scene?.id,...extra});
const point = event => {
    const rect = canvas.getBoundingClientRect();
    return [event.clientX - rect.left, event.clientY - rect.top];
};
function notice(text, error = false) {
    $('message').textContent = text;
    $('message').hidden = !text;
    $('message').classList.toggle('error',error);
}
function hint() {
    $('hint').textContent = placing ? 'Щелчок — поставить  ·  Esc — отменить'
        : hand || space ? 'Перетаскивание — панорама  ·  V — выбор'
        : item() && !item().editable ? 'Позиция из кода  ·  D — создать копию'
        : item() ? 'R — поворот  ·  D — копия  ·  PgUp / PgDn — высота  ·  Alt + щелчок — перебор'
        : 'Выберите предмет  ·  Колесо — масштаб  ·  Пробел — панорама';
    canvas.style.cursor = hand || space ? 'grab' : placing ? 'crosshair' : 'default';
}
let modified = false;
function dirty(value) {
    modified = value;
    $('dirty').hidden = !value;
    $('save').disabled = !value || busy;
}
function controls() {
    const current = item();
    $('loading').hidden = !busy;
    $('add').disabled = !ready() || !scene.models.length;
    $('include').disabled = !ready();
    $('models').disabled = !ready() || !scene.models.length;
    $('copy').disabled = !ready() || !current;
    $('locate').disabled = !current;
    for (const id of [...fields,'rotate','delete']) $(id).disabled = !ready() || !current?.editable;
    dirty(modified);
    hint();
}
function updateFields(at) {
    if (!at) return;
    for (let i=0;i<3;i++) $(fields[i]).value = String(at[i]);
}
function fillList(focus) {
    if (!scene) return;
    const query = $('query').value.toLowerCase().trim();
    matches = [];
    scene.instances.forEach((v,i) => { if (!query || v.name.toLowerCase().includes(query)) matches.push(i); });
    $('count').textContent = (query ? matches.length + ' / ' : '') + scene.instances.length;
    if (focus && matches.includes(selected)) page = Math.floor(matches.indexOf(selected)/pageSize);
    const total = Math.ceil(matches.length/pageSize);
    page = Math.max(0,Math.min(page,total-1));
    $('pages').hidden = total <= 1;
    $('page').textContent = (page+1) + ' / ' + total;
    $('prev').disabled = !page;
    $('next').disabled = page + 1 >= total;
    const list = $('list'), old = list.scrollTop;
    list.replaceChildren();
    for (const index of matches.slice(page*pageSize,(page+1)*pageSize)) {
        const it = scene.instances[index];
        const row = document.createElement('button');
        const text = document.createElement('span'), num = document.createElement('small');
        text.textContent = it.name;
        num.textContent = String(index+1).padStart(2,'0');
        row.append(icon(it.editable ? 'box' : 'lock'),text,num);
        row.className = 'object';
        row.dataset.index = String(index);
        row.title = it.name + '  (' + it.at.join(', ') + ')' + (it.editable?'':' · задано кодом');
        row.setAttribute('aria-pressed',String(selected===index));
        row.onclick = () => { if (ready()) { cancel(); select(index); canvas.focus(); } };
        row.ondblclick = () => stage.center(it);
        row.onmouseenter = () => stage.hover(it);
        row.onmouseleave = () => stage.hover();
        list.append(row);
    }
    if (!matches.length) {
        const info=document.createElement('p');
        info.textContent = query ? 'Нет совпадений' : 'Нет объектов';
        list.append(info);
    }
    list.scrollTop = old;
    if (focus) list.querySelector('[aria-pressed=true]')?.scrollIntoView({block:'nearest'});
}
function select(index, focus = true) {
    selected = scene?.instances[index] ? index : -1;
    const v=item();
    stage.select(v);
    $('selected').textContent = v ? v.name : 'Свойства';
    $('properties').hidden = !v;
    $('noSelection').hidden = !!v;
    $('locked').hidden = !!v?.editable;
    if (v) {
        updateFields(v.at);
        $('rotation').value = String(v.rotation);
        $('turn').value = String(v.turn);
        if (focus && !v.name.toLowerCase().includes($('query').value.toLowerCase().trim())) $('query').value='';
    }
    controls();
    fillList(focus);
}
function resetGhost() {
    clearTimeout(pending);
    seq++;
    stage.ghost();
    stage.box();
}
function cancel() {
    if (gesture || placing) send('cancelDraft');
    gesture = placing = null;
    resetGhost();
    if (valid) notice('');
    stage.select(item());
    updateFields(item()?.at);
    pressed('add',false);
    hint();
}
function transform(at = item().at, rotation = item().rotation, turn = item().turn) {
    return { kind:'set',index:selected,at,rotation,turn };
}
function commit(action) {
    if (!ready()) return;
    busy = true;
    clearTimeout(pending);
    seq++;
    placing = gesture = null;
    pressed('add',false);
    notice('');
    controls();
    send('commit',{action});
}
function draft(action) {
    clearTimeout(pending);
    const current = ++seq;
    pending = setTimeout(() => send('draft',{seq:current,action}),75);
    if (action.kind==='set') {
        const obj = item();
        const shift = point => point.map((n,i) => n + action.at[i]-obj.at[i]);
        stage.box({...obj,at:action.at,min:shift(obj.min),max:shift(obj.max)});
        updateFields(action.at);
    } else {
        const model = scene.models.find(m=>m.name===action.name);
        const size = [model.width,model.depth,model.height];
        if (action.rotation%180) [size[0],size[1]]=[size[1],size[0]];
        stage.box({at:action.at,min:action.at,max:size.map((v,i)=>v+action.at[i]),editable:true});
    }
}
function beginAdd() {
    if (!ready() || !$('models').value) return;
    cancel();
    setHand(false);
    placing = {kind:'add',name:$('models').value,rotation:0,turn:0,at:[0,0,0]};
    pressed('add',true);
    select(-1,false);
    notice('Разместить ' + placing.name + '  ·  R — поворот  ·  Esc — отменить');
    hint();
    canvas.focus();
}
function positionAdd(where,event) {
    const position = unproject(where,placing.at[2],stage.camera);
    const at = position.map((n,i)=>i===2?n:snap(n,precise(event)));
    if (at.some((v,i)=>v!==placing.at[i]) || !placing.started) {
        placing.at=at;
        placing.started=true;
        draft({...placing});
    }
}
function setHand(value) {
    hand=value;
    pressed('point',!hand);
    pressed('hand',hand);
    hint();
}
function cycle(event,point) {
    const hits = pick(scene.instances,point,stage.camera);
    if (!hits.length) return -1;
    if (event.altKey) return hits[(hits.indexOf(selected)+1)%hits.length];
    return hits[0];
}
function readFields() {
    if (!item()?.editable || !ready()) return;
    const values = fields.map(id => $(id).value === '' ? NaN : Number($(id).value));
    if (values.some(n => !Number.isFinite(n))) {
        select(selected,false);
        notice('Введите числовые координаты и угол.',true);
        return;
    }
    if (values.some((n,i)=>n!==[...item().at,item().rotation,item().turn][i])) {
        commit(transform(values.slice(0,3),values[3],values[4]));
    }
}

canvas.addEventListener('pointerdown', event => {
    if (!scene || event.button===2 || gesture) return;
    canvas.focus();
    const start=point(event);
    if (hand || space || event.button===1) {
        gesture={kind:'pan',start,id:event.pointerId};
        canvas.style.cursor='grabbing';
    } else {
        if (!ready()) return;
        if (placing) { positionAdd(start,event); commit({...placing}); return; }
        notice('');
        const vertical = stage.onHandle(start) || (event.ctrlKey && item()?.editable);
        if (!vertical) select(cycle(event,start));
        stage.hover();
        if (!item()?.editable || event.altKey) return;
        gesture={kind:'move',vertical,start,id:event.pointerId,at:item().at};
    }
    canvas.setPointerCapture(event.pointerId);
});
canvas.addEventListener('pointermove', event => {
    if (!scene || (gesture && gesture.id !== event.pointerId)) return;
    const where=point(event);
    const xyz = unproject(where,placing?.at[2] ?? item()?.at[2] ?? 0,stage.camera);
    $('position').textContent = 'X ' + snap(xyz[0],.1) + '   Y ' + snap(xyz[1],.1) + '   Z ' + xyz[2];
    if (gesture?.kind==='pan') {
        stage.pan(where[0]-gesture.start[0],where[1]-gesture.start[1]);
        gesture.start=where;
    } else if (gesture?.kind==='move') {
        if (!gesture.moved && Math.hypot(where[0]-gesture.start[0],where[1]-gesture.start[1])<3) return;
        gesture.moved=true;
        const at=move(item().at,gesture.start,where,stage.camera,precise(event),gesture.vertical);
        if (at.some((v,i)=>gesture.at[i]!==v)) {
            gesture.at=at;
            draft(transform(at));
        }
    } else if (placing) positionAdd(where,event);
    else if (ready() && !hand && !space) {
        const handle = stage.onHandle(where);
        const over = handle ? item() : scene.instances[pick(scene.instances,where,stage.camera)[0]];
        stage.hover(over);
        canvas.style.cursor=handle?'ns-resize':over?.editable?'move':over?'pointer':'default';
    }
});
canvas.addEventListener('pointerleave', () => {
    stage.hover();
    $('position').textContent='';
});
canvas.addEventListener('pointerup', event => {
    if (!gesture || gesture.id!==event.pointerId) return;
    const was=gesture;
    gesture=null;
    if (was.kind==='move' && was.moved && was.at.some((v,i)=>v!==item().at[i])) commit(transform(was.at));
    else { resetGhost(); hint(); }
});
canvas.addEventListener('pointercancel',cancel);
canvas.addEventListener('lostpointercapture',event=>{ if (event.pointerId===gesture?.id) cancel(); });
canvas.addEventListener('wheel', event => {
    event.preventDefault();
    if (!gesture) stage.zoom(Math.exp(-Math.sign(event.deltaY)*.15),point(event));
},{passive:false});

function duplicate() {
    const obj=item();
    if (!obj || !ready()) return;
    commit({kind:'add',name:obj.name,rotation:obj.rotation,turn:obj.turn,
        at:[snap(obj.at[0]+(step()||1),0),obj.at[1],obj.at[2]]});
}
function rotate() {
    if (placing) { placing.rotation=(placing.rotation+90)%360; draft({...placing}); }
    else if (item()?.editable) commit(transform(item().at,(item().rotation+90)%360));
}
function remove() { if (item()?.editable) commit({kind:'delete',index:selected}); }
function editHistory(redo) { if (!busy) { cancel(); send('history',{redo}); } }
function toggleGrid() {
    grid=!grid;
    pressed('grid',grid);
    stage.grid(grid,step());
}
function toggleSide() {
    $('side').hidden=!$('side').hidden;
    document.querySelector('main').classList.toggle('collapsed',$('side').hidden);
    pressed('toggle',!$('side').hidden);
}
function nudge(axis,direction) {
    if (placing && axis===2) {
        placing.at[2]=snap(placing.at[2]+direction*(step()||.1),0);
        draft({...placing});
    } else if (item()?.editable) {
        const at=item().at.slice();
        at[axis]=snap(at[axis]+direction*(step()||.1),0);
        commit(transform(at));
    }
}
const actions = {
    rotate, copy:duplicate, delete:remove, fit:stage.fit, add:beginAdd,
    point:()=>{cancel();setHand(false);}, hand:()=>{cancel();setHand(true);},
    grid:toggleGrid, toggle:toggleSide, include:()=>commit({kind:'include'}),
    code:()=>send('code',{index:selected}), save:()=>send('save'),
    undo:()=>editHistory(false), redo:()=>editHistory(true),
    locate:()=>{ if (item()) stage.center(item()); },
    minus:()=>stage.zoom(1/1.2), plus:()=>stage.zoom(1.2), percent:()=>scene && stage.zoom(scene.scale/stage.camera.s),
    prev:()=>{page--;fillList(false);$('list').scrollTop=0;},
    next:()=>{page++;fillList(false);$('list').scrollTop=0;}
};
for (const [id,action] of Object.entries(actions)) $(id).onclick=action;
$('step').onchange=()=>stage.grid(grid,step());
$('models').onchange=()=>{if (placing) beginAdd();};
$('query').oninput=()=>{page=0;fillList(false);};
for (const id of fields) {
    $(id).onchange=readFields;
    $(id).onkeydown=e=>{
        if (e.key==='Enter') { e.preventDefault(); readFields(); canvas.focus(); }
        if (e.key==='Escape') { e.preventDefault(); select(selected,false); canvas.focus(); }
    };
}
window.addEventListener('keydown', event => {
    if (!scene) return;
    const key=/^Key[A-Z]$/.test(event.code) ? event.code.slice(3).toLowerCase() : event.key.toLowerCase();
    if ((event.ctrlKey || event.metaKey) && key==='s') {
        event.preventDefault();
        if (fields.includes(event.target.id)) readFields();
        send('save');
        return;
    }
    if (event.target.matches?.('input,select')) return;
    if (event.ctrlKey || event.metaKey) {
        if (key==='z' || key==='y') { event.preventDefault(); editHistory(key==='y' || event.shiftKey); }
        return;
    }
    if (event.altKey) return;
    const shortcuts = {
        ' ':()=>{space=true;hint();},
        escape:()=>{cancel();setHand(false);}, v:actions.point, h:actions.hand,
        g:toggleGrid, f:stage.fit, a:beginAdd, d:duplicate, r:rotate, delete:remove,
        arrowleft:()=>nudge(0,-1), arrowright:()=>nudge(0,1),
        arrowup:()=>nudge(1,-1), arrowdown:()=>nudge(1,1),
        pageup:()=>nudge(2,1), pagedown:()=>nudge(2,-1)
    };
    if (Object.hasOwn(shortcuts,key) && (key!==' ' || event.target.tagName!=='BUTTON')) {
        event.preventDefault();
        if (!gesture || key==='escape') shortcuts[key]();
    }
});
window.addEventListener('keyup', e=>{if (e.key===' ') { space=false; hint(); }});
window.addEventListener('blur',()=>{space=false; if (gesture) cancel(); else hint();});

async function decode(data) {
    if (!data) return;
    const img = new Image();
    img.src='data:image/png;base64,'+data;
    await img.decode();
    return img;
}
window.addEventListener('message',async event=>{
    const m=event.data;
    if (m.type==='consoleState') {
        consolePanel?.sync(m.state, { available: m.available, blockedReason: m.blockedReason });
    } else if (m.type==='consoleFrame' && scene?.id===m.id) {
        const frameToken = ++consoleFrameId;
        let img;
        try { img=await decode(m.image); } catch { return; }
        if (frameToken!==consoleFrameId || !scene || scene.id!==m.id) return;
        consolePanel?.setDraft(Boolean(m.draft));
        if (Array.isArray(m.origin) && m.origin.length===2) scene.origin = m.origin;
        stage.setImage?.(img, m.origin, m.displayWidth, m.displayHeight, Boolean(m.draft));
    } else if (m.type==='dirty') {
        dirty(m.dirty);
    } else if (m.type==='loading') {
        ++loadId;
        cancel();
        busy=true;
        valid=false;
        controls();
    } else if (m.type==='error' || m.type==='cancelled') {
        busy=false;
        if (m.invalid) valid=false;
        cancel();
        select(selected,false);
        if (m.type==='error') notice(m.text,true);
    } else if (m.type==='draft' && scene?.id===m.id && m.seq===seq && (gesture || placing)) {
        let img;
        try { img=await decode(m.image); } catch { return; }
        if (m.seq===seq && scene.id===m.id && (gesture || placing)) stage.ghost({image:img,origin:m.origin});
    } else if (m.type==='scene') {
        // A save notification may arrive while the PNG is decoding.
        dirty(m.dirty);
        const token=++loadId;
        let img;
        try { img=await decode(m.image); }
        catch {
            if (token!==loadId) return;
            busy=false; valid=false; controls(); notice('Ошибка чтения изображения.',true); return;
        }
        if (token!==loadId) return;
        const model=m.newModel || $('models').value;
        const first=!scene;
        scene=m;
        scene.image=!!img;
        busy=false;
        valid=true;
        cancel();
        $('filename').textContent=scene.filename;
        $('models').replaceChildren(...scene.models.map(v=>new Option(v.name,v.name)));
        if (scene.models.some(v=>v.name===model)) $('models').value=model;
        else if (!scene.models.length) $('models').append(new Option('Нет моделей',''));
        $('empty').hidden=scene.instances.length!==0;
        $('emptyHint').textContent=scene.models.length
            ? 'Выберите модель, нажмите + и укажите место на сетке.'
            : 'Нажмите .model, чтобы подключить файл с моделями.';
        if (first) $('step').value=scene.scale>=8?'0.5':'1';
        stage.grid(grid,step());
        stage.load(scene,img);
        select(Number.isInteger(m.selected)?m.selected:selected);
        if (m.newModel) notice('Модель подключена. Нажмите + для размещения.');
    }
});
controls();
send('ready');
