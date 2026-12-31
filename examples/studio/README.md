# Two rooms, one furniture kit

| [Home studio](studio.scene) · Pixel Art, 64 colors | [Reading room](reading.scene) · Loft |
| --- | --- |
| [![Home studio with desk, computer and record player](studio.webp)](studio.scene) | [![Reading nook with a sofa and a sleeping cat](reading.webp)](reading.scene) |

Both scenes use the same four model files and 28 materials. This folder contains
everything needed to render them with iso-scene 0.15.0. One unit represents 25 cm.

## Try it in VS Code

Open this folder as a trusted workspace. Open [studio.scene](studio.scene) and
click the pencil in the editor toolbar, or run `Scene: редактировать сцену`.
Run `Scene: создать сцену` in the Linux x64 VSIX to copy both rooms
and the [cat in the armchair](cat-armchair.scene) variation into a new folder.

1. Select **chair** and drag it towards the desk. Set the grid step to 0.5 or hold Shift to move freely.
2. Press **R** to rotate, **D** to duplicate, or **Delete** to remove a placement.
3. Pick **tea** in the model list and click **+**. Click the floor to place the mug.
   Set **Z** to 3 to put it on the desk, or drag the blue Z handle.
4. Click **Код** to find the corresponding `place` statement. Use Ctrl+Z to undo and Ctrl+S to save.

![The source statement, selected chair and position controls in VS Code](editor.webp)

## Reproduce the gallery

Run these commands from this directory. The editor uses a fast ISO view while you work.
The commands below apply the lighting and palette shown above.

```sh
iso-scene render studio.scene --style pixel-art --palette 64 -o studio.png
iso-scene render reading.scene --style loft -o reading.png
```

## One line moves the cat

[cat-armchair.scene](cat-armchair.scene) is a copy of `studio.scene` with one
placement changed: the cat moves from the rug into the armchair. Light, camera,
style and scale stay the same.

```diff
-place cat at (7.5, 10.5, 0) rot 0;
+place cat at (3.50, 10.25, 1.73) rot 90;
```

```sh
iso-scene render cat-armchair.scene --style pixel-art --palette 64 -o cat-armchair.png
```

![The same studio with the cat asleep in the armchair](cat-armchair.webp)

## Change the kit

- [room.model](room.model) contains the floor, walls and window.
- [furniture.model](furniture.model), [tools.model](tools.model) and [living.model](living.model)
  contain reusable furniture, desk accessories, plants and a cat.
- [materials/](materials/) defines the palette, wood, glass and fabrics.
  Save a material or model to refresh the editor.

The scene files contain 29 and 27 individual placements. The smaller objects
on a desk or shelf have their own coordinates. Moving the furniture leaves
those objects in place.

Assets © iso-scene contributors, licensed under [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/).
Credit the contributors and indicate any changes when sharing the assets.
