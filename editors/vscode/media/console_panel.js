'use strict';
// Shared collapsible "Эффекты → Console" UI component mounted inside both
// Предпросмотр «Изометрия» (viewer.js) and Редактор «Сцена» (layout.js).
(function () {
    const CELLS_MIN = 0.125;
    const CELLS_MAX = 96;
    const SLIDER_STEPS = 1000;

    function clampCells(raw) {
        const n = typeof raw === 'string' ? Number(raw.replace(',', '.')) : Number(raw);
        if (!Number.isFinite(n)) return 8;
        return Math.round(Math.min(CELLS_MAX, Math.max(CELLS_MIN, n)) * 10000) / 10000;
    }

    function clampPct(raw, fallback) {
        const n = typeof raw === 'string' ? Number(raw.replace(',', '.')) : Number(raw);
        if (!Number.isFinite(n)) return fallback;
        return Math.round(Math.min(100, Math.max(0, n)));
    }

    function cellsToSlider(cells) {
        const c = clampCells(cells);
        const t = Math.log(c / CELLS_MIN) / Math.log(CELLS_MAX / CELLS_MIN);
        return Math.round(Math.min(SLIDER_STEPS, Math.max(0, t * SLIDER_STEPS)));
    }

    function sliderToCells(pos) {
        const t = Math.min(1, Math.max(0, Number(pos) / SLIDER_STEPS));
        const val = CELLS_MIN * Math.pow(CELLS_MAX / CELLS_MIN, t);
        if (Math.abs(val - CELLS_MIN) < 0.002) return CELLS_MIN;
        if (Math.abs(val - CELLS_MAX) < 0.08) return CELLS_MAX;
        if (val < 1) return Math.round(val * 1000) / 1000;
        if (val < 10) return Math.round(val * 100) / 100;
        return Math.round(val * 10) / 10;
    }

    function formatCells(cells) {
        const c = clampCells(cells);
        return String(c);
    }

    function mountConsolePanel(container, callbacks) {
        if (!container) return null;
        const onUpdate = callbacks?.onUpdate || (() => {});
        const onReset = callbacks?.onReset || (() => {});
        const onHoldOriginal = callbacks?.onHoldOriginal || (() => {});

        let state = { enabled: false, cells: 8, dither: 63, mix: 100 };
        let available = true;
        let blockedReason = '';
        let holding = false;

        container.innerHTML = '';
        const details = document.createElement('details');
        details.className = 'console-effects';
        details.id = 'consoleEffects';

        const summary = document.createElement('summary');
        summary.className = 'console-summary';
        summary.innerHTML =
            '<span class="console-title">Эффекты → Console</span>' +
            '<span class="console-badges">' +
            '<span id="consoleStatePill" class="console-pill" hidden>Вкл</span>' +
            '<span id="consoleDraftPill" class="console-pill draft" hidden>Черновик</span>' +
            '</span>';

        const body = document.createElement('div');
        body.className = 'console-body';
        body.innerHTML =
            '<div class="console-top">' +
                '<label class="console-toggle">' +
                    '<input type="checkbox" id="consoleEnabled" aria-label="Включить эффект Console">' +
                    '<span>Включить Console</span>' +
                '</label>' +
            '</div>' +
            '<div id="consoleNotice" class="console-notice" role="status" hidden></div>' +
            '<div class="console-controls" id="consoleControls">' +
                '<div class="console-row">' +
                    '<div class="console-row-head">' +
                        '<label for="consoleCellsRange">Плотность зерна</label>' +
                        '<div class="console-num-wrap">' +
                            '<input type="number" id="consoleCellsNum" min="0.125" max="96" step="any" value="8" aria-label="Плотность зерна, ячеек на блок">' +
                            '<span class="console-unit">яч./бл.</span>' +
                        '</div>' +
                    '</div>' +
                    '<input type="range" id="consoleCellsRange" min="0" max="1000" step="1" value="626" aria-label="Плотность зерна (логарифмическая шкала)" aria-valuemin="0.125" aria-valuemax="96" aria-valuenow="8">' +
                '</div>' +
                '<div class="console-row">' +
                    '<div class="console-row-head">' +
                        '<label for="consoleDitherRange">Дизеринг</label>' +
                        '<div class="console-num-wrap">' +
                            '<input type="number" id="consoleDitherNum" min="0" max="100" step="1" value="63" aria-label="Дизеринг в процентах">' +
                            '<span class="console-unit">%</span>' +
                        '</div>' +
                    '</div>' +
                    '<input type="range" id="consoleDitherRange" min="0" max="100" step="1" value="63" aria-label="Дизеринг" aria-valuemin="0" aria-valuemax="100" aria-valuenow="63">' +
                '</div>' +
                '<div class="console-row">' +
                    '<div class="console-row-head">' +
                        '<label for="consoleMixRange">Сила эффекта</label>' +
                        '<div class="console-num-wrap">' +
                            '<input type="number" id="consoleMixNum" min="0" max="100" step="1" value="100" aria-label="Сила эффекта в процентах">' +
                            '<span class="console-unit">%</span>' +
                        '</div>' +
                    '</div>' +
                    '<input type="range" id="consoleMixRange" min="0" max="100" step="1" value="100" aria-label="Сила эффекта" aria-valuemin="0" aria-valuemax="100" aria-valuenow="100">' +
                '</div>' +
                '<div class="console-actions">' +
                    '<button type="button" id="consoleOriginal" title="Удерживайте, чтобы увидеть кадр без Console" aria-pressed="false">Показать оригинал</button>' +
                    '<button type="button" id="consoleReset" title="Вернуть параметры Console по умолчанию">Сбросить</button>' +
                '</div>' +
            '</div>';

        details.append(summary, body);
        container.append(details);

        const q = (sel) => details.querySelector(sel);
        const enabledEl = q('#consoleEnabled');
        const noticeEl = q('#consoleNotice');
        const statePill = q('#consoleStatePill');
        const draftPill = q('#consoleDraftPill');
        const cellsRange = q('#consoleCellsRange');
        const cellsNum = q('#consoleCellsNum');
        const ditherRange = q('#consoleDitherRange');
        const ditherNum = q('#consoleDitherNum');
        const mixRange = q('#consoleMixRange');
        const mixNum = q('#consoleMixNum');
        const originalBtn = q('#consoleOriginal');
        const resetBtn = q('#consoleReset');

        function renderControls() {
            enabledEl.checked = Boolean(state.enabled);
            enabledEl.disabled = !available;
            const disabled = !available || !state.enabled;

            cellsRange.value = String(cellsToSlider(state.cells));
            cellsRange.setAttribute('aria-valuenow', formatCells(state.cells));
            if (document.activeElement !== cellsNum) cellsNum.value = formatCells(state.cells);

            ditherRange.value = String(state.dither);
            ditherRange.setAttribute('aria-valuenow', String(state.dither));
            if (document.activeElement !== ditherNum) ditherNum.value = String(state.dither);

            mixRange.value = String(state.mix);
            mixRange.setAttribute('aria-valuenow', String(state.mix));
            if (document.activeElement !== mixNum) mixNum.value = String(state.mix);

            for (const el of [cellsRange, cellsNum, ditherRange, ditherNum, mixRange, mixNum, resetBtn]) {
                el.disabled = disabled;
            }
            originalBtn.disabled = disabled || state.mix <= 0;
            originalBtn.setAttribute('aria-pressed', String(holding));
            statePill.hidden = !(available && state.enabled);
            statePill.textContent = holding ? 'Оригинал' : (state.mix <= 0 ? '0%' : `${state.mix}%`);
            noticeEl.hidden = !blockedReason;
            noticeEl.textContent = blockedReason || '';
        }

        function emitChange(phase) {
            renderControls();
            onUpdate({ ...state }, phase);
        }

        function setHold(next) {
            if (holding === next) return;
            holding = next;
            renderControls();
            onHoldOriginal(holding);
        }

        enabledEl.addEventListener('change', () => {
            state.enabled = Boolean(enabledEl.checked);
            if (!state.enabled && holding) {
                holding = false;
                onHoldOriginal(false);
            }
            emitChange('commit');
        });

        cellsRange.addEventListener('input', () => {
            state.cells = sliderToCells(cellsRange.value);
            cellsNum.value = formatCells(state.cells);
            emitChange('input');
        });
        cellsRange.addEventListener('change', () => {
            state.cells = sliderToCells(cellsRange.value);
            cellsNum.value = formatCells(state.cells);
            emitChange('commit');
        });
        cellsNum.addEventListener('input', () => {
            const parsed = Number(cellsNum.value.replace(',', '.'));
            if (Number.isFinite(parsed) && parsed >= CELLS_MIN && parsed <= CELLS_MAX) {
                state.cells = clampCells(parsed);
                cellsRange.value = String(cellsToSlider(state.cells));
                emitChange('input');
            }
        });
        cellsNum.addEventListener('change', () => {
            state.cells = clampCells(cellsNum.value);
            cellsNum.value = formatCells(state.cells);
            emitChange('commit');
        });

        ditherRange.addEventListener('input', () => {
            state.dither = clampPct(ditherRange.value, state.dither);
            ditherNum.value = String(state.dither);
            emitChange('input');
        });
        ditherRange.addEventListener('change', () => {
            state.dither = clampPct(ditherRange.value, state.dither);
            ditherNum.value = String(state.dither);
            emitChange('commit');
        });
        ditherNum.addEventListener('input', () => {
            const parsed = Number(ditherNum.value.replace(',', '.'));
            if (Number.isFinite(parsed) && parsed >= 0 && parsed <= 100) {
                state.dither = clampPct(parsed, state.dither);
                ditherRange.value = String(state.dither);
                emitChange('input');
            }
        });
        ditherNum.addEventListener('change', () => {
            state.dither = clampPct(ditherNum.value, state.dither);
            ditherNum.value = String(state.dither);
            emitChange('commit');
        });

        mixRange.addEventListener('input', () => {
            state.mix = clampPct(mixRange.value, state.mix);
            mixNum.value = String(state.mix);
            emitChange('input');
        });
        mixRange.addEventListener('change', () => {
            state.mix = clampPct(mixRange.value, state.mix);
            mixNum.value = String(state.mix);
            emitChange('commit');
        });
        mixNum.addEventListener('input', () => {
            const parsed = Number(mixNum.value.replace(',', '.'));
            if (Number.isFinite(parsed) && parsed >= 0 && parsed <= 100) {
                state.mix = clampPct(parsed, state.mix);
                mixRange.value = String(state.mix);
                emitChange('input');
            }
        });
        mixNum.addEventListener('change', () => {
            state.mix = clampPct(mixNum.value, state.mix);
            mixNum.value = String(state.mix);
            emitChange('commit');
        });

        resetBtn.addEventListener('click', () => {
            state = { enabled: state.enabled, cells: 8, dither: 63, mix: 100 };
            cellsNum.value = '8';
            ditherNum.value = '63';
            mixNum.value = '100';
            if (holding) {
                holding = false;
                onHoldOriginal(false);
            }
            renderControls();
            onReset({ ...state });
        });

        // Hold-to-compare "Показать оригинал": reliable release on pointerup,
        // pointercancel, lostpointercapture, keyup and window blur.
        originalBtn.addEventListener('pointerdown', (e) => {
            if (originalBtn.disabled || e.button !== 0) return;
            try { originalBtn.setPointerCapture(e.pointerId); } catch {}
            setHold(true);
        });
        const releaseHold = () => { if (holding) setHold(false); };
        originalBtn.addEventListener('pointerup', releaseHold);
        originalBtn.addEventListener('pointercancel', releaseHold);
        originalBtn.addEventListener('lostpointercapture', releaseHold);
        originalBtn.addEventListener('keydown', (e) => {
            if (!originalBtn.disabled && (e.key === ' ' || e.key === 'Enter')) {
                e.preventDefault();
                setHold(true);
            }
        });
        originalBtn.addEventListener('keyup', (e) => {
            if (e.key === ' ' || e.key === 'Enter') releaseHold();
        });
        originalBtn.addEventListener('blur', releaseHold);
        window.addEventListener('blur', releaseHold);
        document.addEventListener('visibilitychange', () => {
            if (document.hidden) releaseHold();
        });

        renderControls();

        return {
            sync(nextState, meta = {}) {
                if (nextState) {
                    state = {
                        enabled: Boolean(nextState.enabled),
                        cells: clampCells(nextState.cells),
                        dither: clampPct(nextState.dither, 63),
                        mix: clampPct(nextState.mix, 100)
                    };
                }
                if (typeof meta.available === 'boolean') available = meta.available;
                if (typeof meta.blockedReason === 'string') blockedReason = meta.blockedReason;
                if (meta.blockedReason === null) blockedReason = '';
                if (!available && holding) holding = false;
                renderControls();
            },
            setDraft(isDraft) {
                draftPill.hidden = !isDraft;
            },
            setHidden(hidden) {
                details.hidden = Boolean(hidden);
            },
            getState() {
                return { ...state };
            }
        };
    }

    window.mountConsolePanel = mountConsolePanel;
})();
