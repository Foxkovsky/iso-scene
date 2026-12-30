'use strict';
// The extension's LSP glue against a fake `vscode` module and the real
// `iso-scene lsp`. It cannot replace a run in VS Code, but it catches broken
// wiring: events that do not reach the server, results not converted.
const test = require('node:test');
const assert = require('node:assert');
const fs = require('fs');
const os = require('os');
const path = require('path');
const Module = require('module');
const { pathToFileURL, fileURLToPath } = require('url');

const repo = path.resolve(__dirname, '..', '..', '..');
const cli = process.env.ISO_SCENE || ['release', 'debug']
    .map((profile) => path.join(repo, 'target', profile, 'iso-scene'))
    .find((file) => fs.existsSync(file));

function fakeVscode(dir) {
    const listeners = {};
    const on = (name) => (listener) => {
        (listeners[name] ||= []).push(listener);
        return { dispose() {} };
    };
    const commands = {};
    const providers = {};
    const diagnostics = new Map();
    class Range {
        constructor(sl, sc, el, ec) { Object.assign(this, { sl, sc, el, ec }); }
    }
    class Uri {
        constructor(text) { this.text = text; this.scheme = 'file'; this.fsPath = fileURLToPath(text); }
        toString() { return this.text; }
        static parse(text) { return new Uri(text); }
        static file(file) { return new Uri(pathToFileURL(file).toString()); }
    }
    class MarkdownString {
        constructor(value = '') { this.value = value; }
        appendCodeblock(code) { this.value += code; }
        appendMarkdown(text) { this.value += text; }
    }
    const vscode = {
        Range, Uri, MarkdownString,
        Diagnostic: class { constructor(range, message, severity) { Object.assign(this, { range, message, severity }); } },
        DiagnosticSeverity: { Error: 0 },
        Hover: class { constructor(contents, range) { Object.assign(this, { contents, range }); } },
        CompletionItem: class { constructor(label, kind) { Object.assign(this, { label, kind }); } },
        CompletionItemKind: { Snippet: 14 },
        SnippetString: class { constructor(value) { this.value = value; } },
        Location: class { constructor(uri, range) { Object.assign(this, { uri, range }); } },
        DocumentSymbol: class { constructor(name, detail, kind, range, selectionRange) { Object.assign(this, { name, detail, kind, range, selectionRange }); } },
        StatusBarAlignment: { Right: 2 },
        ViewColumn: { Beside: -2 },
        workspace: {
            isTrusted: true,
            workspaceFolders: [{ uri: Uri.file(dir) }],
            textDocuments: [],
            getConfiguration: () => ({ get: (key) => (key === 'executable' ? cli : undefined) }),
            onDidOpenTextDocument: on('open'),
            onDidCloseTextDocument: on('close'),
            onDidSaveTextDocument: on('save'),
            onDidChangeTextDocument: on('change'),
            onDidChangeConfiguration: on('config'),
            onDidGrantWorkspaceTrust: on('trust')
        },
        languages: {
            createDiagnosticCollection: () => ({
                set: (uri, list) => diagnostics.set(uri.toString(), list),
                delete: (uri) => diagnostics.delete(uri.toString()),
                clear: () => diagnostics.clear(),
                dispose() {}
            }),
            registerHoverProvider: (_, provider) => { providers.hover = provider; },
            registerCompletionItemProvider: (_, provider) => { providers.completion = provider; },
            registerDefinitionProvider: (_, provider) => { providers.definition = provider; },
            registerDocumentSymbolProvider: (_, provider) => { providers.symbols = provider; }
        },
        window: {
            createOutputChannel: () => ({ append() {}, appendLine() {}, show() {}, dispose() {} }),
            createStatusBarItem: () => ({ show() {}, hide() {}, dispose() {} }),
            onDidChangeActiveTextEditor: on('editor'),
            activeTextEditor: undefined
        },
        commands: { registerCommand: (id, command) => {
            commands[id] = command;
            return { dispose() {} };
        } }
    };
    return { vscode, listeners, providers, diagnostics, commands };
}

function document(file, text, version = 1) {
    return {
        languageId: 'iso-scene',
        uri: { scheme: 'file', fsPath: file, toString: () => pathToFileURL(file).toString() },
        version,
        getText: () => text
    };
}

