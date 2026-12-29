'use strict';

// Rust marks editable top-level place statements and returns UTF-8 byte offsets.
// Reconcile each span with the current buffer before returning one UTF-16 edit.
const MAX_BYTES = 1024 * 1024;
const MAX_COORD = 1_000_000;
const MAX_INSTANCES = 100_000;
const IDENT = /^[A-Za-z_][A-Za-z0-9_]*$/;

function stale() {
    throw new Error('Текст размещения изменился. Обновите предпросмотр сцены.');
}

function checkSource(text) {
    if (typeof text !== 'string' || Buffer.byteLength(text) > MAX_BYTES) {
        throw new Error('Ожидается исходный текст сцены размером до 1 МиБ.');
    }
}

// A stale byte range must never select a lookalike in a comment, string or loop.
// At EOF the same check keeps an appended placement out of unfinished blocks.
function topLevel(text, position) {
    let i = text.startsWith('\uFEFF') ? 1 : 0;
    const stack = [];
    let lastPlace = -1;
    let last = '';
    while (i < position) {
        const c = text[i++];
        if (c === '/' && text[i] === '/') {
            const end = text.indexOf('\n', i + 1);
            i = end === -1 ? text.length : end + 1;
        } else if (c === '/' && text[i] === '*') {
            const end = text.indexOf('*/', i + 1);
            if (end === -1) stale();
            i = end + 2;
        } else if (c === '"') {
            while (i < position && text[i] !== '"') i += text[i] === '\\' ? 2 : 1;
            if (text[i] !== '"') stale();
            i++;
            last = c;
        } else if (!' \t\r\n'.includes(c)) {
            if (c === '{' || c === '(') stack.push(c);
            if (c === '}' && stack.pop() !== '{') stale();
            if (c === ')' && stack.pop() !== '(') stale();
            if (!stack.length && (last === ';' || last === '}') && c === 'p' && text.startsWith('place', i - 1)) {
                lastPlace = i - 1;
            }
            last = c;
        }
    }
    if (i !== position || stack.length || (last && last !== ';' && last !== '}')) stale();
    if (lastPlace < 0) return '';
    const indent = text.slice(text.lastIndexOf('\n', lastPlace) + 1, lastPlace);
    return /^[ \t]*$/.test(indent) ? indent : '';
}

function locate(text, instance) {
    checkSource(text);
    if (instance?.span === null) {
        throw new Error('Это размещение задаётся кодом или якорем. Измените его в исходнике.');
    }
    const span = instance?.span;
    if (!Array.isArray(span) || span.length !== 2 || !span.every(Number.isSafeInteger)) stale();
    const [from, to] = span;
    const bytes = Buffer.from(text);
    if (!(0 <= from && from < to && to <= bytes.length) ||
        (bytes[from] & 0xC0) === 0x80 || (bytes[to] & 0xC0) === 0x80) stale();
    const start = bytes.toString('utf8', 0, from).length;
    const end = start + bytes.toString('utf8', from, to).length;
    topLevel(text, start);
    const source = text.slice(start, end);
    if (!source.startsWith('place') || !source.endsWith(';')) stale();
    const tokens = [];
    const comments = [];
    const token = /[ \t\r\n]+|\/\/[^\n]*(?:\n|$)|\/\*[\s\S]*?\*\/|[A-Za-z_][A-Za-z0-9_]*|[0-9]+(?:\.[0-9]+)?|[-(),;]/y;
    while (token.lastIndex < source.length) {
        const m = token.exec(source);
        if (!m) stale();
        const value = m[0];
        if (value.startsWith('/')) comments.push(value);
        else if (!/^[ \t\r\n]/.test(value)) {
            if (tokens.length >= 24) stale();
            tokens.push({ value, start: m.index, end: token.lastIndex });
        }
    }
    let i = 0;
    function take(expected) {
        if (tokens[i]?.value !== expected) stale();
        return tokens[i++];
    }
    function literal() {
        const sign = tokens[i]?.value === '-' ? take('-') : null;
        const digits = tokens[i++];
        if (!digits || !/^[0-9]/.test(digits.value)) stale();
        const number = Number(digits.value) * (sign ? -1 : 1);
        if (!Number.isFinite(number)) stale();
        return { sign, digits, number };
    }
    take('place');
    if (typeof instance.name !== 'string' || !IDENT.test(instance.name)) stale();
    take(instance.name);
    take('at');
    take('(');
    const at = [literal()];
    take(',');
    at.push(literal());
    take(',');
    at.push(literal());
    const close = take(')');
    function optionalAngle(keyword) {
        if (tokens[i]?.value !== keyword) return null;
        take(keyword);
        return literal();
    }
    const rot = optionalAngle('rot');
    const turn = optionalAngle('turn');
    if (take(';').end !== source.length) stale();
    if (i !== tokens.length || !Array.isArray(instance.at) || instance.at.length !== 3 ||
        at.some((v, axis) => v.number !== instance.at[axis]) ||
        ((rot?.number ?? 0) % 360 + 360) % 360 !== instance.rotation ||
        (turn?.number ?? 0) !== instance.turn) stale();
    return { start, end, source, at, close, rot, turn, comments };
}

