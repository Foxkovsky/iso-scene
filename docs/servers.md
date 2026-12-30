# Language server and MCP server

Both run from the `iso-scene` binary over stdin/stdout and need nothing
else installed.

## Language server: `iso-scene lsp`

For `.scene`, `.model` and `.walls` files:

- **diagnostics** on open, on every change and on save, from the same parser
  and evaluator as the CLI (the first error, with its code and range; an
  error inside an included model sits on the `include` line and names the
  file and position);
- **hover**: the header of an object, material or animation (also from
  included models), or the spec's words on a keyword or shape;
- **go to definition** of objects, materials and animations, also into
  included `.model` files;
- **document symbols**: objects, materials, animations;
- **completion**: keywords and shapes (with snippets) from the spec, object
  names after `place`/`use`, materials after `material`, anchors after
  `anchor`, views after `render`.

While a line is being typed, declarations above it keep working: the server
falls back to the text up to the last complete `;` or `}`.

The project root (the directory includes must stay inside) is the client's
`rootUri`, or the server's working directory.

### Neovim

```lua
vim.filetype.add({ extension = { scene = "isoscene", model = "isoscene", walls = "isoscene" } })
vim.api.nvim_create_autocmd("FileType", {
  pattern = "isoscene",
  callback = function()
    vim.lsp.start({ name = "iso-scene", cmd = { "iso-scene", "lsp" }, root_dir = vim.fn.getcwd() })
  end,
})
```

### Helix (`languages.toml`)

```toml
[language-server.iso-scene]
command = "iso-scene"
args = ["lsp"]

[[language]]
name = "iso-scene"
scope = "source.iso-scene"
file-types = ["scene", "model", "walls"]
language-servers = ["iso-scene"]
```

### VS Code

The extension in `editors/vscode` (0.4.0+) starts `iso-scene lsp` itself,
with a small built-in client and no npm dependencies. With an older CLI that
has no `lsp`, it falls back to its built-in hovers and completions.

## MCP server: `iso-scene mcp`

An [MCP](https://modelcontextprotocol.io) server for agents, over stdio (one
JSON-RPC message per line). Tools:

| Tool | Does |
|---|---|
| `check` | parse and evaluate a `.scene`, `.model` or `.walls`; `ok` with a summary (instances, bounds, animations) or the first error as `file:line:column: error[CODE]: message` |
| `render` | render to PNG (`view`: iso, top, front, side; `rotate`: one angle, or `rotations`: a list rendered into a directory in one call; optional `style` and trusted `filters`) and **return the images**, so the agent looks at what it built |
| `export` | `tiled` (with optional `walls`, `tile_layer`, `wall_order`), `voxel` or `animate` |
| `sprites` | pack the objects of one `.scene`/`.model`: `views` or `angles`, `scale`, `projection`, `pivot`, `style`, `palette` (32/64/128 for `pixel-art`), `supersample`, `atlas`, `shadow`, `filters`, `out`, `name` |
| `import` | restore a Tiled map as a `.scene`, its `.walls` and the `.model` files: `models`, `layers`, `scale`, `cell`, `out`, `name` |
| `help` | one section of the spec by topic; without one, the topic list |
| `limits` | every limit and its error code |
| `preview` | fast iterative loop (`mode`: `check`, `draft`, `final`; optional `style`, `rotate`, trusted `filters`, `label`, `include_image`, `out`); returns a session-unique immutable `snapshot_id` (`snap-1`, ...) and inline PNG |
| `inspect` | inspect a saved snapshot (`snapshot_id` / `label`) or fresh `path` in the exact render coordinate grid (margins, glow halo, supersampling). Default scene view is `detail: "summary"` (bounds, `screen_bbox`, visibility, `part_count`, placement/definition source links); pass `detail: "full"` or `include_parts: true` for per-object `visible_parts`. Pass `x` and `y` for a compact pixel pick (`<= 2 KiB`: instance, `object_id`, material, placement/definition/part source lines) |
| `multiview` | pack 1..=8 angles (default `[0, 90, 180, 270]`) onto one compact PNG contact sheet with cell rects (`include_image: false` for JSON only) |
| `zoom` | nearest-neighbor `1x..8x` crop of a saved snapshot (`snapshot_id` / `label` / `last`) or fresh `path`, by `object` (unique name), `object_id` (required for duplicate names), `(x, y, width, height)`, or `region`; missing and completely occluded objects return distinct errors (`include_image: false` for JSON only) |
| `compare` | side-by-side before/after PNG (optional 3rd diff panel) + quantitative diff metrics (`changed_pixels`, `changed_ratio`, `mean_abs_diff`, `changed_bbox`). Prefer explicit `before_snapshot`/`before_label`/`before_path` and `after_snapshot`/`after_label`/`after_path`, or unambiguous shorthand `before`/`after` (`include_image: false` for metrics JSON only) |
| `guide` | compact context-saving documentation cards (`overview`, `list`, `geometry`, `materials`, `filters`, `animation`, `examples`, `workflow`) |
| `capabilities` | machine-readable JSON manifest of projections, styles, modes, Blood filter status, bundled filters and built-in material presets |
| `materials` | search built-in core materials, semantic presets (`rusty_steel`, `wood_oak`, `worn_leather`, ...) and project `.toml` materials |

The server's working directory is the project root: every path, read or
written, must stay inside it. Images over 4 000 000 pixels are written but
not returned inline. Blood filters stay disabled unless started with
`iso-scene mcp --trust-filters`.

### Snapshots, coordinates and memory budget

- **Three separate namespaces**: `preview` returns a stable session
  `snapshot_id` (`snap-1`, `snap-2`, ...). An optional user `label` (cannot
  equal `last` or start with `snap-`) points to a snapshot without colliding
  with file paths. A `path` argument always compiles and renders the current
  file on disk. Shorthand `before`/`after` in `compare` rejects ambiguous
  label-vs-file collisions and directs you to `*_label` or `*_path`.
- **Immutable snapshots & one coordinate system**: each snapshot freezes its
  rendered pixels, compiled geometry, material geometry properties (such as
  `glow` and `edge_radius`), and source line snippets. Subsequent edits to
  `.scene`, `.model` or `.toml` files never mutate earlier snapshots.
  `inspect` and `zoom` use the exact projection, margins (including `draft`
  pixel glow halos) and supersampling of that frame.
- **Compact responses & text-only mode**: default `inspect` returns
  `detail: "summary"` without per-primitive `visible_parts`, and pixel pick
  (`x`, `y`) returns only the hit object/material/source lines (`<= 2 KiB` on
  `examples/studio/studio.scene`). Pass `detail: "full"` (or
  `include_parts: true`) to request the legacy per-object `visible_parts`
  array, and pass `include_image: false` on `preview`, `multiview`, `zoom`,
  or `compare` to omit inline PNG payloads.
- **Bounded session memory**: per-pixel pick maps are built lazily in a
  compact indexed form (~2 bytes/pixel) on first `inspect` or object `zoom`,
  never storing all 12 G-buffer channels per snapshot. The session enforces a
  byte budget (64 MiB default), evicting oldest snapshots first and reporting
  expired IDs/labels distinctly from unknown ones.

### Claude Code

From the project directory:

```bash
claude mcp add iso-scene -- iso-scene mcp
```

or in `.mcp.json`:

```json
{ "mcpServers": { "iso-scene": { "command": "iso-scene", "args": ["mcp"] } } }
```
