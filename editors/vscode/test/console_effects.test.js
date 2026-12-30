'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');
const cp = require('node:child_process');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');

const fx = require('../console_effects');
const { PreviewClient } = require('../preview_client');

const repo = path.resolve(__dirname, '..', '..', '..');
const cli = process.env.ISO_SCENE || ['release', 'debug']
    .map((profile) => path.join(repo, 'target', profile, 'iso-scene'))
    .find((file) => fs.existsSync(file));

function bloodAvailable() {
    const cap = JSON.parse(cp.execFileSync(cli, ['capabilities', '--json'], { encoding: 'utf8' }));
    const available = cap.extensions.blood_filters.available;
    assert.equal(typeof available, 'boolean');
    return available;
}

test('logarithmic cells mapping preserves exact bounds, anchors and defaults', () => {
    assert.deepEqual(fx.DEFAULT_CONSOLE, { enabled: false, cells: 8, dither: 63, mix: 100 });
    for (const exact of [0.125, 1, 4, 8, 96]) {
        assert.equal(fx.clampCells(exact), exact);
        assert.equal(fx.clampCells(String(exact)), exact);
    }
    assert.equal(fx.clampCells('0,125'), 0.125);
    assert.equal(fx.clampCells(0.01), 0.125);
    assert.equal(fx.clampCells(999), 96);
    assert.equal(fx.clampPercent(-5, 63), 0);
    assert.equal(fx.clampPercent(120, 63), 100);
    assert.equal(fx.clampPercent(63.4, 63), 63);

    assert.equal(fx.cellsToSlider(0.125), 0);
    assert.equal(fx.cellsToSlider(96), 1000);
    assert.equal(fx.sliderToCells(0), 0.125);
    assert.equal(fx.sliderToCells(1000), 96);
    // Midpoint on a log scale is geometric mean sqrt(0.125 * 96) = sqrt(12) ~= 3.464
    const mid = fx.sliderToCells(500);
    assert.ok(mid > 3.3 && mid < 3.6, `expected log midpoint ~3.46, got ${mid}`);
});

test('bundledConsolePath resolves from extension/repo and never from user project', () => {
    const fakeProject = fs.mkdtempSync(path.join(os.tmpdir(), 'iso-proj-shadow-'));
    try {
        fs.mkdirSync(path.join(fakeProject, 'filters'), { recursive: true });
        const decoy = path.join(fakeProject, 'filters', 'console.blood');
        fs.writeFileSync(decoy, '// attacker decoy');
        const resolved = fx.bundledConsolePath(path.resolve(__dirname, '..'));
        assert.ok(resolved && fs.existsSync(resolved), 'bundled console.blood should exist');
        assert.notEqual(path.resolve(resolved), path.resolve(decoy));

        // When packaged inside an extension dir, prefers <ext>/filters/console.blood.
        const fakeExt = fs.mkdtempSync(path.join(os.tmpdir(), 'iso-ext-pack-'));
        try {
            fs.mkdirSync(path.join(fakeExt, 'filters'), { recursive: true });
            const packed = path.join(fakeExt, 'filters', 'console.blood');
            fs.writeFileSync(packed, '// bundled');
            assert.equal(fx.bundledConsolePath(fakeExt), packed);
        } finally {
            fs.rmSync(fakeExt, { recursive: true, force: true });
        }
    } finally {
        fs.rmSync(fakeProject, { recursive: true, force: true });
    }
});