function range(text, instance) {
    const { start, end } = locate(text, instance);
    return { start, end };
}

// The scene lexer accepts decimal literals, without exponential notation.
function decimal(number) {
    const raw = String(number);
    if (!raw.includes('e')) return raw;
    const [mantissa, exponent] = Math.abs(number).toString().split('e');
    const digits = mantissa.replace('.', '');
    const point = 1 + Number(exponent);
    const sign = number < 0 ? '-' : '';
    if (point <= 0) return sign + '0.' + '0'.repeat(-point) + digits;
    if (point >= digits.length) return sign + digits.padEnd(point, '0');
    return sign + digits.slice(0, point) + '.' + digits.slice(point);
}

function checkTransform({ at, rotation, turn }) {
    if (!Array.isArray(at) || at.length !== 3 || [0, 1, 2].some(axis =>
        !Number.isFinite(at[axis]) || Math.abs(at[axis]) > MAX_COORD)) {
        throw new Error('Каждая из трёх координат должна быть числом от −1 000 000 до 1 000 000.');
    }
    if (![0, 90, 180, 270].includes(rotation)) throw new Error('Допустимые повороты rot — 0°, 90°, 180° и 270°.');
    if (!Number.isFinite(turn)) throw new Error('Угол turn должен быть конечным числом.');
}

function update(place, instance, action) {
    const { start, end, source, at, close, rot, turn } = place;
    const parts = [];
    let cursor = 0;
    function patch(left, right, value) {
        parts.push(source.slice(cursor, left), value);
        cursor = right;
    }
    function replace(field, value) {
        const { sign, digits } = field;
        if (field.number === value) return;
        if (sign && value >= 0) {
            // Avoid joining the keyword and the number when changing "turn-5" to "turn 5".
            const space = /\w/.test(source[sign.start - 1]) && sign.end === digits.start;
            patch(sign.start, sign.end, space ? ' ' : '');
        }
        patch(digits.start, digits.end, decimal(sign ? Math.abs(value) : value));
    }
    at.forEach((field, axis) => replace(field, action.at[axis]));
    if (rot) {
        if (action.rotation !== instance.rotation) replace(rot, action.rotation);
    } else if (action.rotation) {
        const gap = source.startsWith('turn', close.end) ? ' ' : '';
        patch(close.end, close.end, ' rot ' + action.rotation + gap);
    }
    if (turn) replace(turn, action.turn);
    else if (action.turn) {
        const pos = rot ? rot.digits.end : close.end;
        patch(pos, pos, ' turn ' + decimal(action.turn));
    }
    parts.push(source.slice(cursor));
    return { start, end, text: parts.join('') };
}

function remove(text, place) {
    const { start, end, comments } = place;
    const left = text.lastIndexOf('\n', start - 1) + 1;
    const newline = text.indexOf('\n', end);
    const right = newline === -1 ? text.length : newline + 1;
    if (comments.length) return { start, end, text: comments.join(' ') };
    if (/^[ \t]*$/.test(text.slice(left, start)) && /^[ \t\r\n]*$/.test(text.slice(end, right))) {
        return { start: left, end: right, text: '' };
    }
    return { start, end, text: '' };
}

function append(text, layout, action) {
    const { name, at, rotation, turn } = action;
    if (typeof name !== 'string' || !IDENT.test(name) || !layout.models.some(m => m?.name === name)) {
        throw new Error('Выберите модель, объявленную в сцене.');
    }
    if (layout.instances.length >= MAX_INSTANCES) throw new Error('В сцене уже 100 000 размещений.');
    const indent = topLevel(text, text.length);
    const eol = text.match(/\r?\n/)?.[0] ?? '\n';
    const prefix = text && !text.endsWith('\n') ? eol : '';
    const suffix = text.endsWith('\n') ? eol : '';
    let line = 'place ' + name + ' at (' + at.map(decimal).join(', ') + ')';
    if (rotation) line += ' rot ' + rotation;
    if (turn) line += ' turn ' + decimal(turn);
    return { start: text.length, end: text.length, text: prefix + indent + line + ';' + suffix };
}

function edit(text, layout, action) {
    checkSource(text);
    if (!Array.isArray(layout?.models) || !Array.isArray(layout?.instances) ||
        !['set', 'add', 'delete'].includes(action?.kind)) throw new Error('Неизвестная команда редактора сцены.');
    if (action.kind !== 'delete') checkTransform(action);
    let change;
    if (action.kind === 'add') change = append(text, layout, action);
    else {
        if (!Number.isSafeInteger(action.index) || action.index < 0 || !layout.instances[action.index]) {
            throw new Error('Выберите существующее размещение.');
        }
        const instance = layout.instances[action.index];
        const place = locate(text, instance);
        change = action.kind === 'delete' ? remove(text, place) : update(place, instance, action);
    }
    const size = Buffer.byteLength(text) - Buffer.byteLength(text.slice(change.start, change.end)) +
        Buffer.byteLength(change.text);
    if (size > MAX_BYTES) throw new Error('После правки размер сцены превысит 1 МиБ.');
    return change;
}

module.exports = { edit, range };
