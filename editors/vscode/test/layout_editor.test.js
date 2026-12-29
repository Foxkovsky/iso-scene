'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { EventEmitter, once } = require('node:events');
const { bind } = require('../layout_editor');

const root = path.resolve('virtual-project');
const base = path.join(root, 'rooms');
const original = 'version 1;\r\ninclude "desk.model";\r\nrender iso; scale 1;\r\n' +
    '// Стол 🪑\r\nplace desk at (1, 2, 3);\r\n';
const move = { kind: 'set', index: 0, at: [4, 5, 6], rotation: 90, turn: -8 };
const moved = original.replace('(1, 2, 3);', '(4, 5, 6) rot 90 turn -8;');

// Only the small integer fixtures used below, including real UTF-8 byte spans.
// No renderer, extension host or installed CLI is required.
function layout(text, locked) {
    const models = [{ name: 'desk', width: 4, depth: 2, height: 3 }];
    if (text.includes('include "lamp.model";')) models.push({ name: 'lamp', width: 1, depth: 1, height: 2 });
    const statement = /place (\w+) at \((-?\d+), (-?\d+), (-?\d+)\)(?: rot (\d+))?(?: turn (-?\d+))?;/g;
    const instances = Array.from(text.matchAll(statement), match => {
        const start = Buffer.byteLength(text.slice(0, match.index));
        return {
            name: match[1], at: match.slice(2, 5).map(Number),
            rotation: Number(match[5] || 0), turn: Number(match[6] || 0),
            span: locked ? null : [start, start + Buffer.byteLength(match[0])]
        };
    });
    return { models, instances, image: false, scale: 1, origin: [0, 0], canvas: null };
}

async function host(t, { dirty = false, locked = false } = {}) {
    const events = new EventEmitter();
    const on = key => listener => {
        events.on(key, listener);
        return { dispose: () => events.off(key, listener) };
    };
    const uri = fsPath => ({ scheme: 'file', fsPath });
    const state = {
        calls: [], messages: [], edits: [], saves: 0, accept: true,
        last: type => state.messages.filter(m => m.type === type).at(-1),
        nextScene: () => once(events, 'scene').then(([scene]) => scene),
        send: (type, options = {}) => state.receive({ type, id: state.last('scene')?.id, ...options }),
        commit: action => state.send('commit', { action }),
        close: () => events.emit('dispose')
    };
    let text = original;
    const doc = state.doc = {
        uri: uri(path.join(base, 'room.scene')), version: 1, isDirty: dirty,
        getText: () => text, positionAt: offset => offset,
        async save() {
            state.saves++;
            if (state.saveFailed) return false;
            doc.isDirty = false;
            events.emit('save', doc);
            return true;
        }
    };
    state.type = next => {
        text = next;
        doc.version++;
        doc.isDirty = true;
        events.emit('change', { document: doc, contentChanges: [{}] });
    };
    const editor = state.editor = {
        document: doc, viewColumn: 1,
        revealRange(range) { this.revealed = range; }
    };
    class Range {
        constructor(start, end) { Object.assign(this, { start, end }); }
    }
    const vscode = {
        Uri: { file: uri }, Selection: Range, Range,
        WorkspaceEdit: class {
            changes = [];
            replace(file, range, replacement) { this.changes.push({ file, range, replacement }); }
        },
        window: {
            visibleTextEditors: [editor], showTextDocument: async () => editor,
            showOpenDialog: async () => state.choice && [uri(state.choice)]
        },
        workspace: {
            isTrusted: true, getWorkspaceFolder: () => ({ uri: uri(root) }),
            onDidChangeTextDocument: on('change'), onDidSaveTextDocument: on('save'),
            onDidChangeConfiguration: on('config'),
            async applyEdit(edit) {
                state.edits.push(edit.changes);
                if (!state.accept) return false;
                const [{ range, replacement }] = edit.changes;
                state.type(text.slice(0, range.start) + replacement + text.slice(range.end));
                return true;
            }
        }
    };
    const panel = {
        onDidDispose: on('dispose'),
        webview: {
            onDidReceiveMessage(handler) {
                state.receive = handler;
                return { dispose: () => { state.receive = undefined; } };
            },
            postMessage(message) {
                state.messages.push(message);
                if (message.type === 'scene') events.emit('scene', message);
                return true;
            }
        }
    };
    async function run(args, cwd, signal) {
        const draft = fs.readFileSync(args[1], 'utf8');
        state.calls.push({ args, draft, cwd, signal });
        if (state.beforeResult) await state.beforeResult();
        if (state.compileFailed) throw Error(args[1] + ':2:1: E0301: unknown object');
        return { stdout: JSON.stringify(layout(draft, locked)) };
    }
    bind(vscode, doc, panel, run);
    t.after(() => {
        state.close();
        for (const { args } of state.calls) assert.equal(fs.existsSync(args[1]), false);
    });
    const ready = state.nextScene();
    await state.send('ready');
    await ready;
    return state;
}