test('unified filter pipeline enforces trust, blood availability, param order, no duplicates, mix=0 bypass and ortho preservation', () => {
    const consolePath = fx.bundledConsolePath(path.resolve(__dirname, '..'));
    assert.ok(consolePath);
    const root = '/tmp/proj';

    // 1. Untrusted workspace -> blocked with message, no flags.
    const untrusted = fx.buildFilterPipeline({
        workspaceTrusted: false,
        trustBloodFilters: true,
        bloodAvailable: true,
        consoleState: { enabled: true, cells: 8, dither: 63, mix: 100 },
        consolePath
    });
    assert.deepEqual(untrusted.cliFlags, []);
    assert.equal(untrusted.consoleAvailable, false);
    assert.match(untrusted.consoleBlockedReason, /Workspace Trust/i);

    // 2. Trust setting off -> blocked with message, no flags.
    const noOptIn = fx.buildFilterPipeline({
        workspaceTrusted: true,
        trustBloodFilters: false,
        bloodAvailable: true,
        consoleState: { enabled: true, cells: 8, dither: 63, mix: 100 },
        consolePath
    });
    assert.deepEqual(noOptIn.cliFlags, []);
    assert.equal(noOptIn.consoleAvailable, false);
    assert.match(noOptIn.consoleBlockedReason, /trustBloodFilters/);

    // 3. Blood missing -> blocked with message, base view stays usable.
    const noBlood = fx.buildFilterPipeline({
        workspaceTrusted: true,
        trustBloodFilters: true,
        bloodAvailable: false,
        consoleState: { enabled: true, cells: 8, dither: 63, mix: 100 },
        consolePath
    });
    assert.deepEqual(noBlood.cliFlags, []);
    assert.equal(noBlood.consoleAvailable, false);
    assert.match(noBlood.consoleBlockedReason, /Blood/i);

    // 4. Trusted + other filters + Console -> preserves order and binds each --filter-param to its --filter!
    const chained = fx.buildFilterPipeline({
        workspaceTrusted: true,
        trustBloodFilters: true,
        bloodAvailable: true,
        configuredFilters: ['filters/patina.blood'],
        configuredParams: ['rust=0.35', 'seed=42'],
        workspaceRoot: root,
        consoleState: { enabled: true, cells: 4, dither: 63, mix: 80 },
        consolePath
    });
    assert.equal(chained.consoleActive, true);
    assert.deepEqual(chained.cliFlags, [
        '--trust-filters',
        '--filter', path.resolve(root, 'filters/patina.blood'),
        '--filter-param', 'rust=0.35',
        '--filter-param', 'seed=42',
        '--filter', consolePath,
        '--filter-param', 'cells=4',
        '--filter-param', 'dither=0.63',
        '--filter-param', 'mix=0.8'
    ]);

    // 5. Never adds Console twice when user already listed console.blood in bloodFilters.
    const noDup = fx.buildFilterPipeline({
        workspaceTrusted: true,
        trustBloodFilters: true,
        bloodAvailable: true,
        configuredFilters: ['filters/patina.blood', consolePath],
        workspaceRoot: root,
        consoleState: { enabled: true, cells: 12, dither: 50, mix: 100 },
        consolePath
    });
    assert.equal(noDup.stages.length, 2);
    assert.equal(noDup.cliFlags.filter((f) => f === '--filter').length, 2);

    // 6. mix=0 and holdOriginal truly bypass Console while keeping other filters.
    for (const override of [{ consoleState: { enabled: true, cells: 8, dither: 63, mix: 0 } }, { holdOriginal: true }]) {
        const bypassed = fx.buildFilterPipeline({
            workspaceTrusted: true,
            trustBloodFilters: true,
            bloodAvailable: true,
            configuredFilters: ['filters/patina.blood'],
            workspaceRoot: root,
            consoleState: { enabled: true, cells: 8, dither: 63, mix: 100 },
            consolePath,
            ...override
        });
        assert.equal(bypassed.consoleActive, false);
        assert.equal(bypassed.stages.length, 1);
        assert.equal(bypassed.stages[0].path, path.resolve(root, 'filters/patina.blood'));
    }

    // 7. Ortho exports are never modified by Console or Blood filters.
    const ortho = fx.buildFilterPipeline({
        workspaceTrusted: true,
        trustBloodFilters: true,
        bloodAvailable: true,
        configuredFilters: ['filters/patina.blood'],
        consoleState: { enabled: true, cells: 8, dither: 63, mix: 100 },
        consolePath,
        isOrtho: true
    });
    assert.deepEqual(ortho.cliFlags, []);
    assert.deepEqual(ortho.stages, []);
});

test('ConsoleStore persists per-document settings and syncs listeners', () => {
    const backed = new Map();
    const ws = { get: (k) => backed.get(k), update: (k, v) => { backed.set(k, v); return Promise.resolve(); } };
    const store = new fx.ConsoleStore(ws);
    const events = [];
    store.on('change', (doc, st, origin) => events.push({ doc, st, origin }));

    store.set('file:///a.scene', { enabled: true, cells: 16, dither: 40, mix: 75 }, 'preview');
    assert.deepEqual(store.get('file:///a.scene'), { enabled: true, cells: 16, dither: 40, mix: 75 });
    assert.deepEqual(store.get('file:///b.scene'), fx.DEFAULT_CONSOLE);
    assert.equal(events.length, 1);
    assert.equal(events[0].origin, 'preview');

    // Reset restores defaults while preserving enabled state.
    store.reset('file:///a.scene', 'layout');
    assert.deepEqual(store.get('file:///a.scene'), { enabled: true, cells: 8, dither: 63, mix: 100 });

    // Re-loading from workspaceState restores the saved per-doc state.
    const reloaded = new fx.ConsoleStore(ws);
    assert.deepEqual(reloaded.get('file:///a.scene'), { enabled: true, cells: 8, dither: 63, mix: 100 });
});

