#!/usr/bin/env python3
"""Round-trip the optional sibling library through both Tiled layouts."""
import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile
from uuid import uuid4

ENGINE = Path(__file__).resolve().parents[1]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cli", type=Path, default=ENGINE / "target/release/iso-scene")
    parser.add_argument("--objects", type=Path, default=ENGINE.parent / "objects")
    args = parser.parse_args()
    cli = args.cli.resolve()
    objects = args.objects.resolve()
    loft = ["--style", "loft", "--supersample", "2"]
    cases = [
        (ENGINE / "examples/classroom.scene", 40, [], None),
        (objects / "loft/room-lounge.scene", 19, loft, objects),
        (objects / "loft/room-loft.scene", 24, loft, objects),
        (objects / "stankin/room-machining.scene", 15, ["--style", "pixel-art"], None),
        (objects / "reading-corner.scene", 11, ["--style", "maquette", "--supersample", "2"], None),
    ]

    def run(*cmd):
        result = subprocess.run([cli, *cmd], capture_output=True, text=True)
        if result.returncode:
            raise SystemExit(f"{cmd[0]} {cmd[1]} failed: {result.stderr}")

    root = Path(os.getenv("TMPDIR") or ENGINE / ".agent/tmp")
    root.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=root, prefix="iso-library-") as temp:
        def render(source, options):
            image = Path(temp) / f"library-{uuid4()}.png"
            run("render", source, *options, "-o", image)
            return image.read_bytes()

        failed = 0
        for scene, expected, style, library in cases:
            original = render(scene, style)
            for mode in ("objects", "tiles"):
                folder = Path(temp) / f"{scene.stem}-{mode}-{uuid4()}"
                restored = folder / "back/scene.scene"
                flags = ["--tile-layer"] if mode == "tiles" else []
                run("tiled", scene, *flags, "-o", folder)
                # A round trip alone would miss a shell that hides every sprite in Tiled.
                if scene.name != "classroom.scene":
                    data = json.loads((folder / "scene.tmj").read_text())
                    layer = next(layer for layer in data["layers"] if layer["name"] == "objects")
                    if mode == "objects":
                        names = [obj["name"] for obj in layer["objects"]]
                        base = names[0]
                        if scene.name == "room-machining.scene" and names.index("tool_bench") > names.index("shop_stool"):
                            raise SystemExit("Workbench obscures the stool in front of it")
                    else:
                        ids = [gid for gid in layer["data"] if gid]
                        tiles = json.loads((folder / "objects.tsj").read_text())["tiles"]
                        first = next(t["firstgid"] for t in data["tilesets"] if t["source"] == "objects.tsj")
                        base = tiles[ids[0] - first]["type"] if len(ids) == 1 else None
                    if base not in ("studio_shell", "architecture", "platform"):
                        raise SystemExit(f"{scene.name}: room floor hidden or drawn over furniture")
                run("import-tiled", folder / "scene.tmj", "--models", library or scene,
                    "-o", restored.parent)
                run("check", restored)
                count = sum(line.startswith("place ") for line in restored.read_text().splitlines())
                same = original == render(restored, style)
                print(f"{scene.name} ({mode}): {count}/{expected} placements, "
                      f"PNG {'identical' if same else 'differs'}", flush=True)
                failed += int(not same or count != expected)
        if failed:
            raise SystemExit(f"{failed} round trips failed")


if __name__ == "__main__":
    main()
