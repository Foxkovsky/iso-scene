'use strict';
// iso-scene: живой предпросмотр .scene/.model в боковой панели.
const vscode = require('vscode');
const cp = require('child_process');
const crypto = require('crypto');
const fs = require('fs');
const os = require('os');
const path = require('path');
const furniture = require('./furniture');
let reference = '';
const drafts = new furniture.MaterialDrafts();
const figureHelp = require('./figure_help');
const { LspClient } = require('./lsp_client');

let panel;
let current;
let timer;
let version = 0;
let activeTab = 'iso';
let workspaceState;
let previewProcess;
let style = 'pixel-art';
let palette = 64;

function validAppearance(value) {
    return ['pixel-art', 'loft', 'maquette'].includes(value?.style) && [32, 64, 128].includes(value.palette);
}

function styleFlags() {
    return ['--style', style, '--supersample', '2',
        ...(style === 'pixel-art' ? ['--palette', String(palette)] : [])];
}

// Preserve top/front/side output when the document specifies an ortho projection.
function exportFlags(document) {
    return furniture.isOrtho(document.getText()) ? [] : styleFlags();
}

let diagnostics;
let status;
let output;
// Работающий `iso-scene lsp`; без него — встроенные подсказки figure_help.
let lsp;

function config() {
    const c = vscode.workspace.getConfiguration('isoScene');
    return {
        executable: c.get('executable') || 'iso-scene',
        delay: Math.max(0, c.get('updateDelay') ?? 150)
    };
}

function cliCandidates() {
    const configured = config().executable;
    const bundled = path.join(__dirname, 'bin', process.platform === 'win32' ? 'iso-scene.exe' : 'iso-scene');
    if (configured === 'iso-scene' && fs.existsSync(bundled)) return [bundled];
    const fallback = path.join(os.homedir(), '.cargo', 'bin', 'iso-scene');
    return configured === 'iso-scene' ? [configured, fallback] : [configured];
}

function runCli(args, cwd, token, signal) {
    return new Promise((resolve, reject) => {
        const candidates = cliCandidates();
        const attempt = (index) => {
            if (token !== undefined && token !== version) {
                reject(new Error('Предпросмотр отменён'));
                return;
            }
            if (index >= candidates.length) {
                reject(new Error('iso-scene CLI не найден. Установи: cargo install --path crates/scene-cli, ' +
                    'или задай путь в настройке isoScene.executable.'));
                return;
            }
            const child = cp.spawn(candidates[index], args, { cwd, windowsHide: true, signal });
            child.stdout.setEncoding('utf8');
            child.stderr.setEncoding('utf8');
            if (token !== undefined) previewProcess = child;
            let stdout = '';
            let stderr = '';
            let started = false;
            child.on('spawn', () => { started = true; });
            child.stdout.on('data', (b) => { stdout += b.toString(); });
            child.stderr.on('data', (b) => { stderr += b.toString(); });
            child.on('error', (error) => {
                if (!started && error.code === 'ENOENT') attempt(index + 1);
                else reject(error);
            });
            child.on('close', (code) => {
                if (previewProcess === child) previewProcess = undefined;
                if (!started) return;
                if (code === 0) resolve({ stdout, stderr });
                else reject(new Error((stderr || stdout || `код ${code}`).trim()));
            });
        };
        attempt(0);
    });
}

function liveFile(document, dir = path.join(os.tmpdir(), 'iso-scene-live')) {
    fs.mkdirSync(dir, { recursive: true });
    const ext = path.extname(document.uri.fsPath) || '.scene';
    const hash = crypto.createHash('sha1').update(document.uri.fsPath).digest('hex').slice(0, 12);
    const file = path.join(dir, 'preview-' + hash + ext);
    fs.writeFileSync(file, document.getText());
    return file;
}

function imageData(file) {
    return fs.readFileSync(file).toString('base64');
}

function showError(document, message) {
    const text = String(message || '');
    const match = text.match(/:(\d+):(?:\d+:)?\s*(?:error\[[^\]]+\]:\s*)?(.*)/);
    const line = match ? Math.max(0, Math.min(document.lineCount - 1, Number(match[1]) - 1)) : 0;
    const detail = match ? match[2] : text;
    // С языковым сервером ошибки в Problems приходят от него.
    if (!lsp) {
        diagnostics.set(document.uri, [
            new vscode.Diagnostic(document.lineAt(line).range, detail, vscode.DiagnosticSeverity.Error)
        ]);
    }
    if (panel) panel.webview.postMessage({ type: 'error', text });
}