test('LiveScheduler coalesces rapid sweeps and never rolls back to stale responses', async () => {
    const applied = [];
    const resolvers = [];
    const scheduler = new fx.LiveScheduler(
        (payload) => new Promise((resolve) => {
            resolvers.push({ payload, resolve });
        }),
        (res) => applied.push(res)
    );

    // Rapid min -> max -> min sweep while first request is still in-flight.
    scheduler.enqueue({ cells: 0.125 });
    scheduler.enqueue({ cells: 4 });
    scheduler.enqueue({ cells: 96 });
    scheduler.enqueue({ cells: 2 });
    scheduler.enqueue({ cells: 0.5 });

    // Only the first request started; intermediate 4, 96, 2 were coalesced away, leaving 0.5 pending!
    assert.equal(resolvers.length, 1);
    assert.equal(resolvers[0].payload.cells, 0.125);
    resolvers.shift().resolve(0.125);
    await new Promise((r) => setTimeout(r, 5));

    assert.equal(resolvers.length, 1);
    assert.equal(resolvers[0].payload.cells, 0.5);
    resolvers.shift().resolve(0.5);
    await new Promise((r) => setTimeout(r, 5));

    assert.deepEqual(applied, [0.125, 0.5]);

    // Explicit invalidation while a request is in-flight drops the late response.
    scheduler.enqueue({ cells: 32 });
    assert.equal(resolvers.length, 1);
    scheduler.invalidate();
    resolvers.shift().resolve(32);
    await new Promise((r) => setTimeout(r, 5));
    assert.deepEqual(applied, [0.125, 0.5]);
    scheduler.dispose();
});

test('PreviewClient reuses warm console.blood without recompiling on parameter changes', { skip: !cli }, async (t) => {
    if (!bloodAvailable()) return t.skip('Requires the optional Blood compiler');
    const consolePath = fx.bundledConsolePath(path.resolve(__dirname, '..'));
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'iso-prev-client-'));
    const client = new PreviewClient(() => [cli], () => true);
    try {
        const scene = 'version 1;\nobject box1 (2, 2) { box at (0,0,0) size (2,2,1.5) material wood_oak; }\nrender iso; scale 12; place box1 at (0,0,0);\n';
        const r1 = await client.render({
            doc_id: 'doc1', source: scene, ext: 'scene', base: dir, root: dir,
            style: 'pixel', rotate: 0, include_layout: true, quality: 'final',
            filters: [{ path: consolePath, params: [['cells', '8'], ['dither', '0.63'], ['mix', '1']] }]
        });
        assert.equal(r1.ok, true);
        assert.ok(r1.png_base64 && r1.layout && Array.isArray(r1.origin));

        const r2 = await client.render({
            doc_id: 'doc1', source: scene, ext: 'scene', base: dir, root: dir,
            style: 'pixel', rotate: 0, include_layout: true, quality: 'draft',
            filters: [{ path: consolePath, params: [['cells', '24'], ['dither', '0.2'], ['mix', '0.75']] }]
        });
        assert.equal(r2.ok, true);
        assert.equal(r2.base_cache_hit, true);
        assert.equal(r2.filter_cache_hit, true);
        assert.equal(r2.compile_ms, 0);
        assert.deepEqual(r2.origin, r1.origin);
        assert.notEqual(r2.png_base64, r1.png_base64);

        const closed = await client.closeDoc('doc1');
        assert.equal(closed.cache_bytes, 0);
    } finally {
        client.dispose();
        fs.rmSync(dir, { recursive: true, force: true });
    }
});

