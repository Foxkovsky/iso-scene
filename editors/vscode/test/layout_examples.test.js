'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const cp = require('node:child_process');
const crypto = require('node:crypto');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { copyExample } = require('../new_scene');
const { edit, range } = require('../layout_source');

const repo = path.resolve(__dirname, '../../..');
const cli = process.env.ISO_SCENE || path.join(repo, 'target/release/iso-scene');
for (const [file, count] of [['studio', 29], ['reading', 27], ['cat-armchair', 29]]) {
    test(file + ' renders as a standalone project and every object is editable', t => {
        const root = fs.mkdtempSync(path.join(os.tmpdir(), 'iso-example-'));
        t.after(() => fs.rmSync(root, { recursive: true, force: true }));
        const scene = file + '.scene';
        const dir = path.dirname(copyExample(root, scene));
        assert.ok(fs.existsSync(path.join(dir, 'LICENSE-ASSETS')));
        const copy = copyExample(root, scene);
        assert.notEqual(path.dirname(copy), dir);
        const text = fs.readFileSync(path.join(dir, scene), 'utf8');
        function compile() {
            const png = 'scene-' + crypto.randomUUID() + '.png';
            const result = JSON.parse(cp.execFileSync(cli, ['layout', scene, '-o', png],
                { cwd: dir, encoding: 'utf8' }));
            assert.ok(result.image && fs.statSync(path.join(dir, png)).size > 1000);
            return result;
        }
        const data = compile();
        assert.equal(data.instances.length, count);
        for (const item of data.instances) {
            const { start, end } = range(text, item);
            assert.ok(text.slice(start, end).startsWith('place ' + item.name + ' '));
        }
        const index = data.instances.findIndex(v => v.name === 'cat');
        assert.ok(index >= 0);
        const change = edit(text, data, { kind:'set', index, at:[8,10,0], rotation:90, turn:12.5 });
        fs.writeFileSync(path.join(dir, scene), text.slice(0,change.start) + change.text + text.slice(change.end));
        const after = compile();
        assert.deepEqual(after.instances[index].at, [8,10,0]);
        assert.equal(after.instances[index].rotation, 90);
        assert.equal(after.instances[index].turn, 12.5);
    });
}