// Hold exactly one compiler call. Release it explicitly even if aborted, to
// verify that the host suppresses a late result independently of the CLI.
function holdNext(h) {
    let entered, release;
    const started = new Promise(resolve => { entered = resolve; });
    const gate = new Promise(resolve => { release = resolve; });
    h.beforeResult = () => {
        h.beforeResult = undefined;
        entered();
        return gate;
    };
    return { started, release };
}

test('loads the dirty buffer, reveals UTF-16 source, previews a draft and saves only on request', async t => {
    const h = await host(t, { dirty: true });
    const scene = h.last('scene');
    assert.equal(scene.filename, 'room.scene');
    assert.equal(scene.dirty, true);
    assert.equal(scene.instances[0].editable, true);
    assert.ok(!('span' in scene.instances[0]));
    assert.equal(h.calls[0].draft, original);
    assert.equal(h.calls[0].cwd, root);
    assert.equal(h.calls[0].args[0], 'layout');
    assert.deepEqual(h.calls[0].args.slice(2, 4), ['--base', base]);
    await h.send('code', { index: 0 });
    const { start, end } = h.editor.revealed;
    assert.equal(original.slice(start, end), 'place desk at (1, 2, 3);');
    await h.send('draft', { seq: 4, action: move });
    assert.equal(h.last('draft').seq, 4);
    assert.equal(h.calls.at(-1).draft, moved);
    assert.equal(h.doc.getText(), original);
    assert.equal(h.edits.length, 0);
    await h.commit(move);
    assert.equal(h.edits.length, 1);
    assert.equal(h.edits[0].length, 1);
    assert.equal(h.edits[0][0].file, h.doc.uri);
    assert.equal(h.doc.getText(), moved);
    assert.equal(h.last('scene').selected, 0);
    assert.equal(h.last('scene').dirty, true);
    assert.deepEqual(h.last('scene').instances[0].at, move.at);
    assert.equal(h.saves, 0);
    await h.send('save');
    assert.equal(h.saves, 1);
    assert.equal(h.last('dirty').dirty, false);
});

test('add and delete each apply one edit and select the correct instance', async t => {
    const h = await host(t);
    await h.commit({ ...move, kind: 'add', name: 'desk' });
    assert.equal(h.last('scene').selected, 1);
    assert.equal(h.last('scene').instances.length, 2);
    assert.equal(h.doc.getText(), original + 'place desk at (4, 5, 6) rot 90 turn -8;\r\n');
    await h.commit({ kind: 'delete', index: 1 });
    assert.equal(h.last('scene').selected, -1);
    assert.equal(h.doc.getText(), original);
    assert.deepEqual(h.edits.map(changes => changes.length), [1, 1]);
    assert.equal(h.doc.isDirty, true);
});