test('PreviewClient reuses resolved fallback CLI on same PID and isolates restarts/late close', { skip: !cli }, async () => {
    const missing = path.resolve(repo, 'missing-cli-regression-check');
    let candidates = [missing, cli];
    let trusted = false;
    const client = new PreviewClient(() => candidates, () => trusted);
    try {
        // 1. Three requests with a leading missing candidate must stay on ONE PID without SIGTERM.
        const pids = [];
        for (let i = 0; i < 3; i++) {
            const resp = await client.request({ op: 'clear' });
            assert.equal(resp.ok, true);
            pids.push(client.child?.pid);
        }
        assert.ok(pids[0], 'fallback worker must have a PID');
        assert.equal(pids[1], pids[0], `second request respawned PID ${pids[0]} -> ${pids[1]}`);
        assert.equal(pids[2], pids[0], `third request respawned PID ${pids[0]} -> ${pids[2]}`);

        // 2. Changing trust restarts cleanly onto a new PID and does not fail new requests.
        const pidBeforeTrust = client.child.pid;
        trusted = true;
        const afterTrust1 = await client.request({ op: 'status' });
        assert.equal(afterTrust1.ok, true);
        assert.equal(afterTrust1.trust_filters, true);
        const pidAfterTrust = client.child.pid;
        assert.notEqual(pidAfterTrust, pidBeforeTrust);
        const afterTrust2 = await client.request({ op: 'status' });
        assert.equal(afterTrust2.ok, true);
        assert.equal(client.child.pid, pidAfterTrust);

        // 3. Changing configured candidates restarts cleanly onto a new PID and keeps reusing it.
        candidates = [cli];
        const afterCfg1 = await client.request({ op: 'status' });
        assert.equal(afterCfg1.ok, true);
        const pidAfterCfg = client.child.pid;
        assert.notEqual(pidAfterCfg, pidAfterTrust);
        const afterCfg2 = await client.request({ op: 'clear' });
        assert.equal(afterCfg2.ok, true);
        assert.equal(client.child.pid, pidAfterCfg);

        // 4. Late stdout/close/error events from an old process must not touch new process state or pending requests.
        const oldChild = client.child;
        let resolveHold;
        const oldCloseEmitted = new Promise((resolve) => { resolveHold = resolve; });
        candidates = [missing, cli];
        // Trigger restart by sending a request under the new candidate list; immediately fire stale
        // events on oldChild while the new request is in flight.
        const inFlight = client.request({ op: 'status' });
        oldChild.stdout.emit('data', '{"id":999999,"ok":false,"error":"stale"}\n');
        oldChild.emit('close', 0, 'SIGTERM');
        resolveHold();
        await oldCloseEmitted;
        const fresh = await inFlight;
        assert.equal(fresh.ok, true);
        assert.ok(client.child && client.child !== oldChild);
        const followUp = await client.request({ op: 'clear' });
        assert.equal(followUp.ok, true);
    } finally {
        client.dispose();
    }
});