async function until(check) {
    for (let i = 0; i < 200; i += 1) {
        const value = check();
        if (value) return value;
        await new Promise((resolve) => setTimeout(resolve, 10));
    }
    throw new Error('timed out');
}

test('the extension forwards documents to iso-scene lsp and converts its answers', { skip: !cli }, async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'iso-scene-ext-'));
    fs.writeFileSync(path.join(dir, 'desk.model'),
        'version 1;\nobject desk (5, 2) {\n    box at (0, 0, 0) size (w, d, 1);\n}\n');
    const file = path.join(dir, 'room.scene');
    const fake = fakeVscode(dir);
    const resolve = Module._resolveFilename;
    Module._resolveFilename = function (request, ...rest) {
        return request === 'vscode' ? 'vscode' : resolve.call(this, request, ...rest);
    };
    require.cache.vscode = { id: 'vscode', filename: 'vscode', loaded: true, exports: fake.vscode };
    const extension = require('../extension');
    const state = new Map([['appearance', { style: 'maquette', palette: 128 }]]);
    extension.activate({ subscriptions: [], workspaceState: {
        get: key => state.get(key), update: (key, value) => state.set(key, value)
    } });
    try {
        await check(fake, dir, file);
        await checkPreview(fake, state, file);
    } finally {
        // Stop the server even when a check fails, or the test never ends.
        await extension.deactivate();
        Module._resolveFilename = resolve;
        fs.rmSync(dir, { recursive: true, force: true });
    }
});

async function check(fake, dir, file) {
    const uri = pathToFileURL(file).toString();
    const broken = document(file, 'version 1;\ninclude "desk.model";\nrender iso; scale 8;\nplace sofa at (0, 0, 0);\n');
    // The client starts asynchronously; open the document once it runs.
    await until(() => {
        fake.listeners.open.forEach((listener) => listener(broken));
        return fake.diagnostics.get(uri);
    });
    const [problem] = fake.diagnostics.get(uri);
    assert.strictEqual(problem.code, 'E0301');
    assert.strictEqual(problem.range.sl, 3);

    const fixed = document(file, 'version 1;\ninclude "desk.model";\nrender iso; scale 8;\nplace desk at (0, 0, 0);\n', 2);
    fake.listeners.change.forEach((listener) => listener({ document: fixed, contentChanges: [{}] }));
    await until(() => fake.diagnostics.get(uri)?.length === 0);

    const position = { line: 3, character: 7 };
    const hover = await fake.providers.hover.provideHover(fixed, position);
    assert.match(hover.contents.value, /object desk \(5, 2\)/);
    const location = await fake.providers.definition.provideDefinition(fixed, position);
    assert.ok(location.uri.toString().endsWith('/desk.model'));
    assert.strictEqual(location.range.sl, 1);
    const items = await fake.providers.completion.provideCompletionItems(fixed, { line: 3, character: 0 });
    const box = items.find((item) => item.label === 'box');
    assert.ok(box.insertText.value.startsWith('box at ('));
    // VS Code asks for the symbols of open documents only.
    const model = document(path.join(dir, 'desk.model'), fs.readFileSync(path.join(dir, 'desk.model'), 'utf8'));
    fake.listeners.open.forEach((listener) => listener(model));
    const symbols = await fake.providers.symbols.provideDocumentSymbols(model);
    assert.deepStrictEqual(symbols.map((symbol) => [symbol.name, symbol.detail]), [['desk', 'object desk (5, 2)']]);
    assert.strictEqual(symbols[0].selectionRange.sl, 1);
}

