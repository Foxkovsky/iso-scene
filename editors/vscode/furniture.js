'use strict';

const fs = require('fs');
const path = require('path');

// A model has no export scale of its own. Furniture libraries ship a sibling
// scene with its intended scale. Use it for both the panel and sprite command.
function modelScale(file) {
    if (!file.endsWith('.model')) return [];
    const scene = file.slice(0, -6) + '.scene';
    if (!fs.existsSync(scene)) return [];
    const scale = fs.readFileSync(scene, 'utf8').replace(/\/\/[^\n]*/g, '').match(/\bscale\s+(\d+)\s*;/);
    return scale ? ['--scale', scale[1]] : [];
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
        const entries = [];
        for (const room of fs.readdirSync(dir, { withFileTypes: true })) {
            if (!room.isDirectory()) continue;
            for (const name of fs.readdirSync(path.join(dir, room.name))) {
                if (name.endsWith('.model')) entries.push(room.name + '/' + name);
            }
        }
        return { dir, entries: entries.sort() };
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

module.exports = { modelScale, library, sheet };