async function render(document, tab, token) {
    if (!panel) return;
    const file = document.uri.fsPath;
    const base = path.dirname(file);
    panel.webview.postMessage({ type: 'status', text: 'Обновление…', canEdit: file.endsWith('.scene') });
    if (status) status.text = '$(sync~spin) Scene';
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'iso-preview-'));
    const runPreview = (args, cwd) => runCli(args, cwd, token);
    const flags = styleFlags();
    try {
        const source = liveFile(document, dir);
        if (tab === 'iso') {
            // One process renders all four sides; four compiles per keystroke
            // was the preview's main cost on big scenes.
            const stem = path.basename(source, path.extname(source));
            const outDir = path.join(dir, 'rotations');
            fs.rmSync(outDir, { recursive: true, force: true });
            await runPreview(['render', source, '--base', base, '--view', 'iso', ...flags, '--rotate', '0,90,180,270', '-o', outDir], base);
            const images = [0, 90, 180, 270].map(
                (degrees) => imageData(path.join(outDir, `${stem}-${degrees}.png`))
            );
            if (token !== version) return;
            panel.webview.postMessage({ type: 'render', kind: 'iso', images });
        } else if (['map','fit','materials'].includes(tab)) {
            drafts.bind(file);
            const prepared = tab === 'materials' ? await drafts.prepare(runPreview,dir) : { flags:[] };
            const scaleFlags = [...flags, ...furniture.modelScale(file)];
            const main = await furniture.sheet(runPreview, source, base, path.join(dir, 'main'), [...scaleFlags, ...prepared.flags]);
            const original = prepared.changes?.size
                ? await furniture.sheet(runPreview, source, base, path.join(dir, 'saved'), scaleFlags) : undefined;
            const sheets = [main];
            const catalog = tab === 'fit' ? furniture.library(file, vscode.workspace.workspaceFolders || []) : { entries: [] };
            if (catalog.dir) {
                for (const name of new Set(['shared/character.model', reference])) {
                    if (!catalog.entries.includes(name)) continue;
                    const ref = path.join(catalog.dir, name);
                    if (ref === file) continue;
                    sheets.push(await furniture.sheet(runPreview, ref, path.dirname(ref), path.join(dir, String(sheets.length)),
                        [...flags, '--scale', String(main.manifest.scale)]));
                }
            }
            if (token !== version) return;
            const controls = tab === 'materials' ? drafts.accept(main.inspection,prepared.changes) : undefined;
            panel.webview.postMessage({ type: 'render', kind: tab, controls, sheets, original: original && { manifest:original.manifest, images:original.images }, entries: catalog.entries, reference, file });
        } else if (tab === 'anim') {
            const stem = path.basename(source, path.extname(source));
            const animDir = path.join(dir, `${stem}-anim`);
            fs.rmSync(animDir, { recursive: true, force: true });
            fs.mkdirSync(animDir, { recursive: true });
            await runPreview(['animate', source, '--base', base, '-o', animDir], base);
            const names = fs.readdirSync(animDir, { withFileTypes: true })
                .filter((entry) => entry.isDirectory())
                .map((entry) => entry.name)
                .filter((name) => fs.existsSync(path.join(animDir, name, `${name}.gif`)))
                .sort();
            if (!names.length) throw new Error('в сцене нет animation с готовым GIF');
            const images = names.map((name) => imageData(path.join(animDir, name, `${name}.gif`)));
            if (token !== version) return;
            panel.webview.postMessage({ type: 'render', kind: 'anim', names, images });
        } else if (tab === 'drawing') {
            const images = [];
            for (const view of ['top', 'front', 'side']) {
                const out = path.join(dir, `view-${view}.png`);
                await runPreview(['render', source, '--base', base, '--view', view, '-o', out], base);
                images.push(imageData(out));
            }
            if (token !== version) return;
            panel.webview.postMessage({ type: 'render', kind: 'drawing', images });
        } else {
            const out = path.join(dir, 'model.vox');
            const result = await runPreview(['voxel', source, '--base', base, '-o', out], base);
            const match = result.stdout.match(/\((\d+)x(\d+)x(\d+),\s*(\d+) voxels/);
            const info = match
                ? `Сетка ${match[1]} × ${match[2]} × ${match[3]}, вокселей: ${match[4]}.`
                : 'Готово.';
            if (token !== version) return;
            panel.webview.postMessage({ type: 'render', kind: 'voxel', vox: imageData(out), info });
        }
        if (!lsp) diagnostics.delete(document.uri);
    } catch (error) {
        if (token === version) showError(document, error.message || error);
    } finally {
        fs.rmSync(dir, { recursive: true, force: true });
        if (token === version && status) status.text = '$(eye) Scene';
    }
}

function schedule(document) {
    clearTimeout(timer);
    const token = ++version;
    previewProcess?.kill();
    timer = setTimeout(() => {
        if (!panel || !document || document.isClosed) return;
        render(document, activeTab, token);
    }, config().delay);
}

