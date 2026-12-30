#!/usr/bin/env bash
# Package the matching local CLI without modifying the extension source tree.
set -euo pipefail
out=$(realpath -m "${1:-iso-scene.vsix}")
cd "$(dirname "$0")/.."
if [[ $(uname -sm) != 'Linux x86_64' ]]; then
    echo 'Build the linux-x64 VSIX on Linux x86_64.' >&2
    exit 1
fi
cargo build --locked --release -p scene-cli
cli="${CARGO_TARGET_DIR:-target}/release/iso-scene"
version=$(node -p "require('./editors/vscode/package.json').version")
if [[ $("$cli" --version) != "iso-scene $version" ]]; then
    echo "CLI and VS Code extension versions must agree ($version)." >&2
    exit 1
fi

scratch=${TMPDIR:-"$PWD/.agent/tmp"}
mkdir -p "$scratch" "$(dirname "$out")"
stage=$(mktemp -d "$scratch/iso-package-XXXXXXXX")
trap 'rm -rf -- "$stage"' EXIT
cp -R editors/vscode/{*.js,package.json,language-configuration.json,LICENSE,README.md,media,syntaxes,.vscodeignore} "$stage/"
# Ship the built-in Console filter so it works in clean projects with no filters/ directory.
install -Dm644 filters/console.blood "$stage/filters/console.blood"
# Ship the editable examples without the GitHub screenshots.
mkdir -p "$stage/examples/studio"
cp -R examples/studio/{*.scene,*.model,materials} "$stage/examples/studio/"
cp LICENSE-ASSETS "$stage/"
install -Dm755 "$cli" "$stage/bin/iso-scene"
if [[ -n ${VSCE:-} ]]; then
    vsce=("$VSCE")
elif command -v vsce >/dev/null; then
    vsce=(vsce)
else
    vsce=(npx --yes @vscode/vsce)
fi
(cd "$stage" && "${vsce[@]}" package --target linux-x64 --no-dependencies -o "$out")
