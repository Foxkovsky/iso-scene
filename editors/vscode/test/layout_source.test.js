'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');
const { edit, range } = require('../layout_source');

const header = 'version 1;\r\nrender iso; scale 1;\r\n';
const base = { name: 'desk', at: [1, 2, 3], rotation: 0, turn: 0 };
const simple = 'place desk at (1, 2, 3);';

function fixture(statement = simple, prefix = header, suffix = '\r\n', fields = {}) {
    const start = Buffer.byteLength(prefix);
    const instance = { ...base, ...fields, span: [start, start + Buffer.byteLength(statement)] };
    const layout = { models: [{ name: base.name }], instances: [instance] };
    const text = prefix + statement + suffix;
    function apply(action) {
        const change = edit(text, layout, action);
        return text.slice(0, change.start) + change.text + text.slice(change.end);
    }
    const set = patch => apply({ kind: 'set', index: 0, ...base, ...fields, ...patch });
    const del = () => apply({ kind: 'delete', index: 0 });
    return { text, layout, instance, set, del, apply };
}

test('UTF-8 spans become UTF-16 offsets across BOM, Cyrillic, emoji, comments and quoted braces', () => {
    const prefix = '\uFEFF' + header + 'include "книги/{дуб}.model"; // 🪑 }\r\n  ';
    const statement = 'place desk at (1, /* 📐 ось Y */ 2, 3);';
    const suffix = ' // стол\r\n' + simple;
    const source = fixture(statement, prefix, suffix);
    assert.deepEqual(range(source.text, source.instance), { start: prefix.length, end: prefix.length + statement.length });
    assert.equal(source.set({ at: [-1, 7, 3] }), prefix + 'place desk at (-1, /* 📐 ось Y */ 7, 3);' + suffix);
});

test('set keeps signed and multiline literals, comments and unchanged spelling', () => {
    const statement = 'place/*1*/ desk at (001.00, -/*2*/2,\r\n\t3) /*3*/ rot -90 turn-8;';
    const source = fixture(statement, header, '', { at: [1, -2, 3], rotation: 270, turn: -8 });
    assert.equal(source.set({}), source.text);
    assert.equal(source.set({ at: [1, 0.125, -4], turn: 9 }),
        header + 'place/*1*/ desk at (001.00, /*2*/0.125,\r\n\t-4) /*3*/ rot -90 turn 9;');
    assert.equal(source.set({ rotation: 0, turn: -12 }),
        header + 'place/*1*/ desk at (001.00, -/*2*/2,\r\n\t3) /*3*/ rot 0 turn-12;');
});

test('set inserts clauses in grammar order before trailing comments', () => {
    const source = fixture('place desk at (1,2,3) // note\r\n;');
    assert.equal(source.set({ rotation: 90, turn: -15 }),
        header + 'place desk at (1,2,3) rot 90 turn -15 // note\r\n;\r\n');
    const turned = fixture('place desk at (1,2,3)turn 10;', header, '', { turn: 10 });
    assert.equal(turned.set({ rotation: 180 }), header + 'place desk at (1,2,3) rot 180 turn 10;');
    const rotated = fixture('place desk at (1,2,3) rot 90;', header, '', { rotation: 90 });
    assert.equal(rotated.set({ rotation: 270, turn: 3 }), header + 'place desk at (1,2,3) rot 270 turn 3;');
});

test('delete removes one whole line or just the statement without removing neighbours or comments', () => {
    assert.equal(fixture(simple, header + '  ', ' \t\r\n' + simple).del(), header + simple);
    assert.equal(fixture(simple, header + simple, simple).del(), header + simple + simple);
    assert.equal(fixture(simple, header, ' // стол').del(), header + ' // стол');
    const withNotes = fixture('place /* стол */desk // первая\r\nat (1, 2, 3);', header, simple);
    assert.equal(withNotes.del(), header + '/* стол */ // первая\r\n' + simple);
});

test('add respects CRLF and final line comments, with and without a terminating line break', () => {
    const action = { ...base, kind: 'add', turn: -30.5, rotation: 90 };
    const line = 'place desk at (1, 2, 3) rot 90 turn -30.5;';
    for (const ending of ['\r\n', ' // конец', '']) {
        const source = fixture(simple, header, ending);
        const tail = ending.endsWith('\n') ? line + '\r\n' : '\r\n' + line;
        assert.equal(source.apply(action), source.text + tail);
    }
    const indented = fixture(simple, header + '\t');
    assert.equal(indented.apply(action), indented.text + '\t' + line + '\r\n');
    const empty = { models: [{ name: 'desk' }], instances: [] };
    const lf = 'version 1; render iso; scale 1;\n';
    assert.deepEqual(edit(lf, empty, { ...base, kind: 'add' }), { start: lf.length, end: lf.length, text: simple + '\n' });
});

test('small and large finite numbers stay decimal, without exponents or rounding', () => {
    const result = fixture().set({ at: [1e-8, -1e-12, 1_000_000], turn: -1e25 });
    assert.equal(result, header + 'place desk at (0.00000001, -0.000000000001, 1000000) turn -10000000000000000000000000;\r\n');
});

test('rejects stale, partial, locked, nested and computed placements', () => {
    for (const changed of [
        'place chair at (1, 2, 3);', 'place desk at (1, 2, 4);', 'place desk at (1, 2, 3) turn 12;',
        'place desk at (1+0, 2, 3);', 'place desk at (1, 2, 3) anchor center;', simple + simple, simple + ' // changed;',
        'place desk at (1, 2, 3) /* broken;',
    ]) assert.throws(fixture(changed).del, /изменился/);
    for (const prefix of ['// ', '/* ', 'for x in 0..1 { ', 'include "', 'some_']) {
        assert.throws(fixture(simple, header + prefix).del, /изменился/);
    }
    const source = fixture(simple, header + '// 🌲\n');
    const original = source.instance.span;
    for (const invalid of [[original[0] - 3, original[1]], [-1, 5], [2, 1], [1, 1e9], [0, 1.5], null]) {
        source.instance.span = invalid;
        assert.throws(source.del, /изменился|якорем/);
        assert.throws(() => range(source.text, source.instance), /изменился|якорем/);
    }
});

test('guards invalid requests, coordinate limits, unknown names, count and source size', () => {
    const source = fixture();
    for (const at of [[1], [0, 0, '5'], [0, Infinity, 1], [0, 0, -1000001], Array(3)]) {
        assert.throws(() => source.set({ at }), /координат/);
    }
    assert.throws(() => source.set({ rotation: 45 }), /повороты/);
    assert.throws(() => source.set({ turn: NaN }), /конечным/);
    assert.throws(() => source.apply({ kind: 'delete', index: 1 }), /размещение/);
    for (const name of ['ghost', 'desk; //', 7]) {
        assert.throws(() => source.apply({ ...base, kind: 'add', name }), /модель/);
    }
    const tooBig = header + '//' + 'x'.repeat(1024 * 1024 - header.length - 2);
    assert.throws(() => edit(tooBig, source.layout, { ...base, kind: 'add' }), /МиБ/);
    source.layout.instances.length = 100000;
    assert.throws(() => source.apply({ ...base, kind: 'add' }), /100 000/);
});