function html(nonce, uri, voxUri, furnitureUri) {
    return `<!doctype html><html lang="ru"><head><meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; img-src data:; style-src 'unsafe-inline'; script-src 'nonce-${nonce}';">
<style>
body{margin:0;background:var(--vscode-editor-background);color:var(--vscode-foreground);font-family:var(--vscode-font-family)}
nav{display:flex;flex-wrap:wrap;z-index:2;gap:4px;padding:8px;position:sticky;top:0;background:var(--vscode-editor-background)}
button{background:var(--vscode-button-secondaryBackground);color:var(--vscode-button-secondaryForeground);border:0;padding:7px 10px;border-radius:6px;cursor:pointer}
button.active{background:var(--vscode-button-background);color:var(--vscode-button-foreground)}
#appearance:not([hidden]){display:flex;flex-wrap:wrap;gap:6px;align-items:center;padding:4px 8px 8px}
#appearance label{margin-left:6px}
#appearance select{padding:5px;border-radius:4px;border:1px solid var(--vscode-dropdown-border,transparent);background:var(--vscode-dropdown-background);color:var(--vscode-dropdown-foreground)}
body[data-style="maquette"] #iso img,body[data-style="maquette"] #furniture canvas{image-rendering:auto}
#info{padding:8px;white-space:pre-wrap;color:#9aa0a8}
img{max-width:100%;image-rendering:pixelated;display:none}
#iso{display:grid;grid-template-columns:repeat(2,1fr);gap:8px;padding:8px;border-radius:8px;
  background-color:#202226;
  background-image:linear-gradient(rgba(255,255,255,.06) 1px,transparent 1px),
                   linear-gradient(90deg,rgba(255,255,255,.06) 1px,transparent 1px);
  background-size:32px 32px}
#iso figure{margin:0;padding:8px}
#iso img{display:block;margin:0 auto}
#iso figcaption{text-align:center;color:#9aa0a8;font-size:12px;margin-top:4px}
#views{display:none;grid-template-columns:repeat(3,1fr);gap:8px;padding:8px;border-radius:8px;
  background-color:#202226;
  background-image:linear-gradient(rgba(255,255,255,.06) 1px,transparent 1px),
                   linear-gradient(90deg,rgba(255,255,255,.06) 1px,transparent 1px);
  background-size:32px 32px}
#views img{display:block;margin:0 auto}
#views figure{margin:0;padding:8px}
#views figcaption{text-align:center;color:#9aa0a8;font-size:12px;margin-top:4px}
#anims{display:none;grid-template-columns:1fr;gap:12px;padding:8px}
#anims figure{margin:0;padding:8px;border-radius:8px;background-color:#202226}
#anims img{display:block;max-width:100%;margin:0 auto;image-rendering:auto}
#anims figcaption{text-align:center;color:#9aa0a8;font-size:12px;margin-top:4px}
canvas{width:100%;height:70vh;touch-action:none;display:none;background:#202226;border-radius:8px}
#hint{padding:8px;color:#9aa0a8}
nav{flex-wrap:wrap;z-index:2}
#furniture{padding:4px 12px 16px}
#furniture .tools{display:flex;align-items:end;gap:12px;flex-wrap:wrap;margin:8px 0 16px}
#furniture label{display:grid;gap:4px;font-size:12px;color:var(--vscode-descriptionForeground)}
#furniture select,#furniture input{font:inherit;color:var(--vscode-input-foreground);background:var(--vscode-input-background);border:1px solid var(--vscode-input-border,#52575b);padding:4px}
#furniture .strip{display:flex;align-items:end;width:max-content;min-width:100%;background-color:#282e31}
#furniture .tiles{background-color:#343b39;background-image:repeating-linear-gradient(26.565deg,#515a55 0 1px,transparent 1px var(--spacing)),repeating-linear-gradient(-26.565deg,#515a55 0 1px,transparent 1px var(--spacing));background-size:auto}
#furniture .scroll{overflow:auto}
#furniture canvas{display:block;width:auto;height:auto;max-width:none;background:transparent;border-radius:0;image-rendering:pixelated}
#furniture figure{margin:0;padding:8px}
#furniture figcaption{font-size:12px;margin:6px;color:#cbd2cc}
#furniture h3{margin:16px 0 4px}
#furniture .readout{border-left:2px solid #90ab99;padding:4px 10px;margin:6px 0}
#furniture .comparison{min-width:0}
#furniture .comparison figure{padding:0}
#furniture .comparison canvas{margin:auto}
#furniture .comparison figcaption{white-space:nowrap;background:#292f31;margin:0;padding:8px}
#furniture .swatches{display:grid;grid-template-columns:repeat(auto-fit,minmax(210px,1fr));gap:8px}
#furniture .swatches figure{overflow:auto;background:#292f31;border-radius:4px}
#furniture .swatches canvas{margin:auto}
#furniture input[type=color]{height:32px;width:62px;padding:2px}
#furniture button:disabled{opacity:.5}
#furniture .pair{display:flex;gap:12px;align-items:end;width:max-content}
#furniture .pair canvas{background-color:var(--floor-color,#282e31)}
#furniture .pair .tiles{background-image:repeating-linear-gradient(26.565deg,var(--grout) 0 1px,transparent 1px var(--spacing)),repeating-linear-gradient(-26.565deg,var(--grout) 0 1px,transparent 1px var(--spacing))}
</style></head><body data-style="${style}" data-palette="${palette}">
<nav>
  <button id="editScene" hidden>Редактор</button>
  <button data-tab="iso" class="active">Изометрия</button>
  <button data-tab="map">Как на карте</button>
  <button data-tab="fit">Примерка</button>
  <button data-tab="materials">Материалы</button>
  <button data-tab="drawing">Чертёж</button>
  <button data-tab="anim">Анимация</button>
  <button data-tab="voxel">Воксели</button>
</nav>
<div id="appearance" role="group" aria-label="Стиль изометрии">
  <button data-style="pixel-art">Pixel Art</button>
  <button data-style="loft">Loft</button>
  <button data-style="maquette">Maquette</button>
  <label>Палитра <select id="palette" aria-label="Палитра">
    <option value="32">32 цвета</option><option value="64">64 цвета</option><option value="128">128 цветов</option>
  </select></label>
</div>
<div id="info">Загрузка…</div>
<section id="furniture" hidden></section>
<div id="iso">
  <figure><img alt="Изометрия 0°"><figcaption>0°</figcaption></figure>
  <figure><img alt="Изометрия 90°"><figcaption>90°</figcaption></figure>
  <figure><img alt="Изометрия 180°"><figcaption>180°</figcaption></figure>
  <figure><img alt="Изометрия 270°"><figcaption>270°</figcaption></figure>
</div>
<div id="views">
  <figure><img alt="top"><figcaption>сверху (XY)</figcaption></figure>
  <figure><img alt="front"><figcaption>спереди (XZ)</figcaption></figure>
  <figure><img alt="side"><figcaption>сбоку (YZ)</figcaption></figure>
</div>
<div id="anims"></div>
<canvas id="canvas"></canvas>
<div id="hint"></div>
<script nonce="${nonce}" src="${voxUri}"></script>
<script nonce="${nonce}" src="${furnitureUri}"></script>
<script nonce="${nonce}" src="${uri}"></script>
</body></html>`;
}

