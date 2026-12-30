'use strict';
// Shared Console effect state, logarithmic parameter mapping, unified filter
// chain assembly (used identically by preview, layout editor and exports),
// per-document persistence and single-flight live scheduling.
const EventEmitter = require('node:events');
const fs = require('node:fs');
const path = require('node:path');

const CELLS_MIN = 0.125;
const CELLS_MAX = 96;
const SLIDER_STEPS = 1000;
const MAX_STORED_DOCS = 64;
const STORE_KEY = 'consoleEffectsByDoc';

const DEFAULT_CONSOLE = Object.freeze({
    enabled: false,
    cells: 8,
    dither: 63,
    mix: 100
});

function formatParamNumber(value) {
    if (!Number.isFinite(value)) return '0';
    const rounded = Math.round(value * 10000) / 10000;
    return String(Object.is(rounded, -0) ? 0 : rounded);
}

function clampCells(raw) {
    const n = typeof raw === 'string' ? Number(raw.replace(',', '.')) : Number(raw);
    if (!Number.isFinite(n)) return DEFAULT_CONSOLE.cells;
    const clamped = Math.min(CELLS_MAX, Math.max(CELLS_MIN, n));
    return Math.round(clamped * 10000) / 10000;
}

function clampPercent(raw, fallback) {
    const n = typeof raw === 'string' ? Number(raw.replace(',', '.')) : Number(raw);
    if (!Number.isFinite(n)) return fallback;
    return Math.round(Math.min(100, Math.max(0, n)));
}

function sanitizeConsoleState(raw, previous = DEFAULT_CONSOLE) {
    const base = previous || DEFAULT_CONSOLE;
    if (!raw || typeof raw !== 'object') return { ...DEFAULT_CONSOLE };
    return {
        enabled: typeof raw.enabled === 'boolean' ? raw.enabled : Boolean(base.enabled),
        cells: raw.cells !== undefined ? clampCells(raw.cells) : clampCells(base.cells),
        dither: raw.dither !== undefined ? clampPercent(raw.dither, base.dither) : clampPercent(base.dither, DEFAULT_CONSOLE.dither),
        mix: raw.mix !== undefined ? clampPercent(raw.mix, base.mix) : clampPercent(base.mix, DEFAULT_CONSOLE.mix)
    };
}

function cellsToSlider(cells) {
    const c = clampCells(cells);
    const ratio = Math.log(c / CELLS_MIN) / Math.log(CELLS_MAX / CELLS_MIN);
    return Math.round(Math.min(SLIDER_STEPS, Math.max(0, ratio * SLIDER_STEPS)));
}

function sliderToCells(pos) {
    const t = Math.min(1, Math.max(0, Number(pos) / SLIDER_STEPS));
    const value = CELLS_MIN * Math.pow(CELLS_MAX / CELLS_MIN, t);
    // Clean display rounding while preserving exact endpoints and power-of-two anchors.
    if (Math.abs(value - CELLS_MIN) < 0.002) return CELLS_MIN;
    if (Math.abs(value - CELLS_MAX) < 0.08) return CELLS_MAX;
    if (value < 1) return Math.round(value * 1000) / 1000;
    if (value < 10) return Math.round(value * 100) / 100;
    return Math.round(value * 10) / 10;
}

function canonicalFilterPath(filterPath) {
    if (typeof filterPath !== 'string' || !filterPath.trim()) return null;
    const resolved = path.resolve(filterPath);
    try {
        return fs.realpathSync.native ? fs.realpathSync.native(resolved) : fs.realpathSync(resolved);
    } catch {
        return path.normalize(resolved);
    }
}

function isSameFilterFile(a, b) {
    const ca = canonicalFilterPath(a);
    const cb = canonicalFilterPath(b);
    if (!ca || !cb) return false;
    return process.platform === 'win32' ? ca.toLowerCase() === cb.toLowerCase() : ca === cb;
}

function isConsolePath(filterPath, consolePath = bundledConsolePath()) {
    if (!consolePath) return false;
    return isSameFilterFile(filterPath, consolePath);
}

// Resolve strictly from the installed extension bundle (or unpacked engine repo
// during development). NEVER resolves from an opened user workspace/project!
function bundledConsolePath(extensionDir = __dirname) {
    const packaged = path.join(extensionDir, 'filters', 'console.blood');
    if (fs.existsSync(packaged)) return packaged;
    const repoDev = path.resolve(extensionDir, '..', '..', 'filters', 'console.blood');
    if (fs.existsSync(repoDev)) return repoDev;
    return null;
}

function parseParamPair(raw) {
    if (typeof raw !== 'string') return null;
    const idx = raw.indexOf('=');
    if (idx <= 0) return null;
    const key = raw.slice(0, idx).trim();
    const val = raw.slice(idx + 1).trim();
    if (!key) return null;
    return [key, val];
}

