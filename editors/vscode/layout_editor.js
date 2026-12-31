'use strict';
// A panel is bound to one document. The compiler owns spans and validation.
// The webview sends intents only, never source text, file names or offsets.
const crypto = require('node:crypto');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const source = require('./layout_source');
const consoleEffects = require('./console_effects');

const media = path.join(__dirname, 'media');

function page(vscode, webview) {
    const nonce = crypto.randomBytes(16).toString('hex');
    return fs.readFileSync(path.join(media, 'layout.html'), 'utf8')
        .replaceAll('@nonce@', nonce)
        .replaceAll('@media@', webview.asWebviewUri(vscode.Uri.file(media)).toString())
        .replaceAll('@csp@', webview.cspSource);
}

async function compile(run, text, base, root, signal, extraFlags = []) {
    const folder = fs.mkdtempSync(path.join(os.tmpdir(), 'iso-layout-'));
    const file = path.join(folder, 'draft.scene');
    const png = path.join(folder, 'scene-' + crypto.randomUUID() + '.png');
    try {
        fs.writeFileSync(file, text);
        const { stdout } = await run(['layout', file, '--base', base, ...extraFlags, '-o', png], root, signal);
        const data = JSON.parse(stdout);
        if (!Array.isArray(data.instances) || !Array.isArray(data.models) || !(data.scale > 0)) {
            throw Error('Для редактора нужен iso-scene 0.15.0 или новее.');
        }
        return { data, image: data.image ? fs.readFileSync(png, 'base64') : null };
    } catch (e) {
        const reason = String(e.message || e).replaceAll(file, 'Сцена');
        if (/unknown command|unexpected command|not a command/i.test(reason)) {
            throw Error('Проверьте isoScene.executable. Нужен CLI версии 0.15.0 или новее.');
        }
        throw Error(reason);
    } finally {
        fs.rmSync(folder, { recursive: true, force: true });
    }
}

function register(vscode, context, run, effects = null) {
    require('./new_scene').register(vscode, context);
    const panels = new Map();
    const { workspace, window, commands, Uri, ViewColumn } = vscode;
    context.subscriptions.push(commands.registerCommand('isoScene.edit', async (uri) => {
        if (!workspace.isTrusted) return window.showWarningMessage('Для редактора нужно доверенное рабочее пространство.');
        uri = uri?.scheme ? uri : window.activeTextEditor?.document.uri;
        if (uri?.scheme !== 'file' || !uri.fsPath.endsWith('.scene')) {
            return window.showWarningMessage('Откройте сохранённый файл .scene.');
        }
        const doc = await workspace.openTextDocument(uri);
        const key = doc.uri.toString();
        if (panels.has(key)) return panels.get(key).reveal();
        const file = path.basename(doc.uri.fsPath);
        const panel = window.createWebviewPanel('isoSceneLayout', 'Сцена · ' + file, ViewColumn.Beside, {
            enableScripts: true, retainContextWhenHidden: true, localResourceRoots: [Uri.file(media)]
        });
        panels.set(key, panel);
        panel.onDidDispose(() => panels.delete(key));
        bind(vscode, doc, panel, run, effects);
        panel.webview.html = page(vscode, panel.webview);
    }), { dispose() { for (const panel of panels.values()) panel.dispose(); } });
}