function start(document) {
    if (!vscode.workspace.isTrusted) {
        vscode.window.showWarningMessage('Для запуска iso-scene нужно доверенное рабочее пространство.');
        return;
    }
    current = document;
    if (!panel) {
        activeTab = 'iso';
        panel = vscode.window.createWebviewPanel('isoScenePreview', 'Scene: предпросмотр',
            vscode.ViewColumn.Beside, {
                enableScripts: true,
                localResourceRoots: [vscode.Uri.file(path.join(__dirname, 'media'))],
                retainContextWhenHidden: true
            });
        const nonce = crypto.randomBytes(16).toString('hex');
        const uri = panel.webview.asWebviewUri(vscode.Uri.file(path.join(__dirname, 'media', 'viewer.js')));
        const voxUri = panel.webview.asWebviewUri(vscode.Uri.file(path.join(__dirname, 'media', 'vox.js')));
        panel.webview.html = html(nonce, uri, voxUri,
            panel.webview.asWebviewUri(vscode.Uri.file(path.join(__dirname, 'media', 'furniture.js'))));
        panel.onDidDispose(() => {
            ++version;
            previewProcess?.kill();
            drafts.reset();
            panel = undefined;
            current = undefined;
            clearTimeout(timer);
        });
        panel.webview.onDidReceiveMessage(async (m) => {
            if (m.type === 'editScene' && current) return vscode.commands.executeCommand('isoScene.edit', current.uri);
            if (m.type === 'ready') schedule(current);
            if (m.type === 'appearance' && validAppearance(m)) {
                style = m.style;
                palette = m.palette;
                schedule(current);
                await workspaceState.update('appearance', { style, palette });
            }
            if (activeTab === 'materials' && current?.uri.fsPath === m.file && drafts.file === m.file) {
                const record = drafts.records.get(m.name);
                if (m.type === 'materialChange' && drafts.change(m.name,m.key,m.value)) schedule(current);
                if (m.type === 'materialReset' && record) {
                    drafts.records.delete(m.name);
                    schedule(current);
                }
                if (m.type === 'materialSave' && record?.edited !== undefined) {
                    try {
                        await saveMaterial(m.name, record);
                    } catch (error) {
                        vscode.window.showErrorMessage(String(error.message || error));
                    }
                }
            }
            if (m.type === 'reference' && activeTab === 'fit' && typeof m.name === 'string') {
                reference = m.name;
                schedule(current);
            }
            if (m.type === 'tab' && ['materials', 'map', 'fit', 'iso', 'drawing', 'anim', 'voxel'].includes(m.tab)) {
                activeTab = m.tab;
                schedule(current);
            }
        });
    } else {
        panel.reveal(vscode.ViewColumn.Beside, true);
        schedule(document);
    }
}

