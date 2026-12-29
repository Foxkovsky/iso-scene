'use strict';

const fs = require('fs');
const path = require('path');

function directivesOnly(text) {
    return text
        .replace(/"(?:\\.|[^"\\])*"|\/\*[\s\S]*?\*\/|\/\/[^\n]*/g, ' ');
}

function isOrtho(text) {
    return /\brender\s+(?:top|front|side)\s*;/.test(directivesOnly(text));
}

// A model has no export scale of its own. Furniture libraries ship a sibling
// scene with its intended scale. Use it for both the panel and sprite command.
function modelScale(file) {
    if (!file.endsWith('.model')) return [];
    const scene = file.slice(0, -6) + '.scene';
    if (!fs.existsSync(scene)) return [];
    const directives = directivesOnly(fs.readFileSync(scene, 'utf8'));
    const scale = directives.match(/\bscale\s+(\d+)\s*;/);
    return scale ? ['--scale', scale[1]] : [];
}

// Keep discovery consistent with the Tiled importer. Never follow links
// into an unrelated project or index generated models as library entries.
function* modelFiles(root, relative = '') {
    let entries;
    try {
        entries = fs.readdirSync(path.join(root, relative), { withFileTypes: true });
    } catch { return; }
    for (const entry of entries) {
        const name = entry.name;
        if (name.startsWith('.') || ['old', 'out', 'target', 'node_modules'].includes(name)) continue;
        const item = relative ? relative + '/' + name : name;
        if (entry.isFile() && name.endsWith('.model')) yield item;
        if (entry.isDirectory()) yield* modelFiles(root, item);
    }
}

function library(file, folders) {
    const roots = folders.map(f => f.uri.fsPath);
    for (let dir = path.dirname(file); ; dir = path.dirname(dir)) {
        roots.push(dir);
        if (dir === path.dirname(dir)) break;
    }
    for (const root of roots) {
        const dir = path.basename(root) === 'objects' ? root : path.join(root, 'objects');
        if (!fs.existsSync(path.join(dir, 'shared', 'character.model'))) continue;
        return { dir, entries: [...modelFiles(dir)].sort() };
    }
    return { entries: [] };
}

async function sheet(run, source, base, dir, scaleArgs) {
    await run(['sprites', source, '--base', base, '--views', '4', '--pivot', 'center',
        '--projection', 'iso', '--inspect', ...scaleArgs, '-o', dir], base);
    const read = name => JSON.parse(fs.readFileSync(path.join(dir, name), 'utf8'));
    const manifest = read('sheet.json');
    const inspection = read('inspection.json');
    const images = manifest.pages.map(page => fs.readFileSync(path.join(dir, page.image)).toString('base64'));
    return { manifest, inspection, images };
}

module.exports = { isOrtho, modelScale, modelFiles, library, sheet };

// Drafts are scoped to one preview document. The compiler resolves aliases
// and parses TOML; only the host keeps editable paths and original snapshots.
class MaterialDrafts {
    constructor() { this.reset(); }
    reset() {
        this.file = '';
        this.records = new Map();
    }
    bind(file) {
        if (file !== this.file) { this.reset(); this.file = file; }
    }
    change(name, key, value) {
        const record = this.records.get(name);
        if (!record || !['color','outline','strength','specular','inner_outline_strength'].includes(key)) return false;
        record.patch = { ...record.patch, [key]:value };
        record.edited = undefined;
        return true;
    }
    async prepare(run, dir) {
        const flags = ['--material-controls'];
        const changes = new Map();
        for (const [name, record] of this.records) {
            if (!Object.keys(record.patch).length) continue;
            const patch = record.patch;
            const result = await run(['material',record.path,JSON.stringify(patch)], path.dirname(record.path));
            const parsed = JSON.parse(result.stdout);
            if (parsed.original !== record.original) throw Error('TOML изменился. Сбросьте черновик и повторите правку.');
            const stage = fs.mkdtempSync(path.join(dir,'material-'));
            if (parsed.image) {
                const relative = parsed.image;
                if (path.isAbsolute(relative) || relative.split(/[\\/]/).includes('..')) throw Error('Недопустимый путь текстуры');
                const image = path.join(stage,relative);
                fs.mkdirSync(path.dirname(image),{recursive:true});
                fs.copyFileSync(path.resolve(path.dirname(record.path),relative), image);
            }
            const toml = path.join(stage,'draft-' + require('crypto').randomUUID() + '.toml');
            fs.writeFileSync(toml,parsed.edited);
            flags.push('--material-preview', name,toml);
            changes.set(name,{ parsed, patch });
        }
        return {flags,changes};
    }
    accept(inspection, changes) {
        const fields = Object.create(null);
        for (const [name,data] of Object.entries(inspection.controls)) {
            const file = inspection.materials[name];
            const draft = changes.get(name);
            const old = this.records.get(name);
            if (draft && (old.path !== file || data.original !== old.original)) throw Error('Источник материала изменился');
            this.records.set(name,{path:file, original:data.original, patch:draft?.patch || {}, edited:draft?.parsed.edited});
            fields[name] = {values:draft?.parsed.values || data.values, dirty:!!draft, filename:path.basename(file)};
        }
        for (const name of this.records.keys()) if (!Object.hasOwn(fields,name)) this.records.delete(name);
        delete inspection.controls;
        return fields;
    }
}
module.exports.MaterialDrafts = MaterialDrafts;
