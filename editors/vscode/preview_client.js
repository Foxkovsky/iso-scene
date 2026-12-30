'use strict';
// Persistent client for `iso-scene preview-server` over newline-delimited JSON.
// Reuses cached base G-buffers and warm compiled Blood filters across slider
// input events without spawning a new CLI process or recompiling Blood.
const cp = require('node:child_process');

class PreviewClient {
    constructor(getCandidates, getTrust, log = () => {}) {
        this.getCandidates = getCandidates;
        this.getTrust = getTrust;
        this.log = log;
        this.child = null;
        this.childState = null;
        this.childTrust = null;
        this.childExecutable = null;
        this.childCandidatesKey = null;
        this._starting = null;
        this.nextId = 1;
        this.disposed = false;
        this.capabilitiesCache = null;
    }

    _resolveBinary() {
        const list = this.getCandidates();
        return Array.isArray(list) && list.length > 0 ? list : ['iso-scene'];
    }

    async checkBloodAvailable(runCli, cwd) {
        const key = JSON.stringify(this._resolveBinary());
        if (this.capabilitiesCache && this.capabilitiesCache.key === key) {
            return this.capabilitiesCache.bloodAvailable;
        }
        try {
            const { stdout } = await runCli(['capabilities', '--json'], cwd);
            const data = JSON.parse(stdout);
            const available = Boolean(data?.extensions?.blood_filters?.available);
            this.capabilitiesCache = { key, bloodAvailable: available };
            return available;
        } catch {
            // If CLI does not support capabilities or failed, don't falsely report
            // Blood available — fall back cleanly.
            return null;
        }
    }

    invalidateCapabilities() {
        this.capabilitiesCache = null;
    }

    _ensureProcess() {
        if (this.disposed) return Promise.reject(new Error('PreviewClient disposed'));
        const trusted = Boolean(this.getTrust());
        const candidates = this._resolveBinary();
        const candidatesKey = JSON.stringify(candidates);
        if (this.child && !this.child.killed && this.child.exitCode === null) {
            if (this.childTrust === trusted && this.childCandidatesKey === candidatesKey) {
                return Promise.resolve(this.childState);
            }
            this.restart();
        }
        if (this._starting) {
            if (this._starting.trusted === trusted && this._starting.candidatesKey === candidatesKey) {
                return this._starting.promise;
            }
            this._starting = null;
        }

        const startToken = { trusted, candidatesKey, promise: null };
        this._starting = startToken;
        startToken.promise = new Promise((resolve, reject) => {
            const args = ['preview-server', ...(trusted ? ['--trust-filters'] : [])];
            const attempt = (index) => {
                if (this.disposed || this._starting !== startToken) {
                    reject(new Error('Предпросмотр перезапущен'));
                    return;
                }
                if (index >= candidates.length) {
                    if (this._starting === startToken) this._starting = null;
                    reject(new Error('iso-scene CLI не найден для preview-server.'));
                    return;
                }
                const bin = candidates[index];
                let started = false;
                const child = cp.spawn(bin, args, { windowsHide: true });
                const state = { child, buffer: '', pending: new Map() };
                child.stdout.setEncoding('utf8');
                child.stderr.setEncoding('utf8');
                child.on('spawn', () => {
                    started = true;
                    if (this.disposed || this._starting !== startToken) {
                        this._killProcess(child);
                        reject(new Error('Предпросмотр перезапущен'));
                        return;
                    }
                    this._starting = null;
                    this.child = child;
                    this.childState = state;
                    this.childTrust = trusted;
                    this.childExecutable = bin;
                    this.childCandidatesKey = candidatesKey;
                    resolve(state);
                });
                child.stdout.on('data', (chunk) => {
                    if (this.child !== child) return;
                    this._onData(state, chunk);
                });
                child.stderr.on('data', (chunk) => {
                    if (this.child !== child) return;
                    this.log(chunk);
                });
                child.on('error', (err) => {
                    if (!started && err.code === 'ENOENT') {
                        attempt(index + 1);
                    } else if (!started) {
                        if (this._starting === startToken) this._starting = null;
                        reject(err);
                    } else {
                        if (this.child === child) this._detachCurrent();
                        this._failPending(state, err);
                    }
                });
                child.on('close', (code, signal) => {
                    if (!started) return;
                    if (this.child === child) this._detachCurrent();
                    this._failPending(state, new Error(`preview-server завершился (${signal || code})`));
                });
            };
            attempt(0);
        });
        return startToken.promise;
    }

    _detachCurrent() {
        this.child = null;
        this.childState = null;
        this.childTrust = null;
        this.childExecutable = null;
        this.childCandidatesKey = null;
    }

    _killProcess(child) {
        if (child && !child.killed) {
            try { child.stdin.end(); } catch {}
            try { child.kill(); } catch {}
        }
    }

    _onData(state, chunk) {
        state.buffer += chunk;
        let idx = state.buffer.indexOf('\n');
        while (idx !== -1) {
            const line = state.buffer.slice(0, idx).trim();
            state.buffer = state.buffer.slice(idx + 1);
            if (line) {
                try {
                    const msg = JSON.parse(line);
                    const entry = state.pending.get(msg.id);
                    if (entry) {
                        state.pending.delete(msg.id);
                        if (msg.ok) entry.resolve(msg);
                        else entry.reject(new Error(msg.error || 'Ошибка preview-server'));
                    }
                } catch (err) {
                    this.log(`preview-server invalid JSON: ${err.message}\n`);
                }
            }
            idx = state.buffer.indexOf('\n');
        }
    }

    _failPending(state, error) {
        if (!state || state.pending.size === 0) return;
        for (const entry of state.pending.values()) entry.reject(error);
        state.pending.clear();
    }

    async request(payload) {
        const state = await this._ensureProcess();
        const id = this.nextId++;
        return new Promise((resolve, reject) => {
            if (this.child !== state.child) {
                reject(new Error('Предпросмотр перезапущен'));
                return;
            }
            state.pending.set(id, { resolve, reject });
            const line = JSON.stringify({ ...payload, id }) + '\n';
            state.child.stdin.write(line, 'utf8', (err) => {
                if (err) {
                    state.pending.delete(id);
                    reject(err);
                }
            });
        });
    }

    render(params) {
        return this.request({ op: 'render', ...params });
    }

    closeDoc(docId) {
        if (!this.child || this.child.killed || this.child.exitCode !== null) {
            return Promise.resolve();
        }
        return this.request({ op: 'close_doc', doc_id: docId }).catch(() => {});
    }

    clear() {
        if (!this.child || this.child.killed || this.child.exitCode !== null) {
            return Promise.resolve();
        }
        return this.request({ op: 'clear' }).catch(() => {});
    }

    restart() {
        const old = this.child;
        const oldState = this.childState;
        this._starting = null;
        this._detachCurrent();
        this._failPending(oldState, new Error('Предпросмотр перезапущен'));
        this._killProcess(old);
    }

    dispose() {
        this.disposed = true;
        this.restart();
    }
}

module.exports = { PreviewClient };