async function saveMaterial(name, record) {
    const edited = record.edited;
    const doc = await vscode.workspace.openTextDocument(vscode.Uri.file(record.path));
    if (drafts.records.get(name) !== record || record.edited !== edited) return;
    if (doc.isDirty || doc.getText() !== record.original || fs.readFileSync(record.path,'utf8') !== record.original) {
        throw Error('TOML уже изменён. Сохраните изменения в редакторе и сбросьте черновик.');
    }
    const edit = new vscode.WorkspaceEdit();
    edit.replace(doc.uri,new vscode.Range(doc.positionAt(0),doc.positionAt(record.original.length)),edited);
    if (!await vscode.workspace.applyEdit(edit) || !await doc.save()) throw Error('Не удалось сохранить материал.');
    if (drafts.records.get(name) === record) drafts.records.delete(name);
    if (panel && current) schedule(current);
}

async function build(document) {
    const file = document.uri.fsPath;
    const base = path.dirname(file);
    const stem = path.basename(file, path.extname(file));
    const outDir = path.join(base, 'out');
    fs.mkdirSync(outDir, { recursive: true });
    output.show(true);
    output.appendLine('Сборка: ' + file);
    const source = file;
    try {
        const png = path.join(outDir, `${stem}.png`);
        await runCli(['render', source, '--base', base, ...exportFlags(document), '-o', png], base);
        output.appendLine(png);
        const vox = path.join(outDir, `${stem}.vox`);
        await runCli(['voxel', source, '--base', base, '-o', vox], base);
        output.appendLine(vox);
        if (path.extname(file).toLowerCase() === '.scene' && !furniture.isOrtho(document.getText())) {
            const tiled = path.join(outDir, `${stem}-tiled`);
            const tiles = vscode.workspace.getConfiguration('isoScene').get('tiledTileLayer');
            const args = ['tiled', source, '--base', base, ...(tiles ? ['--tile-layer'] : []), '-o', tiled];
            const result = await runCli(args, base);
            if (result.stderr) output.appendLine(result.stderr.trim());
            output.appendLine(path.join(tiled, 'scene.tmj'));
        }
        diagnostics.delete(document.uri);
        vscode.window.showInformationMessage('iso-scene: готово, см. ' + outDir);
    } catch (error) {
        showError(document, error.message || error);
        output.appendLine(String(error.message || error));
        vscode.window.showErrorMessage('Ошибка сборки iso-scene. Подробности в выводе Iso Scene.');
    }
}

async function sprites(document) {
    const file = document.uri.fsPath;
    const base = path.dirname(file);
    const stem = path.basename(file, path.extname(file));
    const views = await vscode.window.showQuickPick(
        [
            { label: '4', description: '0°/90°/180°/270°' },
            { label: '8', description: 'шаг 45°' },
            { label: '16', description: 'шаг 22.5°' },
            { label: '2', description: 'перед и зад (0°/180°)' },
            { label: '1', description: 'только 0°' }
        ],
        { title: 'Лист спрайтов: сколько направлений?' }
    );
    if (!views) return;
    const pivot = await vscode.window.showQuickPick(
        [
            { label: 'front', description: 'передний угол следа — ставить на пол / в Tiled' },
            { label: 'center', description: 'центр следа — иконки инвентаря' },
            { label: 'back', description: 'задний угол' },
            { label: 'left', description: 'левый угол' },
            { label: 'right', description: 'правый угол' }
        ],
        { title: 'Лист спрайтов: якорь статических видов' }
    );
    if (!pivot) return;
    const outDir = path.join(base, 'out', `${stem}-sprites`);
    output.show(true);
    output.appendLine('Лист спрайтов: ' + file);
    try {
        // The saved file is passed as is, so `source` in sheet.json names it.
        const result = await runCli([
            'sprites', path.basename(file), '--base', base,
            '--views', views.label, '--pivot', pivot.label,
            ...exportFlags(document), ...furniture.modelScale(file), '--name', stem, '--atlas', '--debug-grid', '-o', outDir
        ], base);
        output.appendLine(result.stdout.trim());
        diagnostics.delete(document.uri);
        const debug = path.join(outDir, `${stem}.debug.png`);
        const preview = fs.existsSync(debug) ? debug : path.join(outDir, `${stem}-1.debug.png`);
        if (fs.existsSync(preview)) {
            await vscode.commands.executeCommand('vscode.open', vscode.Uri.file(preview), vscode.ViewColumn.Beside);
        }
        vscode.window.showInformationMessage('iso-scene: лист спрайтов в ' + outDir);
    } catch (error) {
        showError(document, error.message || error);
        output.appendLine(String(error.message || error));
        vscode.window.showErrorMessage('Ошибка экспорта листа спрайтов. Подробности в выводе Iso Scene.');
    }
}