async function checkPreview(fake, state, file) {
    const { vscode, commands } = fake;
    const renders = [];
    let receive, close;
    const webview = {
        asWebviewUri: uri => uri,
        onDidReceiveMessage: handler => { receive = handler; },
        postMessage: message => { if (message.type === 'render') renders.push(message); }
    };
    vscode.window.createWebviewPanel = () => ({
        webview, onDidDispose: handler => { close = handler; }
    });
    const text = 'version 1; include "desk.model"; render iso; scale 8; place desk at (0,0,0);';
    vscode.window.activeTextEditor = { document: document(file, text) };
    commands['isoScene.preview']();
    try {
        assert.match(webview.html, /<body data-style="maquette" data-palette="128">/);
        await receive({ type: 'ready' });
        const smooth = await until(() => renders.shift());
        assert.strictEqual(smooth.images.length, 4);
        assert.match(webview.html, /data-style="loft">Loft/);
        await receive({ type: 'appearance', style: 'loft', palette: 128 });
        const loft = await until(() => renders.shift());
        assert.strictEqual(loft.images.length, 4);
        assert.notDeepStrictEqual(loft.images, smooth.images);
        assert.deepStrictEqual(state.get('appearance'), { style: 'loft', palette: 128 });
        await receive({ type: 'appearance', style: 'pixel-art', palette: 32 });
        const pixel = await until(() => renders.shift());
        assert.notDeepStrictEqual(pixel.images, smooth.images);
        assert.notDeepStrictEqual(pixel.images, loft.images);
        await receive({ type: 'appearance', style: 'pixel-art', palette: 128 });
        const extended = await until(() => renders.shift());
        assert.notDeepStrictEqual(pixel.images, extended.images);
        await receive({ type: 'appearance', style: 'pixel-art', palette: 5 });
        assert.deepStrictEqual(state.get('appearance'), { style: 'pixel-art', palette: 128 });
        await receive({ type: 'tab', tab: 'map' });
        const mapped = await until(() => renders.shift());
        assert.strictEqual(mapped.sheets[0].manifest.sprites.length, 4);
        await receive({ type: 'appearance', style: 'maquette', palette: 128 });
        const changed = await until(() => renders.shift());
        assert.notDeepStrictEqual(changed.sheets[0].images, mapped.sheets[0].images);
    } finally { close(); }
}

test('the extension and the installed build have the same version', { skip: !cli }, () => {
    const expected = require('../package.json').version;
    const version = require('node:child_process').execFileSync(cli, ['--version'], {encoding: 'utf8'});
    assert.strictEqual(version.trim(), 'iso-scene ' + expected);
});

test('the model catalogue includes nested rooms and ignores build output', () => {
    const root = fs.mkdtempSync(path.join(os.tmpdir(), 'iso-library-'));
    try {
        for (const name of ['shared/character', 'stankin/student/student', 'old/test', 'out/test', '.git/test']) {
            const file = path.join(root, 'objects', name + '.model');
            fs.mkdirSync(path.dirname(file), {recursive: true});
            fs.writeFileSync(file, 'version 1;');
        }
        const { library } = require('../furniture');
        assert.deepStrictEqual(library(path.join(root, 'room.scene'), []).entries,
            ['shared/character.model','stankin/student/student.model']);
    } finally { fs.rmSync(root, {recursive: true, force: true}); }
});

test('blood filter flags require both workspace trust and explicit setting', () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'iso-trust-'));
    const resolve = Module._resolveFilename;
    const settings = { trustBloodFilters: false, bloodFilters: ['filters/patina.blood'], bloodFilterParams: ['rust=0.4'] };
    const mockVscode = {
        workspace: {
            isTrusted: true,
            workspaceFolders: [{ uri: { fsPath: dir } }],
            getConfiguration: () => ({ get: (key) => settings[key] })
        }
    };
    Module._resolveFilename = function (request, ...rest) {
        return request === 'vscode' ? 'vscode' : resolve.call(this, request, ...rest);
    };
    delete require.cache[require.resolve('../extension')];
    require.cache.vscode = { id: 'vscode', filename: 'vscode', loaded: true, exports: mockVscode };
    try {
        const { filterFlags } = require('../extension');
        // Default trustBloodFilters=false must never pass --filter.
        assert.deepStrictEqual(filterFlags(dir), []);
        // Untrusted workspace must never pass --filter even if setting is true.
        settings.trustBloodFilters = true;
        mockVscode.workspace.isTrusted = false;
        assert.deepStrictEqual(filterFlags(dir), []);
        // Both trusted workspace and explicit opt-in pass --trust-filters + --filter + --filter-param.
        mockVscode.workspace.isTrusted = true;
        assert.deepStrictEqual(filterFlags(dir), [
            '--trust-filters',
            '--filter', path.resolve(dir, 'filters/patina.blood'),
            '--filter-param', 'rust=0.4'
        ]);
    } finally {
        delete require.cache[require.resolve('../extension')];
        delete require.cache.vscode;
        Module._resolveFilename = resolve;
        fs.rmSync(dir, { recursive: true, force: true });
    }
});