function bind(vscode, doc, panel, run, effects = null) {
    const { workspace, window, commands } = vscode;
    const uri = doc.uri;
    const docKey = uri?.toString?.() || uri?.fsPath || '';
    const base = path.dirname(uri.fsPath);
    const root = workspace.getWorkspaceFolder(uri)?.uri.fsPath || base;
    const panelOrigin = 'layout:' + crypto.randomUUID();
    let snapshot, timer, applying, disposed = false, writing = false, savePending = false;
    let generation = 0, controller, holdOriginal = false;
    const send = msg => { if (!disposed) return panel.webview.postMessage(msg); };
    const stop = () => { clearTimeout(timer); controller?.abort(); };
    const warn = (error, invalid = false) => send({ type: 'error', invalid, text: String(error.message || error) });

    function activePipeline(hold = holdOriginal) {
        if (!effects?.getFilterPipeline) {
            return { stages: [], cliFlags: [], consoleAvailable: false, consoleBlockedReason: null };
        }
        return effects.getFilterPipeline(base, doc, hold);
    }

    function pushConsoleState() {
        if (!effects?.store) return;
        const state = effects.store.get(docKey);
        const pipeline = activePipeline(holdOriginal);
        send({
            type: 'consoleState',
            state,
            available: pipeline.consoleAvailable,
            blockedReason: pipeline.consoleBlockedReason
        });
    }

    async function compileWithEffects(text, signal, quality = 'final', hold = holdOriginal) {
        const pipeline = activePipeline(hold);
        if (effects?.previewClient) {
            const res = await effects.previewClient.render({
                doc_id: 'layout:' + docKey,
                source: text,
                ext: 'scene',
                base,
                root,
                style: 'pixel',
                rotate: 0,
                include_layout: true,
                filters: pipeline.stages,
                bypass_filters: false,
                quality
            });
            if (signal?.aborted) throw Error('Aborted');
            const data = res.layout;
            if (!data || !Array.isArray(data.instances) || !Array.isArray(data.models) || !(data.scale > 0)) {
                throw Error('Для редактора нужен iso-scene 0.15.0 или новее.');
            }
            return { data, image: res.png_base64 || null, draft: Boolean(res.draft), metrics: res };
        }
        return compile(run, text, base, root, signal, pipeline.cliFlags);
    }

    const consoleScheduler = effects ? new consoleEffects.LiveScheduler(
        async (job) => {
            const pipeline = activePipeline(job.hold);
            if (effects.previewClient) {
                const res = await effects.previewClient.render({
                    doc_id: 'layout:' + docKey,
                    source: job.text,
                    ext: 'scene',
                    base,
                    root,
                    style: 'pixel',
                    rotate: 0,
                    include_layout: true,
                    filters: pipeline.stages,
                    bypass_filters: false,
                    quality: job.quality
                });
                return {
                    image: res.png_base64 || null,
                    origin: res.origin,
                    displayWidth: res.display_width,
                    displayHeight: res.display_height,
                    draft: Boolean(res.draft),
                    job
                };
            }
            const res = await compile(run, job.text, base, root, undefined, pipeline.cliFlags);
            return { image: res.image, origin: res.data.origin, displayWidth: 0, displayHeight: 0, draft: false, job };
        },
        ({ image, origin, displayWidth, displayHeight, draft, job }) => {
            if (disposed || !snapshot || snapshot.id !== job.snapId || doc.version !== job.docVersion) return;
            snapshot.data.origin = origin;
            send({ type: 'consoleFrame', id: snapshot.id, image, origin, displayWidth, displayHeight, draft });
        },
        (error, job) => {
            if (!disposed && snapshot && snapshot.id === job.snapId) warn(error);
        }
    ) : null;

    function scheduleConsoleFrame(phase) {
        if (!consoleScheduler || !snapshot || doc.isClosed) return;
        consoleScheduler.enqueue({
            snapId: snapshot.id,
            docVersion: doc.version,
            text: doc.getText(),
            hold: holdOriginal,
            quality: phase === 'input' ? 'draft' : 'final'
        });
    }

    function publish(result, selected, newModel) {
        const { data, image } = result;
        snapshot = { version: doc.version, data, id: ++generation };
        send({
            type: 'scene', id: generation, selected, newModel, dirty: doc.isDirty, image,
            filename: path.basename(uri.fsPath), scale: data.scale, canvas: data.canvas,
            origin: data.origin, models: data.models,
            instances: data.instances.map(({ span, ...item }) => ({ ...item, editable: !!span }))
        });
    }
    function refresh(delay = 0) {
        stop();
        consoleScheduler?.invalidate();
        snapshot = undefined;
        const id = ++generation;
        send({ type: 'loading' });
        timer = setTimeout(async () => {
            try {
                if (doc.isClosed) doc = await workspace.openTextDocument(uri);
                if (disposed || generation !== id) return;
                const version = doc.version;
                controller = new AbortController();
                const result = await compileWithEffects(doc.getText(), controller.signal, 'final', holdOriginal);
                if (!disposed && id === generation && doc.version === version) publish(result);
            } catch (e) {
                if (!disposed && id === generation) warn(e, true);
            }
        }, delay);
    }
    async function include(text) {
        const picked = await window.showOpenDialog({
            title: 'Добавить файл с моделями в сцену', filters: { 'Модели iso-scene': ['model'] },
            defaultUri: vscode.Uri.file(base), canSelectMany: false
        });
        if (!picked?.length) return;
        const chosen = picked[0];
        const fromRoot = path.relative(root, chosen.fsPath);
        const name = path.relative(base, chosen.fsPath).split(path.sep).join('/');
        if (chosen.scheme !== 'file' || !name.endsWith('.model') ||
            fromRoot.startsWith('..' + path.sep) || path.isAbsolute(fromRoot) || /["\\\r\n]/.test(name)) {
            throw Error('Выберите .model внутри проекта сцены.');
        }
        const eol = text.includes('\r\n') ? '\r\n' : '\n';
        return { start: text.length, end: text.length, text: (text.endsWith('\n') ? '' : eol) +
            'include "' + name + '";' + eol };
    }
    function selection(instance) {
        const { start, end } = source.range(doc.getText(), instance);
        return new vscode.Selection(doc.positionAt(start), doc.positionAt(end));
    }
    async function reveal() {
        const column = window.visibleTextEditors.find(e => e.document === doc)?.viewColumn;
        return window.showTextDocument(doc, { viewColumn: column || vscode.ViewColumn.One, preview: false });
    }
    async function receive(msg) {
        if (disposed || !workspace.isTrusted || !msg) return;
        if (msg.type === 'ready') {
            pushConsoleState();
            effects?.probeBlood?.();
            return refresh();
        }
        if (msg.type === 'consoleChange' && effects?.store) {
            effects.store.set(docKey, msg.state, panelOrigin);
            scheduleConsoleFrame(msg.phase === 'input' ? 'input' : 'commit');
            return;
        }
        if (msg.type === 'consoleReset' && effects?.store) {
            effects.store.reset(docKey, panelOrigin);
            holdOriginal = false;
            pushConsoleState();
            scheduleConsoleFrame('commit');
            return;
        }
        if (msg.type === 'consoleHold' && effects?.store) {
            holdOriginal = Boolean(msg.active);
            scheduleConsoleFrame(holdOriginal ? 'input' : 'commit');
            return;
        }
        if (writing) {
            if (msg.type === 'save') savePending = true;
            return;
        }
        if (msg.type === 'cancelDraft') { if (snapshot) controller?.abort(); return; }
        if (doc.isClosed) return refresh();
        if (msg.type === 'code' || msg.type === 'history') {
            const editor = await reveal();
            if (msg.type === 'history') {
                if (window.activeTextEditor !== editor) return;
                await commands.executeCommand(msg.redo ? 'redo' : 'undo');
                if (!disposed) panel.reveal(panel.viewColumn);
            } else if (snapshot && msg.id === snapshot.id && snapshot.data.instances[msg.index]?.span) {
                editor.selection = selection(snapshot.data.instances[msg.index]);
                editor.revealRange(editor.selection);
            }
            return;
        }
        if (msg.type === 'save') {
            if (!await doc.save()) throw Error('Не удалось сохранить сцену.');
            send({ type: 'dirty', dirty: doc.isDirty });
            return;
        }
        if (msg.type !== 'commit' && msg.type !== 'draft') return;
        const snap = snapshot;
        if (!snap || snap.version !== doc.version || snap.id !== msg.id) {
            if (msg.type === 'commit') refresh();
            return;
        }
        const preview = msg.type === 'draft';
        if (preview && !['set', 'add'].includes(msg.action?.kind)) return;
        const action = msg.action;
        writing = !preview;
        controller?.abort();
        const task = controller = new AbortController();
        const current = () => !disposed && task === controller && !task.signal.aborted && snap === snapshot;
        try {
            const text = doc.getText();
            const patch = !preview && action.kind === 'include'
                ? await include(text) : source.edit(text, snap.data, action);
            if (!current()) return;
            if (!patch) return send({ type: 'cancelled' });
            const next = text.slice(0, patch.start) + patch.text + text.slice(patch.end);
            if (next === text) return send({ type: 'cancelled' });
            const result = await compileWithEffects(next, task.signal, preview ? 'draft' : 'final', holdOriginal);
            if (!current()) return;
            if (doc.version !== snap.version || doc.isClosed) return refresh();
            if (preview) {
                send({ type: 'draft', id: msg.id, seq: msg.seq, origin: result.data.origin, image: result.image });
                return;
            }
            const edit = new vscode.WorkspaceEdit();
            edit.replace(uri, new vscode.Range(doc.positionAt(patch.start), doc.positionAt(patch.end)), patch.text);
            applying = next;
            if (!await workspace.applyEdit(edit)) throw Error('Изменение отклонено редактором.');
            if (!current()) return;
            if (doc.getText() !== next) return refresh();
            const selected = action.kind === 'add' ? result.data.instances.length - 1
                : action.kind === 'delete' ? -1 : action.index;
            const known = new Set(snap.data.models.map(m => m.name));
            const added = action.kind === 'include' ? result.data.models.find(m => !known.has(m.name))?.name : undefined;
            publish(result, selected, added);
            if (savePending) {
                writing = false;
                savePending = false;
                return receive({ type: 'save' });
            }
        } catch (e) {
            if (current() && !preview) warn(e);
        } finally {
            if (!preview) { writing = false; savePending = false; applying = undefined; }
        }
    }
    const subscriptions = [
        panel.webview.onDidReceiveMessage(msg => receive(msg).catch(e => warn(e))),
        workspace.onDidChangeTextDocument(event => {
            if (event.document !== doc) return;
            send({ type: 'dirty', dirty: doc.isDirty });
            if (!event.contentChanges.length || (applying !== undefined && doc.getText() === applying)) return;
            refresh(120);
        }),
        workspace.onDidSaveTextDocument(saved => {
            if (saved === doc) send({ type: 'dirty', dirty: doc.isDirty });
            else if (/\.(model|toml)$/i.test(saved.uri.fsPath)) refresh(80);
        }),
        workspace.onDidChangeConfiguration(e => {
            if (e.affectsConfiguration('isoScene.executable')
                || e.affectsConfiguration('isoScene.trustBloodFilters')
                || e.affectsConfiguration('isoScene.bloodFilters')
                || e.affectsConfiguration('isoScene.bloodFilterParams')) {
                pushConsoleState();
                refresh();
            }
        })
    ];
    const onStoreChange = (changedKey, _state, origin) => {
        if (disposed || changedKey !== docKey || origin === panelOrigin) return;
        pushConsoleState();
        scheduleConsoleFrame('commit');
    };
    const onAvailability = () => {
        if (disposed) return;
        pushConsoleState();
    };
    if (effects?.store) {
        effects.store.on('change', onStoreChange);
        effects.store.on('availability', onAvailability);
    }
    panel.onDidDispose(() => {
        disposed = true;
        stop();
        consoleScheduler?.dispose();
        if (effects?.store) {
            effects.store.off('change', onStoreChange);
            effects.store.off('availability', onAvailability);
        }
        effects?.previewClient?.closeDoc?.('layout:' + docKey);
        for (const subscription of subscriptions) subscription.dispose();
    });
}

module.exports = { register, bind };
