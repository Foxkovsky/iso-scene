'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const LayoutMath = require('../media/layout_math');

// Execute the real webview controller. The canvas has separate geometry tests.
function webview() {
    const listeners = {}, sent = [];
    const el = () => ({
        style:{}, dataset:{}, classList:{ toggle() {} }, value:'',
        append() {}, replaceChildren() {}, setAttribute() {}, focus() {},
        querySelector() {}, addEventListener() {}
    });
    const read = file => fs.readFileSync(path.join(__dirname,'../media', file), 'utf8');
    const elements = Object.fromEntries([...read('layout.html').matchAll(/id="(\w+)"/g)].map(m=>[m[1],el()]));
    const context = {
        LayoutMath, setTimeout, clearTimeout,
        document: {
            getElementById: id => elements[id], createElementNS: el, createElement: el,
            querySelectorAll: () => []
        },
        window: { addEventListener(key, fn) { listeners[key] = fn; } },
        acquireVsCodeApi: () => ({ postMessage: m => sent.push(m) }),
        createStage: () => ({ select() {}, grid() {}, load() {}, ghost() {}, box() {} }),
        Option: class {},
        Image: class { async decode() {} }
    };
    vm.runInNewContext(read('layout.js'), context);
    const send = data => listeners.message({data});
    const key = (key, extra = {}) => listeners.keydown({ key, target:elements.board, preventDefault() {}, ...extra });
    const scene = {
        type:'scene', id:1, scale:24, selected:0, image:'test', dirty:true,
        models:[{name:'chair'}], instances:[{ name:'chair', editable:true, at:[1,2,3], rotation:0, turn:0 }]
    };
    return { send, key, scene, elements, sent };
}

test('saving while the image decodes clears the modified marker', async () => {
    const { send, scene, elements } = webview();
    const pending = send(scene);
    await send({type:'dirty', dirty:false});
    await pending;
    assert.ok(elements.dirty.hidden);
    assert.ok(elements.save.disabled);
    assert.equal(elements.selected.textContent, 'chair');
});

test('add mode cannot delete or transform the previously selected item', async () => {
    const { send, key, scene, elements, sent } = webview();
    await send(scene);
    elements.models.value = 'chair';
    key('ф', { code:'KeyA' }); // physical A key on a Russian keyboard
    assert.ok(elements.properties.hidden);
    for (const k of ['Delete', 'd', 'ArrowDown', 'Escape']) key(k);
    assert.ok(!sent.some(m => m.type === 'commit'));
});

test('Ctrl+S in the inspector sends the numeric change before save', async () => {
    const { send, key, scene, elements, sent } = webview();
    await send(scene);
    elements.x.value = '8.5';
    key('s', { ctrlKey:true, target:{id:'x'} });
    assert.equal(sent.at(-2).type, 'commit');
    assert.equal(sent.at(-2).action.at[0], 8.5);
    assert.equal(sent.at(-1).type, 'save');
});