test('same-named project filters/console.blood is isolated from built-in Console panel, while symlinks to built-in deduplicate', () => {
    const consolePath = fx.bundledConsolePath(path.resolve(__dirname, '..'));
    assert.ok(consolePath && fs.existsSync(consolePath));
    const proj = fs.mkdtempSync(path.join(os.tmpdir(), 'iso-console-path-iso-'));
    try {
        fs.mkdirSync(path.join(proj, 'filters'), { recursive: true });
        const userConsole = path.join(proj, 'filters', 'console.blood');
        const userPatina = path.join(proj, 'filters', 'patina.blood');
        const symlinkToBuiltin = path.join(proj, 'filters', 'builtin-link.blood');
        fs.writeFileSync(userConsole, '// user custom filter named console.blood\n');
        fs.writeFileSync(userPatina, '// user patina\n');
        fs.symlinkSync(consolePath, symlinkToBuiltin);

        const baseOpts = {
            workspaceTrusted: true,
            trustBloodFilters: true,
            bloodAvailable: true,
            configuredFilters: ['filters/patina.blood', 'filters/console.blood'],
            configuredParams: ['strength=0.42'],
            workspaceRoot: proj,
            baseDir: proj,
            consolePath
        };

        // 1. Panel OFF -> preserves project's filters/console.blood and its params untouched.
        const off = fx.buildFilterPipeline({
            ...baseOpts,
            consoleState: { enabled: false, cells: 8, dither: 63, mix: 100 }
        });
        assert.equal(off.consoleActive, false);
        assert.deepEqual(off.stages, [
            { path: userPatina, params: [] },
            { path: userConsole, params: [['strength', '0.42']] }
        ]);

        // 2. Panel ON -> keeps project's filters/console.blood untouched in place AND appends built-in Console.
        const on = fx.buildFilterPipeline({
            ...baseOpts,
            consoleState: { enabled: true, cells: 4, dither: 25, mix: 80 }
        });
        assert.equal(on.consoleActive, true);
        assert.deepEqual(on.stages, [
            { path: userPatina, params: [] },
            { path: userConsole, params: [['strength', '0.42']] },
            { path: consolePath, params: [['cells', '4'], ['dither', '0.25'], ['mix', '0.8']] }
        ]);
        assert.deepEqual(on.cliFlags, [
            '--trust-filters',
            '--filter', userPatina,
            '--filter', userConsole,
            '--filter-param', 'strength=0.42',
            '--filter', consolePath,
            '--filter-param', 'cells=4',
            '--filter-param', 'dither=0.25',
            '--filter-param', 'mix=0.8'
        ]);

        // 3. Panel at mix=0% -> MUST match panel OFF identically (never drops project's filters/console.blood!).
        const zero = fx.buildFilterPipeline({
            ...baseOpts,
            consoleState: { enabled: true, cells: 4, dither: 25, mix: 0 }
        });
        assert.equal(zero.consoleActive, false);
        assert.deepEqual(zero.stages, off.stages);
        assert.deepEqual(zero.cliFlags, off.cliFlags);

        // 4. Holding "Показать оригинал" -> MUST match panel OFF identically (keeps user chain, bypasses only built-in Console).
        const held = fx.buildFilterPipeline({
            ...baseOpts,
            consoleState: { enabled: true, cells: 4, dither: 25, mix: 80 },
            holdOriginal: true
        });
        assert.equal(held.consoleActive, false);
        assert.deepEqual(held.stages, off.stages);
        assert.deepEqual(held.cliFlags, off.cliFlags);

        // 5. Symlink pointing to the EXACT built-in console.blood -> deduplicates (no double application)!
        const symOpts = {
            ...baseOpts,
            configuredFilters: ['filters/patina.blood', 'filters/builtin-link.blood'],
            configuredParams: []
        };
        const symOn = fx.buildFilterPipeline({
            ...symOpts,
            consoleState: { enabled: true, cells: 12, dither: 50, mix: 90 }
        });
        assert.equal(symOn.consoleActive, true);
        assert.equal(symOn.stages.length, 2, 'symlink to built-in console.blood must not apply twice');
        assert.equal(symOn.stages[0].path, userPatina);
        assert.deepEqual(symOn.stages[1].params, [['cells', '12'], ['dither', '0.5'], ['mix', '0.9']]);

        // Symlink with mix=0% or holdOriginal -> bypasses the built-in stage while keeping patina.blood.
        for (const extra of [{ consoleState: { enabled: true, cells: 12, dither: 50, mix: 0 } }, { holdOriginal: true }]) {
            const symBypass = fx.buildFilterPipeline({
                ...symOpts,
                consoleState: { enabled: true, cells: 12, dither: 50, mix: 90 },
                ...extra
            });
            assert.equal(symBypass.consoleActive, false);
            assert.deepEqual(symBypass.stages, [{ path: userPatina, params: [] }]);
        }

        // 6. Both trust gates block all filters even with project filters/console.blood or symlink.
        for (const trustOverride of [{ workspaceTrusted: false }, { trustBloodFilters: false }]) {
            const blocked = fx.buildFilterPipeline({
                ...baseOpts,
                ...trustOverride,
                consoleState: { enabled: true, cells: 8, dither: 63, mix: 100 }
            });
            assert.deepEqual(blocked.stages, []);
            assert.deepEqual(blocked.cliFlags, []);
            assert.equal(blocked.consoleAvailable, false);
        }
    } finally {
        fs.rmSync(proj, { recursive: true, force: true });
    }
});