function consoleParamsOf(state) {
    const s = sanitizeConsoleState(state);
    return [
        ['cells', formatParamNumber(s.cells)],
        ['dither', formatParamNumber(s.dither / 100)],
        ['mix', formatParamNumber(s.mix / 100)]
    ];
}

// Single unified filter pipeline builder for preview, layout editor and exports.
// Preserves exact order of user `bloodFilters`, never duplicates Console,
// binds each `--filter-param` immediately after its owning `--filter`, truly
// bypasses Console when disabled / holdOriginal / mix === 0, and leaves ortho
// exports completely untouched.
function buildFilterPipeline({
    workspaceTrusted = false,
    trustBloodFilters = false,
    bloodAvailable = true,
    configuredFilters = [],
    configuredParams = [],
    workspaceRoot = '.',
    baseDir = '.',
    consoleState = DEFAULT_CONSOLE,
    consolePath = bundledConsolePath(),
    isOrtho = false,
    holdOriginal = false
} = {}) {
    const state = sanitizeConsoleState(consoleState);
    if (isOrtho) {
        return {
            stages: [],
            cliFlags: [],
            consoleActive: false,
            consoleAvailable: false,
            consoleBlockedReason: null
        };
    }

    let blockedReason = null;
    if (!workspaceTrusted) {
        blockedReason = 'Доверьтесь рабочему пространству (Workspace Trust), чтобы запускать фильтры Blood.';
    } else if (!trustBloodFilters) {
        blockedReason = 'Включите настройку isoScene.trustBloodFilters, чтобы разрешить фильтры Blood.';
    } else if (bloodAvailable === false) {
        blockedReason = 'Компилятор Blood не найден в PATH. Базовый рендер работает без него.';
    } else if (!consolePath || !fs.existsSync(consolePath)) {
        blockedReason = 'Встроенный фильтр console.blood не найден в расширении.';
    }

    const trusted = Boolean(workspaceTrusted && trustBloodFilters);
    const consoleAvailable = blockedReason === null;
    if (!trusted) {
        return {
            stages: [],
            cliFlags: [],
            consoleActive: false,
            consoleAvailable: false,
            consoleBlockedReason: blockedReason
        };
    }

    const root = workspaceRoot || baseDir || '.';
    const stages = [];
    const parsedExtraParams = [];
    if (Array.isArray(configuredParams)) {
        for (const entry of configuredParams) {
            const pair = parseParamPair(entry);
            if (pair) parsedExtraParams.push(pair);
        }
    }

    const builtinConsoleIndices = [];
    if (Array.isArray(configuredFilters)) {
        for (const entry of configuredFilters) {
            if (typeof entry !== 'string' || !entry.trim()) continue;
            const resolved = path.isAbsolute(entry) ? entry : path.resolve(root, entry);
            const stage = { path: resolved, params: [] };
            if (consolePath && isSameFilterFile(resolved, consolePath)) {
                builtinConsoleIndices.push(stages.length);
            }
            stages.push(stage);
        }
    }

    // Attach configured `isoScene.bloodFilterParams` to the last configured filter
    // (preserving legacy CLI semantics where `--filter-param` follows `--filter`).
    if (stages.length > 0 && parsedExtraParams.length > 0) {
        stages[stages.length - 1].params.push(...parsedExtraParams);
    }

    const wantConsole = Boolean(state.enabled && !holdOriginal && state.mix > 0 && consoleAvailable);
    const bypassConsole = Boolean(state.enabled && (holdOriginal || state.mix <= 0));

    if (wantConsole) {
        const cParams = consoleParamsOf(state);
        if (builtinConsoleIndices.length > 0) {
            // Only deduplicate when the user's entry resolves to the exact same
            // built-in console.blood file (including symlinks). Never hijack a
            // separate user filter that happens to share the filename.
            const firstIdx = builtinConsoleIndices[0];
            const stage = stages[firstIdx];
            stage.params = stage.params.filter(([k]) => !['cells', 'dither', 'mix'].includes(k));
            stage.params.push(...cParams);
            for (let i = builtinConsoleIndices.length - 1; i >= 1; i -= 1) {
                stages.splice(builtinConsoleIndices[i], 1);
            }
        } else {
            stages.push({ path: consolePath, params: cParams });
        }
    } else if (bypassConsole && builtinConsoleIndices.length > 0) {
        // Holding "Показать оригинал" or mix === 0 bypasses ONLY the built-in
        // Console stage while keeping all user filters untouched.
        for (let i = builtinConsoleIndices.length - 1; i >= 0; i -= 1) {
            stages.splice(builtinConsoleIndices[i], 1);
        }
    }

    if (stages.length === 0) {
        return {
            stages: [],
            cliFlags: [],
            consoleActive: false,
            consoleAvailable,
            consoleBlockedReason: blockedReason
        };
    }

    // Build CLI flags with each stage's `--filter-param` immediately following its `--filter`.
    const cliFlags = ['--trust-filters'];
    for (const stage of stages) {
        cliFlags.push('--filter', stage.path);
        for (const [k, v] of stage.params) {
            cliFlags.push('--filter-param', `${k}=${v}`);
        }
    }

    return {
        stages,
        cliFlags,
        consoleActive: wantConsole,
        consoleAvailable,
        consoleBlockedReason: blockedReason
    };
}