function isScene(document) {
    return document.languageId === 'iso-scene' && document.uri.scheme === 'file';
}

function hasModels(dir) {
    try {
        if (path.extname(dir) === '.scene' && fs.statSync(dir).isFile()) return true;
        return !furniture.modelFiles(dir).next().done;
    } catch {
        return false;
    }
}

function modelCandidates(base) {
    const configured = vscode.workspace.getConfiguration('isoScene').get('models') || 'objects';
    const folders = (vscode.workspace.workspaceFolders || []).map((folder) => folder.uri.fsPath);
    const candidates = [];
    // A map built by this extension sits in out/<stem>-tiled/. Restore
    // inline declarations (the room shell, for example) from its source.
    const mapDir = path.basename(base);
    if (configured === 'objects' && mapDir.endsWith('-tiled') && path.basename(path.dirname(base)) === 'out') {
        candidates.push(path.resolve(base, '..', '..', mapDir.slice(0, -6) + '.scene'));
    }
    if (path.isAbsolute(configured)) {
        candidates.push(configured);
    } else {
        for (const folder of folders) candidates.push(path.join(folder, configured));
        candidates.push(path.join(base, configured));
    }
    candidates.push(
        path.join(base, 'objects'),
        path.join(base, '..', 'objects'),
        path.join(base, '..', '..', 'objects')
    );
    // Walk up from the map so `game/.../out/map.json` finds the shared
    // `objects/` folder at the repository root without extra settings.
    let dir = path.resolve(base);
    for (let level = 0; level < 6; level += 1) {
        candidates.push(path.join(dir, 'objects'));
        const parent = path.dirname(dir);
        if (parent === dir) break;
        dir = parent;
    }
    return [...new Set(candidates.map((candidate) => path.resolve(candidate)))];
}

async function chooseModels(base) {
    const found = modelCandidates(base).find(hasModels);
    if (found) return found;
    const value = await vscode.window.showInputBox({
        title: 'Tiled → scene · библиотека или исходная сцена',
        prompt: 'Укажите папку с моделями или исходный файл .scene со встроенными объектами.',
        value: modelCandidates(base)[0] || '',
        validateInput: (text) => hasModels(text) ? '' : 'Не найдены модели или исходная сцена'
    });
    return value || undefined;
}

async function importTiled(arg) {
    if (!vscode.workspace.isTrusted) {
        vscode.window.showWarningMessage('Для импорта нужно доверенное рабочее пространство.');
        return;
    }
    let uri = arg instanceof vscode.Uri ? arg : arg?.uri;
    if (!uri) uri = vscode.window.activeTextEditor?.document.uri;
    if (!uri || uri.scheme !== 'file') {
        const picked = await vscode.window.showOpenDialog({
            title: 'Tiled-карта (JSON)',
            filters: { Tiled: ['tmj', 'json'] },
            canSelectMany: false
        });
        if (!picked?.length) return;
        uri = picked[0];
    }
    const source = uri.fsPath;
    const base = path.dirname(source);
    const stem = path.basename(source, path.extname(source));
    const models = await chooseModels(base);
    if (!models) return;
    const layers = vscode.workspace.getConfiguration('isoScene').get('tiledLayers') || 'objects';
    // A map that already lives in `out/` should not get `out/out/...`.
    const parent = path.basename(base).toLowerCase() === 'out' ? base : path.join(base, 'out');
    const outDir = path.join(parent, `${stem}-scene`);
    output.show(true);
    output.appendLine(`Tiled → scene: ${source}`);
    output.appendLine(`модели: ${models}; слои: ${layers}`);
    try {
        const result = await runCli([
            'import-tiled', source, '--models', models, '--layers', layers,
            '--out', outDir, '--name', stem
        ], base);
        output.appendLine(result.stdout.trim());
        const scenePath = path.join(outDir, `${stem}.scene`);
        const document = await vscode.workspace.openTextDocument(scenePath);
        await vscode.window.showTextDocument(document, vscode.ViewColumn.One);
        start(document);
        vscode.window.showInformationMessage('iso-scene: карта импортирована в ' + scenePath);
    } catch (error) {
        const text = String(error.message || error);
        output.appendLine(text);
        vscode.window.showErrorMessage('Не удалось импортировать Tiled-карту: ' + text);
    }
}

function toRange(range) {
    return new vscode.Range(range.start.line, range.start.character, range.end.line, range.end.character);
}

function lspPosition(document, position) {
    return { textDocument: { uri: document.uri.toString() }, position };
}