test('project filters/console.blood renders identically on OFF/mix=0/hold and matches CLI export when built-in Console is ON', { skip: !cli }, async (t) => {
    if (!bloodAvailable()) return t.skip('Requires the optional Blood compiler');
    const consolePath = fx.bundledConsolePath(path.resolve(__dirname, '..'));

    const proj = fs.mkdtempSync(path.join(os.tmpdir(), 'iso-console-export-iso-'));
    const client = new PreviewClient(() => [cli], () => true);
    try {
        fs.mkdirSync(path.join(proj, 'filters'), { recursive: true });
        // Custom project filter named `console.blood` that swaps RGB -> bright green tint!
        const userConsole = path.join(proj, 'filters', 'console.blood');
        fs.writeFileSync(userConsole,
            'namespace user_green_console\n' +
            'pub fn manifest() -> iso_filter.Manifest {\n' +
            '    iso_filter.Manifest {\n' +
            '        api_version: iso_filter.API_VERSION,\n' +
            '        channels: iso_filter.CH_ALPHA | iso_filter.CH_LIT,\n' +
            '    }\n' +
            '}\n' +
            'pub fn apply(frame: iso_filter.Frame, _params: iso_filter.Params, mut out: Vec<u8>) {\n' +
            '    for i in 0u64..frame.pixel_count() {\n' +
            '        let alpha = frame.alpha_at(i)\n' +
            '        if alpha == 0u8 { continue }\n' +
            '        let c = frame.lit_at(i)\n' +
            '        let tinted = iso_filter.rgb(c.r * 0.2f32, iso_filter.clamp01(c.g * 0.8f32 + 0.35f32), c.b * 0.2f32)\n' +
            '        iso_filter.put_rgba(mut out, i, tinted, alpha)\n' +
            '    }\n' +
            '}\n'
        );
        const scenePath = path.join(proj, 'box.scene');
        const sceneSrc = 'version 1;\nobject b (2, 2) { box at (0,0,0) size (2,2,1.5) material wood_oak; }\nrender iso; scale 12; background transparent;\nplace b at (0,0,0);\n';
        fs.writeFileSync(scenePath, sceneSrc);

        const mkPipe = (consoleState, holdOriginal = false) => fx.buildFilterPipeline({
            workspaceTrusted: true,
            trustBloodFilters: true,
            bloodAvailable: true,
            configuredFilters: ['filters/console.blood'],
            configuredParams: ['mix=0'], // The user's own tint ignores this parameter.
            workspaceRoot: proj,
            baseDir: proj,
            consoleState,
            consolePath,
            holdOriginal
        });
        const renderPipe = (pipe) => client.render({
            doc_id: 'box', source: sceneSrc, ext: 'scene', base: proj, root: proj,
            style: 'maquette', supersample: 1, rotate: 0, quality: 'final',
            filters: pipe.stages, bypass_filters: false
        });

        const pipeOff = mkPipe({ enabled: false, cells: 8, dither: 63, mix: 100 });
        const pipeZero = mkPipe({ enabled: true, cells: 8, dither: 63, mix: 0 });
        const pipeHold = mkPipe({ enabled: true, cells: 8, dither: 63, mix: 100 }, true);
        const pipeOn = mkPipe({ enabled: true, cells: 8, dither: 63, mix: 100 });

        const [rOff, rZero, rHold, rOn] = await Promise.all([
            renderPipe(pipeOff), renderPipe(pipeZero), renderPipe(pipeHold), renderPipe(pipeOn)
        ]);
        const plain = await renderPipe({ stages: [] });
        assert.notEqual(rOff.png_base64, plain.png_base64, 'mix=0 must not bypass a different filter with the same filename');
        assert.equal(rOff.png_base64, rZero.png_base64, 'panel OFF and mix=0 must produce identical PNG with project filters/console.blood');
        assert.equal(rOff.png_base64, rHold.png_base64, 'panel OFF and holdOriginal must produce identical PNG with project filters/console.blood');
        assert.notEqual(rOff.png_base64, rOn.png_base64, 'panel ON must apply built-in Console on top of project filters/console.blood');

        // Export CLI using pipeOn.cliFlags and pipeOff.cliFlags must match preview-server byte-for-byte!
        for (const [label, pipe, expectedB64] of [['OFF', pipeOff, rOff.png_base64], ['ON', pipeOn, rOn.png_base64]]) {
            const outPng = path.join(proj, `export-${label}.png`);
            cp.execFileSync(cli, ['render', scenePath, '--base', proj, '--style', 'maquette', '--supersample', '1', ...pipe.cliFlags, '-o', outPng], { cwd: proj });
            const exportedB64 = fs.readFileSync(outPng).toString('base64');
            assert.equal(exportedB64, expectedB64, `CLI export (${label}) must match preview-server PNG byte-for-byte`);
        }
    } finally {
        client.dispose();
        fs.rmSync(proj, { recursive: true, force: true });
    }
});