test('an old panel id is ignored even when the document is still editable', async t => {
    const h = await host(t);
    const id = h.last('scene').id;
    await h.commit(move);
    const refreshed = h.nextScene();
    await h.send('commit', { id, action: { kind: 'delete', index: 0 } });
    assert.notEqual((await refreshed).id, id);
    assert.equal(h.doc.getText(), moved);
    assert.equal(h.edits.length, 1);
});

test('a concurrent text edit supersedes an in-flight commit', async t => {
    const h = await host(t);
    const gate = holdNext(h);
    const pending = h.commit(move);
    await gate.started;
    const refreshed = h.nextScene();
    h.type(original + '// ручная правка\r\n');
    assert.equal(h.calls.at(-1).signal.aborted, true);
    gate.release();
    await pending;
    await refreshed;
    assert.equal(h.edits.length, 0);
    assert.equal(h.last('scene').dirty, true);
    assert.equal(h.doc.getText(), original + '// ручная правка\r\n');
});

test('cancelled and superseded drafts cannot publish after a newer request', async t => {
    const h = await host(t);
    for (const seq of [1, 2]) {
        const gate = holdNext(h);
        const pending = h.send('draft', { seq, action: move });
        await gate.started;
        const { signal } = h.calls.at(-1);
        if (seq === 1) await h.send('cancelDraft');
        else await h.send('draft', { seq: 3, action: { ...move, turn: 8 } });
        assert.ok(signal.aborted);
        gate.release();
        await pending;
    }
    assert.deepEqual(h.messages.filter(m => m.type === 'draft').map(m => m.seq), [3]);
    assert.equal(h.doc.getText(), original);
    assert.equal(h.edits.length, 0);
});

test('failed compilation, rejected edits and failed saves leave the buffer recoverable', async t => {
    const h = await host(t);
    h.compileFailed = true;
    await h.commit(move);
    assert.match(h.last('error').text, /Сцена:2:1: E0301/);
    assert.equal(h.edits.length, 0);
    assert.equal(h.doc.getText(), original);
    assert.equal(h.doc.isDirty, false);
    h.compileFailed = false;
    h.accept = false;
    await h.commit(move);
    assert.match(h.last('error').text, /отклонено/);
    assert.equal(h.doc.getText(), original);
    h.accept = true;
    await h.commit(move);
    h.saveFailed = true;
    await h.send('save');
    assert.match(h.last('error').text, /сохранить/);
    assert.equal(h.doc.getText(), moved);
    assert.equal(h.doc.isDirty, true);
});

test('locked placements cannot be moved or removed using forged webview offsets', async t => {
    const h = await host(t, { locked: true });
    assert.equal(h.last('scene').instances[0].editable, false);
    for (const kind of ['set', 'delete']) {
        await h.commit({ ...move, kind, span: [0, original.length], text: 'change' });
        assert.match(h.last('error').text, /исходнике/);
    }
    assert.equal(h.calls.length, 1);
    assert.equal(h.edits.length, 0);
    assert.equal(h.doc.getText(), original);
});

test('include handles cancellation, excludes unrelated paths and reports a new model', async t => {
    const h = await host(t);
    const include = { kind: 'include' };
    await h.commit(include);
    assert.equal(h.last('cancelled').type, 'cancelled');
    h.choice = path.join(root, '..', 'outside.model');
    await h.commit(include);
    assert.match(h.last('error').text, /внутри проекта/);
    assert.equal(h.edits.length, 0);
    h.choice = path.join(base, 'lamp.model');
    await h.commit(include);
    assert.equal(h.doc.getText(), original + 'include "lamp.model";\r\n');
    assert.equal(h.last('scene').newModel, 'lamp');
});

test('save during compilation waits for the committed document', async t => {
    const h = await host(t);
    const gate = holdNext(h);
    const pending = h.commit(move);
    await gate.started;
    await h.send('save');
    assert.equal(h.saves, 0);
    gate.release();
    await pending;
    assert.equal(h.doc.getText(), moved);
    assert.equal(h.saves, 1);
    assert.equal(h.doc.isDirty, false);
});