function openInLsp(document) {
    if (!lsp || !isScene(document)) return;
    lsp.notify('textDocument/didOpen', { textDocument: {
        uri: document.uri.toString(), languageId: 'iso-scene',
        version: document.version, text: document.getText()
    } });
}

async function startLsp() {
    if (!vscode.workspace.isTrusted) return;
    const folder = vscode.workspace.workspaceFolders?.[0];
    const client = new LspClient(cliCandidates(), {
        cwd: folder?.uri.fsPath, rootUri: folder ? folder.uri.toString() : null
    });
    client.on('log', (text) => output.append(text));
    client.on('notification', (method, params) => {
        if (method !== 'textDocument/publishDiagnostics') return;
        diagnostics.set(vscode.Uri.parse(params.uri), params.diagnostics.map((d) => {
            const diagnostic = new vscode.Diagnostic(toRange(d.range), d.message, vscode.DiagnosticSeverity.Error);
            diagnostic.code = d.code;
            diagnostic.source = 'iso-scene';
            return diagnostic;
        }));
    });
    client.on('exit', (code, signal, stopping) => {
        if (lsp !== client) return;
        lsp = undefined;
        if (!stopping) output.appendLine(`iso-scene lsp остановился (${signal || code}); подсказки — встроенные.`);
    });
    try {
        await client.start();
    } catch (error) {
        output.appendLine('iso-scene lsp недоступен (' + error.message + '); подсказки — встроенные. ' +
            'Обнови CLI: cargo install --path crates/scene-cli');
        return;
    }
    lsp = client;
    vscode.workspace.textDocuments.forEach(openInLsp);
    // CLI and extension ship together. Check a manually selected binary
    // once at startup, outside the per-keystroke preview loop.
    const version = require('./package.json').version;
    try {
        const { stdout } = await runCli(['--version'], folder?.uri.fsPath);
        const installed = stdout.trim();
        if (lsp !== client) return;
        output.appendLine(`Расширение ${version}, CLI ${installed}`);
        if (installed !== 'iso-scene ' + version) {
            vscode.window.showWarningMessage(`Версии iso-scene различаются. Расширение ${version}, CLI ${installed}. Проверьте isoScene.executable.`);
        }
    } catch (error) {
        output.appendLine('Не удалось определить версию CLI. ' + error.message);
    }
}

async function restartLsp() {
    const old = lsp;
    lsp = undefined;
    if (old) await old.stop();
    diagnostics.clear();
    await startLsp();
}

function fallbackHover(document, position) {
    const line = document.lineAt(position.line).text;
    const match = /^\s*(box|cyl|sphere|slantbox|slantcyl|ramp|decal|object|use|merge|place)\b/i.exec(line);
    if (!match) return;
    let key = match[1].toLowerCase();
    if (key === 'box' && /^\s*box\s+from\b/i.test(line)) key = 'box from';
    const start = match.index + match[0].search(/\S/);
    const end = start + match[1].length;
    if (position.character < start || position.character >= end) return;
    const entry = figureHelp[key];
    if (!entry) return;
    const md = new vscode.MarkdownString();
    md.appendCodeblock(entry.signature, 'text');
    md.appendMarkdown('\n' + entry.description);
    return new vscode.Hover(md, new vscode.Range(position.line, start, position.line, end));
}

function fallbackCompletion(document, position) {
    const before = document.lineAt(position.line).text.slice(0, position.character);
    if (!/^\s*[a-z]*$/i.test(before)) return;
    return Object.entries(figureHelp).map(([name, entry]) => {
        const item = new vscode.CompletionItem(name, vscode.CompletionItemKind.Snippet);
        item.detail = entry.signature;
        item.documentation = new vscode.MarkdownString(entry.description);
        item.insertText = new vscode.SnippetString(entry.snippet);
        return item;
    });
}

