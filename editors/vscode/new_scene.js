'use strict';
const fs = require('node:fs');
const path = require('node:path');

const blank = 'version 1;\n\nrender iso;\nscale 24;\nbackground transparent;\n';
const templates = [
    { label: 'Домашний кабинет', description: '29 предметов', file: 'studio.scene' },
    { label: 'Комната для чтения', description: '27 предметов', file: 'reading.scene' },
    { label: 'Кот в кресле', description: '29 предметов', file: 'cat-armchair.scene' },
    { label: 'Пустая сцена', description: 'Один файл .scene' }
];

// Both the development checkout and the packaged VSIX use examples/studio.
function copyExample(parent, name) {
    const root = fs.existsSync(path.join(__dirname, 'examples/studio')) ? __dirname : path.resolve(__dirname, '../..');
    const src = path.join(root, 'examples/studio');
    if (!templates.some(t => t.file && t.file === name)) throw Error('Неизвестный пример.');
    const prefix = path.join(parent, 'iso-scene-studio');
    let dest = prefix;
    for (let i = 2; ; i++) {
        try { fs.mkdirSync(dest); break; }
        catch (e) {
            if (e.code !== 'EEXIST') throw e;
            dest = prefix + '-' + i;
        }
    }
    try {
        for (const file of fs.readdirSync(src)) {
            if (/\.(model|scene)$/.test(file)) fs.copyFileSync(path.join(src, file), path.join(dest, file), fs.constants.COPYFILE_EXCL);
        }
        fs.cpSync(path.join(src, 'materials'), path.join(dest, 'materials'), { recursive: true, force: false, errorOnExist: true });
        fs.copyFileSync(path.join(root, 'LICENSE-ASSETS'), path.join(dest, 'LICENSE-ASSETS'), fs.constants.COPYFILE_EXCL);
        return path.join(dest, name);
    } catch (e) {
        fs.rmSync(dest, {recursive:true, force:true});
        throw e;
    }
}

function register(vscode, context) {
    const { workspace, window, commands, Uri } = vscode;
    context.subscriptions.push(commands.registerCommand('isoScene.newScene', async () => {
        if (!workspace.isTrusted) return window.showWarningMessage('Для редактора нужно доверенное рабочее пространство.');
        const choice = await window.showQuickPick(templates, { title: 'Новая сцена', placeHolder: 'Выберите пример или начните с пустой сцены' });
        if (!choice) return;
        const folder = workspace.workspaceFolders?.[0]?.uri;
        let uri;
        if (choice.file) {
            const [parent] = await window.showOpenDialog({
                title: 'Где создать папку iso-scene-studio с примерами и моделями?',
                defaultUri: folder, canSelectFiles: false, canSelectFolders: true, canSelectMany: false
            }) || [];
            if (!parent) return;
            if (parent.scheme !== 'file') return window.showWarningMessage('Выберите локальную папку.');
            uri = Uri.file(copyExample(parent.fsPath, choice.file));
        } else {
            uri = await window.showSaveDialog({
                title: 'Создать новый файл .scene', filters: { 'Сцена': ['scene'] },
                defaultUri: folder && Uri.joinPath(folder, 'room.scene')
            });
            if (!uri) return;
            if (uri.scheme !== 'file' || !uri.fsPath.endsWith('.scene')) return window.showWarningMessage('Выберите локальный файл .scene.');
            try { fs.writeFileSync(uri.fsPath, blank, {flag:'wx'}); }
            catch (e) {
                if (e.code !== 'EEXIST') throw e;
                return window.showWarningMessage('Файл уже существует. Выберите новое имя.');
            }
        }
        await window.showTextDocument(uri, {
            viewColumn: window.activeTextEditor?.viewColumn || vscode.ViewColumn.One, preview: false
        });
        return commands.executeCommand('isoScene.edit', uri);
    }));
}

module.exports = { register, copyExample };