// Per-document Console state store persisted in VS Code workspaceState.
// Shared between Предпросмотр «Изометрия» and Редактор «Сцена» without writing
// to `.scene` files or workspace settings.json.
class ConsoleStore extends EventEmitter {
    constructor(workspaceState) {
        super();
        this.workspaceState = workspaceState;
        this.map = new Map();
        const saved = workspaceState?.get?.(STORE_KEY);
        if (saved && typeof saved === 'object') {
            for (const [key, val] of Object.entries(saved)) {
                this.map.set(key, sanitizeConsoleState(val));
            }
        }
    }

    get(docKey) {
        if (!docKey) return { ...DEFAULT_CONSOLE };
        return { ...(this.map.get(docKey) || DEFAULT_CONSOLE) };
    }

    set(docKey, patch, origin = null) {
        if (!docKey) return { ...DEFAULT_CONSOLE };
        const prev = this.get(docKey);
        const next = sanitizeConsoleState({ ...prev, ...patch }, prev);
        this.map.delete(docKey);
        this.map.set(docKey, next);
        while (this.map.size > MAX_STORED_DOCS) {
            const oldest = this.map.keys().next().value;
            this.map.delete(oldest);
        }
        this._persist();
        this.emit('change', docKey, { ...next }, origin);
        return { ...next };
    }

    reset(docKey, origin = null) {
        const prev = this.get(docKey);
        return this.set(docKey, {
            enabled: prev.enabled,
            cells: DEFAULT_CONSOLE.cells,
            dither: DEFAULT_CONSOLE.dither,
            mix: DEFAULT_CONSOLE.mix
        }, origin);
    }

    _persist() {
        if (!this.workspaceState?.update) return;
        const obj = {};
        for (const [k, v] of this.map.entries()) obj[k] = v;
        Promise.resolve(this.workspaceState.update(STORE_KEY, obj)).catch(() => {});
    }
}

// Single-flight + latest-pending scheduler for continuous slider `input` events.
// Keeps at most one request running and at most one latest pending value; drops
// stale responses whenever a newer request or invalidation token supersedes them.
class LiveScheduler {
    constructor(worker, onResult, onError) {
        this.worker = worker;
        this.onResult = onResult;
        this.onError = onError || (() => {});
        this.inFlight = false;
        this.pending = null;
        this.seq = 0;
        this.appliedSeq = 0;
        this.disposed = false;
    }

    invalidate() {
        this.seq += 1;
        this.pending = null;
        return this.seq;
    }

    enqueue(payload) {
        if (this.disposed) return 0;
        const token = ++this.seq;
        const job = { token, payload };
        if (this.inFlight) {
            this.pending = job;
            return token;
        }
        this._run(job);
        return token;
    }

    async _run(job) {
        this.inFlight = true;
        let current = job;
        while (current && !this.disposed) {
            try {
                const result = await this.worker(current.payload, current.token);
                if (!this.disposed && current.token >= this.appliedSeq && (!this.pending || current.token > this.appliedSeq)) {
                    // Only apply if no newer result has already been applied and
                    // this job wasn't explicitly invalidated after starting.
                    if (this.pending === null && current.token !== this.seq) {
                        // Invalidated while in-flight -> discard stale response.
                    } else if (current.token > this.appliedSeq) {
                        this.appliedSeq = current.token;
                        this.onResult(result, current.payload, current.token);
                    }
                }
            } catch (error) {
                if (!this.disposed && current.token === this.seq) {
                    this.onError(error, current.payload, current.token);
                }
            }
            if (this.pending && !this.disposed) {
                current = this.pending;
                this.pending = null;
            } else {
                current = null;
            }
        }
        this.inFlight = false;
    }

    dispose() {
        this.disposed = true;
        this.pending = null;
        this.seq += 1;
    }
}

module.exports = {
    CELLS_MIN,
    CELLS_MAX,
    SLIDER_STEPS,
    DEFAULT_CONSOLE,
    STORE_KEY,
    formatParamNumber,
    clampCells,
    clampPercent,
    sanitizeConsoleState,
    cellsToSlider,
    sliderToCells,
    canonicalFilterPath,
    isSameFilterFile,
    isConsolePath,
    bundledConsolePath,
    consoleParamsOf,
    buildFilterPipeline,
    ConsoleStore,
    LiveScheduler
};