function activate(context) {
    workspaceState = context.workspaceState;
    const saved = workspaceState?.get('appearance');
    if (validAppearance(saved)) ({ style, palette } = saved);
    diagnostics = vscode.languages.createDiagnosticCollection('iso-scene');
    output = vscode.window.createOutputChannel('Iso Scene');
    status = vscode.window.createStatusBarItem(vscode.StatusBarAlignment.Right, 50);
    status.text = '$(eye) Scene';
    status.command = 'isoScene.preview';

    const selector = { language: 'iso-scene', scheme: 'file' };

    const hover = vscode.languages.registerHoverProvider(selector, {
        async provideHover(document, position) {
            if (!lsp) return fallbackHover(document, position);
            const result = await lsp.request('textDocument/hover', lspPosition(document, position));
            if (!result) return;
            return new vscode.Hover(new vscode.MarkdownString(result.contents.value),
                result.range ? toRange(result.range) : undefined);
        }
    });

    const completion = vscode.languages.registerCompletionItemProvider(selector, {
        async provideCompletionItems(document, position) {
            if (!lsp) return fallbackCompletion(document, position);
            const items = await lsp.request('textDocument/completion', lspPosition(document, position));
            return (items || []).map((entry) => {
                const item = new vscode.CompletionItem(entry.label, Math.max(0, (entry.kind || 1) - 1));
                item.detail = entry.detail;
                if (entry.insertText) {
                    item.insertText = entry.insertTextFormat === 2
                        ? new vscode.SnippetString(entry.insertText) : entry.insertText;
                }
                return item;
            });
        }
    }, ' ');

    const definition = vscode.languages.registerDefinitionProvider(selector, {
        async provideDefinition(document, position) {
            if (!lsp) return;
            const result = await lsp.request('textDocument/definition', lspPosition(document, position));
            return result ? new vscode.Location(vscode.Uri.parse(result.uri), toRange(result.range)) : undefined;
        }
    });

    const symbols = vscode.languages.registerDocumentSymbolProvider(selector, {
        async provideDocumentSymbols(document) {
            if (!lsp) return;
            const result = await lsp.request('textDocument/documentSymbol',
                { textDocument: { uri: document.uri.toString() } });
            return (result || []).map((symbol) => new vscode.DocumentSymbol(symbol.name, symbol.detail || '',
                Math.max(0, symbol.kind - 1), toRange(symbol.range), toRange(symbol.selectionRange)));
        }
    });

    startLsp();
    require('./layout_editor').register(vscode, context, (args, cwd, signal) => runCli(args, cwd, undefined, signal));

    context.subscriptions.push(
        hover, completion, definition, symbols, diagnostics, status, output,
        vscode.workspace.onDidOpenTextDocument(openInLsp),
        vscode.workspace.onDidCloseTextDocument((document) => {
            if (!lsp || !isScene(document)) return;
            lsp.notify('textDocument/didClose', { textDocument: { uri: document.uri.toString() } });
        }),
        vscode.workspace.onDidSaveTextDocument((document) => {
            if (!lsp || !isScene(document)) return;
            lsp.notify('textDocument/didSave', { textDocument: { uri: document.uri.toString() } });
        }),
        vscode.workspace.onDidGrantWorkspaceTrust(() => { if (!lsp) startLsp(); }),
        vscode.commands.registerCommand('isoScene.preview', () => {
            const doc = vscode.window.activeTextEditor?.document || current;
            if (doc?.languageId === 'iso-scene') start(doc);
        }),
        vscode.commands.registerCommand('isoScene.build', async () => {
            const doc = vscode.window.activeTextEditor?.document || current;
            if (!doc || doc.languageId !== 'iso-scene') return;
            if (!vscode.workspace.isTrusted) {
                vscode.window.showWarningMessage('Для сборки нужно доверенное рабочее пространство.');
                return;
            }
            if (doc.isDirty && !await doc.save()) return;
            return build(doc);
        }),
        vscode.commands.registerCommand('isoScene.sprites', async () => {
            const doc = vscode.window.activeTextEditor?.document || current;
            if (!doc || doc.languageId !== 'iso-scene') return;
            if (!vscode.workspace.isTrusted) {
                vscode.window.showWarningMessage('Для экспорта нужно доверенное рабочее пространство.');
                return;
            }
            const ext = path.extname(doc.uri.fsPath).toLowerCase();
            if (ext !== '.scene' && ext !== '.model') {
                vscode.window.showWarningMessage('Лист спрайтов строится из .scene или .model.');
                return;
            }
            if (doc.isDirty && !await doc.save()) return;
            sprites(doc);
        }),
        vscode.commands.registerCommand('isoScene.importTiled', importTiled),
        vscode.workspace.onDidChangeTextDocument((e) => {
            if (lsp && isScene(e.document) && e.contentChanges.length > 0) {
                lsp.notify('textDocument/didChange', {
                    textDocument: { uri: e.document.uri.toString(), version: e.document.version },
                    contentChanges: [{ text: e.document.getText() }]
                });
            }
            if (current && e.document === current && panel) schedule(current);
        }),
        vscode.workspace.onDidChangeConfiguration((e) => {
            if (e.affectsConfiguration('isoScene.executable')) restartLsp();
            if (e.affectsConfiguration('isoScene') && panel) schedule(current);
        }),
        vscode.window.onDidChangeActiveTextEditor((e) => {
            if (e?.document.languageId === 'iso-scene') {
                status.show();
                if (panel && e.document !== current) {
                    current = e.document;
                    schedule(current);
                }
            } else {
                status.hide();
            }
        })
    );
    if (vscode.window.activeTextEditor?.document.languageId === 'iso-scene') status.show();
}

function deactivate() {
    ++version;
    previewProcess?.kill();
    clearTimeout(timer);
    const client = lsp;
    lsp = undefined;
    return client ? client.stop() : undefined;
}

module.exports = { activate, deactivate };
