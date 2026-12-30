#!/usr/bin/env python3
"""Rebuild the IsoScene README cover, gallery plates and cover research sheets.

Published outputs (lossless WebP):
  docs/cover.webp
  examples/studio/cat-armchair.webp
  examples/workshop/workshop.webp
  examples/workshop/generator-views.webp
  examples/workshop/generator-finish.webp
  examples/first-scene.webp

Working comparisons (not published, under .agent/out/cover/):
  palette-sheet.png, cover-a-cobalt-lemon.png, cover-b-vermilion-charcoal.png,
  mark-24-48.png, notes.md and readme-preview-{light,dark}-{900,360}.png

Requirements:
  * iso-scene built from this source tree (Blood filters are needed for the
    risograph shadow, paper grain and patina plate)
  * Python 3 with Pillow
  * Chromium (headless screenshot) and cwebp (lossless WebP)
  * system fonts: URW Gothic, Ubuntu Sans, Ubuntu Mono, DejaVu Sans, DejaVu Sans Mono

Run from anywhere:
  python3 tools/cover/build.py
"""
from __future__ import annotations

import argparse
import json
import os
import shutil
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
TOOLS = Path(__file__).resolve().parent
TEMPLATES = TOOLS / "templates"
TMP = ROOT / ".agent" / "tmp" / "cover-build"
RENDERS = TMP / "renders"
PARTS = TMP / "parts"
RESEARCH = ROOT / ".agent" / "out" / "cover"

CHOSEN = "vermilion"
PALETTES_FILE = TOOLS / "palettes.json"

GRAIN_PAPER = dict(ink="#F4EEE2", density="0.05", seed="11")
GRAIN_COBALT = dict(ink="#17306B", density="0.055", seed="7")
GRAIN_INK = dict(ink="#1A1715", density="0.045", seed="13")

RISO_STENCIL = dict(ink="#E8452C", deep="#F4EEE2")

PATINA_ARGS = [
    "--filter-param", "seed=42",
    "--filter-param", "scale=3.2",
    "--filter-param", "rust=0.45",
    "--filter-param", "wear=0.78",
    "--filter-param", "grime=0.16",
    "--filter-param", "metal=0.75",
    "--filter-param", "outline=1",
]

DETAIL_CROP = (210, 205, 690, 381)  # x0, y0, x1, y1 in close-up render pixels
DETAIL_PAPER = (251, 247, 237, 255)


def run(cmd: list[str], cwd: Path = ROOT) -> None:
    subprocess.run([str(c) for c in cmd], cwd=str(cwd), check=True,
                   stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)


def file_url(path: Path) -> str:
    return path.resolve().as_uri()


def fill(template: str, mapping: dict[str, str]) -> str:
    out = template
    for key, value in mapping.items():
        out = out.replace("{{" + key + "}}", value)
    if "{{" in out:
        missing = out[out.index("{{"): out.index("}}") + 2]
        raise RuntimeError(f"unfilled placeholder {missing}")
    return out


def chromium(html: Path, png: Path, width: int, height: int) -> None:
    profile = TMP / "chromium-profile"
    profile.mkdir(parents=True, exist_ok=True)
    png.parent.mkdir(parents=True, exist_ok=True)
    subprocess.run([
        "chromium", "--headless=new", "--no-sandbox", "--disable-gpu",
        "--hide-scrollbars", f"--user-data-dir={profile}",
        f"--window-size={width},{height}", f"--screenshot={png}", file_url(html),
    ], check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


def to_webp(png: Path, webp: Path) -> None:
    webp.parent.mkdir(parents=True, exist_ok=True)
    run(["cwebp", "-quiet", "-lossless", "-z", "9", "-exact", png, "-o", webp])


class Builder:
    def __init__(self, iso: str):
        self.iso = iso
        self.riso_filter = TOOLS / "cover_riso.blood"
        self.patina_filter = ROOT / "filters" / "patina.blood"
        self.palettes = json.loads(PALETTES_FILE.read_text(encoding="utf-8"))

    def iso_run(self, *args: str | Path) -> None:
        run([self.iso, *args], cwd=ROOT)

    def iso_render(self, scene: str, out: Path, *extra: str | Path) -> Path:
        out.parent.mkdir(parents=True, exist_ok=True)
        self.iso_run("render", scene, *extra, "-o", out)
        return out

    def filter_render(self, scene: str, out: Path, filter_path: Path,
                      params: dict[str, str], style: bool = True) -> Path:
        if not filter_path.exists():
            raise SystemExit(f"filter not found: {filter_path}")
        args: list[str | Path] = []
        if style:
            args += ["--style", "pixel-art", "--palette", "64"]
        args += ["--filter", filter_path]
        for k, v in params.items():
            args += ["--filter-param", f"{k}={v}"]
        return self.iso_render(scene, out, *args)

    def prepare(self) -> None:
        for d in (TMP, RENDERS, PARTS, RESEARCH):
            d.mkdir(parents=True, exist_ok=True)
        if not self.patina_filter.exists():
            raise SystemExit(
                "filters/patina.blood is missing; this generator needs the current "
                "source tree with Blood filters (cargo build --release)")

    # ---------------------------------------------------------------- renders
    def render_all(self) -> dict[str, Path]:
        r: dict[str, Path] = {}
        r["workshop"] = self.iso_render(
            "examples/workshop/workshop.scene", RENDERS / "workshop.png",
            "--style", "pixel-art", "--palette", "64")
        r["cat"] = self.iso_render(
            "examples/studio/cat-armchair.scene", RENDERS / "cat-armchair.png",
            "--style", "pixel-art", "--palette", "64")
        r["first"] = self.iso_render(
            "examples/first-scene.scene", RENDERS / "first-scene.png",
            "--style", "pixel-art", "--palette", "64")
        r["gen_iso"] = self.iso_render(
            "examples/workshop/generator.scene", RENDERS / "generator.png",
            "--style", "pixel-art", "--palette", "64")
        r["gen_top"] = self.iso_render(
            "examples/workshop/generator.scene", RENDERS / "gen-top.png", "--view", "top")
        r["gen_side"] = self.iso_render(
            "examples/workshop/generator.scene", RENDERS / "gen-side.png",
            "--view", "side", "--rotate", "270")
        r["close_base"] = self.iso_render(
            "examples/workshop/generator-close.scene", RENDERS / "close-base.png",
            "--style", "pixel-art", "--palette", "64")
        r["close_patina"] = self.filter_render(
            "examples/workshop/generator-close.scene", RENDERS / "close-patina.png",
            self.patina_filter, {"seed": "42", "scale": "3.2", "rust": "0.45",
                                  "wear": "0.78", "grime": "0.16", "metal": "0.75",
                                  "outline": "1"})
        r["grain_paper"] = self.filter_render(
            "examples/workshop/workshop.scene", RENDERS / "grain-paper.png",
            self.riso_filter, {"mode": "grain", **GRAIN_PAPER})
        r["grain_cobalt"] = self.filter_render(
            "examples/workshop/workshop.scene", RENDERS / "grain-cobalt.png",
            self.riso_filter, {"mode": "grain", **GRAIN_COBALT})
        r["grain_ink"] = self.filter_render(
            "examples/workshop/workshop.scene", RENDERS / "grain-ink.png",
            self.riso_filter, {"mode": "grain", **GRAIN_INK})
        r["riso_stencil"] = self.filter_render(
            "examples/workshop/workshop.scene", RENDERS / "riso-vermilion-stencil.png",
            self.riso_filter, {"mode": "stencil", **RISO_STENCIL})
        r["parts"] = self.render_parts()
        self.render_details(r["close_base"], r["close_patina"])
        r["detail_base"] = RENDERS / "detail-base.png"
        r["detail_patina"] = RENDERS / "detail-patina.png"
        return r

    def render_parts(self) -> dict[str, Path]:
        specs = {
            "tank": ("fuel_tank", 84, (3.7, 2.4, 1.25), (0.25, 0.25, 0)),
            "engine": ("engine", 96, (2.2, 2.5, 2.0), (0.25, 0.25, 0)),
            "panel": ("control_box", 96, (1.5, 2.2, 1.8), (0.25, 0.25, 0)),
            "frame": ("roll_frame", 72, (4.7, 3.3, 4.1), (0.25, 0.25, 0)),
            "alt": ("alternator", 120, (1.55, 2.15, 1.75), (0.25, 0.2, 0)),
        }
        model = ROOT / "examples" / "workshop" / "generator.model"
        out: dict[str, Path] = {}
        for name, (obj, scale, canvas, place) in specs.items():
            scene = PARTS / f"part-{name}.scene"
            rel = os.path.relpath(model, PARTS)
            scene.write_text(
                "version 1;\n"
                f'include "{rel}";\n\n'
                "render iso;\n"
                f"scale {scale};\n"
                f"canvas ({canvas[0]}, {canvas[1]}, {canvas[2]});\n"
                "sun (135, 55);\nambient 0.38;\nshadow (0.3, 0.55);\nhalo (10, 1.5);\n"
                "background transparent;\n\n"
                f"place {obj} at ({place[0]}, {place[1]}, {place[2]}) rot 0;\n",
                encoding="utf-8")
            out[name] = self.iso_render(
                str(scene.relative_to(ROOT)), PARTS / f"part-{name}.png",
                "--style", "pixel-art", "--palette", "64")
        return out

    def render_details(self, base: Path, patina: Path) -> None:
        from PIL import Image
        for src, dst in ((base, RENDERS / "detail-base.png"),
                         (patina, RENDERS / "detail-patina.png")):
            im = Image.open(src).convert("RGBA")
            paper = Image.new("RGBA", im.size, DETAIL_PAPER)
            paper.alpha_composite(im)
            crop = paper.crop(DETAIL_CROP)
            crop = crop.resize((crop.width * 2, crop.height * 2), Image.NEAREST)
            crop.convert("RGB").save(dst)

    # ---------------------------------------------------------------- html
    def write_html(self, name: str, template: str, mapping: dict[str, str]) -> Path:
        html = TMP / name
        html.write_text(fill((TEMPLATES / template).read_text(encoding="utf-8"), mapping),
                        encoding="utf-8")
        return html

    def build_published(self, r: dict[str, Path]) -> None:
        # Cover (Vermilion on Charcoal).
        cover_html = self.write_html("cover.html", "cover.html", {
            "GRAIN": file_url(r["grain_paper"]),
            "RISO_STENCIL": file_url(r["riso_stencil"]),
            "WORKSHOP": file_url(r["workshop"]),
        })
        cover_png = TMP / "cover.png"
        chromium(cover_html, cover_png, 1600, 900)

        # Gallery plate: three projections.
        views_html = self.write_html("views.html", "views.html", {
            "GRAIN": file_url(r["grain_ink"]),
            "GEN_ISO": file_url(r["gen_iso"]),
            "GEN_TOP": file_url(r["gen_top"]),
            "GEN_SIDE": file_url(r["gen_side"]),
        })
        views_png = TMP / "views.png"
        chromium(views_html, views_png, 1400, 840)

        # Gallery plate: base vs patina.
        finish_html = self.write_html("finish.html", "finish.html", {
            "GRAIN": file_url(r["grain_ink"]),
            "CLOSE_BASE": file_url(r["close_base"]),
            "CLOSE_PATINA": file_url(r["close_patina"]),
            "DETAIL_BASE": file_url(r["detail_base"]),
            "DETAIL_PATINA": file_url(r["detail_patina"]),
        })
        finish_png = TMP / "finish.png"
        chromium(finish_html, finish_png, 1400, 1110)

        to_webp(cover_png, ROOT / "docs" / "cover.webp")
        to_webp(views_png, ROOT / "examples" / "workshop" / "generator-views.webp")
        to_webp(finish_png, ROOT / "examples" / "workshop" / "generator-finish.webp")
        to_webp(r["workshop"], ROOT / "examples" / "workshop" / "workshop.webp")
        to_webp(r["cat"], ROOT / "examples" / "studio" / "cat-armchair.webp")
        to_webp(r["first"], ROOT / "examples" / "first-scene.webp")

        self.cover_png = cover_png

    def build_research(self, r: dict[str, Path]) -> None:
        # Alternate cover: Cobalt & Lemon, exploded parts sheet.
        alt_html = self.write_html("cover-alt.html", "cover-alt.html", {
            "GRAIN": file_url(r["grain_cobalt"]),
            "WORKSHOP": file_url(r["workshop"]),
            "GENERATOR": file_url(r["gen_iso"]),
            "PART_FRAME": file_url(r["parts"]["frame"]),
            "PART_TANK": file_url(r["parts"]["tank"]),
            "PART_ENGINE": file_url(r["parts"]["engine"]),
            "PART_ALT": file_url(r["parts"]["alt"]),
            "PART_PANEL": file_url(r["parts"]["panel"]),
        })
        alt_png = RESEARCH / "cover-a-cobalt-lemon.png"
        chromium(alt_html, alt_png, 1600, 900)

        # Palette comparison sheet (cards re-create the six 360 px mini covers).
        cards = []
        for i, p in enumerate(self.palettes["palettes"], 1):
            def stars(n: int) -> str:
                return "●" * n + "○" * (5 - n)
            sw = "".join(
                f'<div class="sw"><span class="chip" style="background:{hx}"></span>'
                f'<span class="swl">{label}</span><b>{hx}</b></div>'
                for label, hx in (("фон", p["bg"]), ("текст", p["ink"]),
                                  ("второй", p["secondary"]), ("акцент", p["accent"])))
            cards.append(f'''
<section class="card">
  <div class="card-head">
    <div class="num">{i:02d}</div>
    <div class="names"><div class="ru">{p["name_ru"]}</div><div class="en">{p["name_en"]}, {p["kind"]}, {p["origin"]}</div></div>
  </div>
  <div class="mini" style="background:{p["bg"]};color:{p["ink"]}">
    <div class="m-grid" style="border-color:{p["ink"]}22"></div>
    <div class="m-shape" style="background:{p["accent"]}"></div>
    <div class="m-title">IsoScene</div>
    <div class="m-slogan" style="color:{p["ink"]}">Turn code into art</div>
    <div class="m-scene"><img src="{file_url(r["workshop"])}" alt="" width="885" height="849"></div>
    <div class="m-code" style="background:{p["code_bg"]};color:{p["code_fg"]}"><span style="color:{p["code_kw"]}">place</span> generator at (4.95, 5.35, 0) rot 0;</div>
    <div class="m-edge" style="background:{p["secondary"]}"></div>
  </div>
  <div class="swatches">{sw}</div>
  <div class="scores">
    <div><span>Дистанция от RЯ</span><b>{stars(p["ratings"][0])}</b></div>
    <div><span>Миниатюра 360 px</span><b>{stars(p["ratings"][1])}</b></div>
    <div><span>Сцена главная</span><b>{stars(p["ratings"][2])}</b></div>
  </div>
  <p class="note">{p["note"]}</p>
</section>''')
        sheet_html = self.write_html("palette-sheet.html", "palette-sheet.html",
                                     {"CARDS": "".join(cards)})
        chromium(sheet_html, RESEARCH / "palette-sheet.png", 1200, 1110)

        # Mark silhouette check.
        light = (TOOLS / "mark-light.svg").read_text(encoding="utf-8")
        dark = (TOOLS / "mark-dark.svg").read_text(encoding="utf-8")
        mark_html = self.write_html("mark-check.html", "mark-check.html", {
            "MARK_192": light, "MARK_96": light, "MARK_48": light,
            "MARK_24": light, "DARK_96": dark, "DARK_48": dark, "DARK_24": dark,
        })
        chromium(mark_html, RESEARCH / "mark-24-48.png", 1120, 410)

        shutil.copyfile(self.cover_png, RESEARCH / "cover-b-vermilion-charcoal.png")
        shutil.copyfile(ROOT / "docs" / "cover.webp", RESEARCH / "cover-chosen.webp")
        self.write_notes()

    def write_notes(self) -> None:
        lines = [
            "# IsoScene — визуальный поиск (рабочая записка)",
            "",
            "Рабочие материалы, не публикуются в репозитории. Публикуемая обложка — "
            "`docs/cover.webp`; палитры и HEX ниже сохранены в `tools/cover/palettes.json`.",
            "",
            "## Что смотрел",
            "",
            "- [RЯ Switch](https://github.com/Foxkovsky/rya-switch) — обложка `assets/cover.svg` "
            "(тёмно-синий `#102032`, мята `#70E8CB`, тёплый оранжевый `#FFCA80`, клавиши-кейкапы). "
            "Взято только требование тщательности; палитра, знак и раскладка не повторяются.",
            "- [Plastic model kit — Wikipedia](https://en.wikipedia.org/wiki/Plastic_model_kit) — "
            "литники (sprue/runner), коробочная графика, сборка из деталей; идея полосы «One model, five parts».",
            "- [Risograph — Wikipedia](https://en.wikipedia.org/wiki/Risograph) — "
            "спотовые краски, ограниченная палитра, растровые точки, неточная приводка, бумага и зерно; "
            "отсюда киноварный оттиск и зерно, сгенерированные Blood-фильтром `cover_riso.blood`.",
            "- [Isometric projection — Wikipedia](https://en.wikipedia.org/wiki/Isometric_projection) — "
            "2:1 изометрия, ортогональные проекции, технический рисунок; отсюда композиция трёх проекций.",
            "- [Penguin Books — Wikipedia](https://en.wikipedia.org/wiki/Penguin_Books) — "
            "горизонтальная сетка, цветовые серии, сдержанная типографика; повлияло на дисциплину полей и подписей.",
            "",
            "## Палитры",
            "",
            "| Палитра | Тип | Фон | Текст | Второй | Акцент | Источник | Оценка (RЯ / миниатюра / сцена) |",
            "| --- | --- | --- | --- | --- | --- | --- | --- |",
        ]
        for p in self.palettes["palettes"]:
            r = p["ratings"]
            lines.append(
                f'| {p["name_ru"]} ({p["name_en"]}) | {p["kind"]} | `{p["bg"]}` | `{p["ink"]}` | '
                f'`{p["secondary"]}` | `{p["accent"]}` | {p["origin"]} | {r[0]}/5 · {r[1]}/5 · {r[2]}/5 |')
        lines += [
            "",
            "Сравнительный лист: `palette-sheet.png` (карточки 360 px, как миниатюра в GitHub).",
            "Во всех карточках один и тот же реальный рендер мастерской в исходных цветах и одна строка кода.",
            "",
            "## Обложки для двух лучших палитр",
            "",
            "- `cover-a-cobalt-lemon.png` — «Кобальт и лимон», композиция «сборочный лист»: "
            "собранная мастерская на бумажном листе и нижняя полоса с разобранным генератором "
            "на пять деталей; строка исходника подписывает топливный бак (`generator.model`, строка 45).",
            "- `cover-b-vermilion-charcoal.png` (выбрана, `cover-chosen.webp`) — «Киноварь на угле», "
            "композиция «ночной плакат / арт-бук»: одна строка `IsoScene`, слоган в две строки, "
            "реальный рендер мастерской поверх киноварного круга и сдвинутого Blood-оттиска (stencil), "
            "зерно бумаги тоже сгенерировано Blood.",
            "",
            "## Почему выбрана «Киноварь на угле»",
            "",
            "- Дальше всего от RЯ: тёплый уголь и киноварь, бумажный текст, нет синего, мяты и оранжевого RЯ.",
            "- Лучше всех читается в миниатюре 360 px: одна строка названия, две строки слогана, один крупный объект.",
            "- Сильнее всего показывает «Turn code into art»: строгий код в рамке и печатный оттиск как произведение.",
            "- Мастерская остаётся главным героем: 700 px из 1600 отдано реальному рендеру в исходных цветах; "
            "киноварь и оттиск лишь поддерживают его.",
            "- Кобальтовая обложка оставлена вторым вариантом: она светлее и нагляднее объясняет разбор на детали, "
            "но в миниатюре её нижняя полоса читается как мелкая служебная строка.",
            "",
            "## Проверка",
            "",
            "- Обе обложки и лист палитр прогнаны через `unslop-anything` (0 замечаний) и `impeccable detect` "
            "(0 замечаний для выбранной обложки; на светлых листах он помечает бумагу как cream-palette — это осознанный riso-фон из палитры).",
            "- Знак: `mark-24-48.png` (24 и 48 px, чёрный силуэт и тёмный фон).",
            "- README: `readme-preview-light-900.png`, `readme-preview-light-360.png`, "
            "`readme-preview-dark-900.png`, `readme-preview-dark-360.png` (генерируются `tools/cover/build.py` "
            "из настоящих README.md и README.ru.md).",
            "- По навыкам unslop / impeccable / unslop-anything: убраны side-stripe, жёсткие смещённые тени, "
            "широкий трекинг и средние точки в мелкой мете, поднят минимальный кегль, добавлены alt и размеры изображений; "
            "Modern Web Guidance: семантика figure/figcaption, alt, width/height, text-wrap: balance и приоритеты загрузки в превью.",
            "- Параметры Blood: `cover_riso.blood` — `mode=stencil ink=#E8452C deep=#F4EEE2`; "
            "зерно `mode=grain ink=#F4EEE2 density=0.05 seed=11`; `patina.blood` — "
            "`seed=42, scale=3.2, rust=0.45, wear=0.78, grime=0.16, metal=0.75, outline=1`.",
            "",
        ]
        (RESEARCH / "notes.md").write_text("\n".join(lines), encoding="utf-8")

    # ---------------------------------------------------------------- previews
    def _enhance_preview_images(self, body: str) -> str:
        """Set dimensions and loading priority for preview HTML (Modern Web Guidance)."""
        from PIL import Image
        import re

        def repl(m: re.Match[str]) -> str:
            tag = m.group(0)
            src_m = re.search(r'src="([^"]+)"', tag)
            if not src_m:
                return tag
            src_attr = src_m.group(1)
            local = src_attr if not src_attr.startswith("http") else None
            if local and 'width="' not in tag and 'height="' not in tag:
                path = ROOT / local
                if path.exists():
                    with Image.open(path) as im:
                        w, h = im.size
                    tag = tag[:-1] + f' width="{w}" height="{h}">'
            if not getattr(self, "_preview_hero_done", False):
                tag = tag[:-1] + ' fetchpriority="high" decoding="async">'
                self._preview_hero_done = True
            else:
                tag = tag[:-1] + ' loading="lazy" decoding="async">'
            return tag

        return re.sub(r"<img\b[^>]*>", repl, body)

    def build_readme_previews(self) -> None:
        try:
            import markdown  # type: ignore
        except Exception:
            print("skip README previews: python3-markdown is not installed")
            return
        from PIL import Image
        previews = [
            ("README.md", "en", "#ffffff", "#1f2328", "#f6f8fa", "#d0d7de", "#59636e"),
            ("README.ru.md", "ru", "#0d1117", "#e6edf3", "#161b22", "#30363d", "#9198a1"),
        ]
        for filename, lang, bg, fg, code_bg, border, muted in previews:
            src = ROOT / filename
            if not src.exists():
                continue
            text = src.read_text(encoding="utf-8")
            body = markdown.markdown(text, extensions=["extra", "sane_lists", "toc"])
            self._preview_hero_done = False
            body = self._enhance_preview_images(body)
            for width in (900, 360):
                theme = "light" if bg == "#ffffff" else "dark"
                pad = 16 if width == 360 else 32
                html = f'''<!doctype html><html lang="{lang}"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1.0">
<meta name="text-scale" content="scale">
<base href="{ROOT.as_uri()}/">
<style>
*{{box-sizing:border-box}}
html,body{{margin:0;padding:0;background:{bg};width:{width}px}}
body{{color:{fg};font-family:-apple-system,BlinkMacSystemFont,"Segoe UI","Noto Sans",Helvetica,Arial,sans-serif;font-size:16px;line-height:1.5}}
.markdown-body{{width:{width}px;margin:0;padding:24px {pad}px 40px;overflow-wrap:break-word}}
h1,h2,h3{{font-weight:600;line-height:1.25;margin:24px 0 16px;text-wrap:balance}}
h1{{font-size:2em;border-bottom:1px solid {border};padding-bottom:.3em}}
h2{{font-size:1.5em;border-bottom:1px solid {border};padding-bottom:.3em}}
h3{{font-size:1.25em}}
p{{margin:0 0 16px}}
a{{color:{'#0969da' if theme == 'light' else '#4493f8'};text-decoration:none}}
img{{max-width:100%;height:auto}}
code{{font-family:ui-monospace,SFMono-Regular,"DejaVu Sans Mono",monospace;font-size:85%;background:{code_bg};padding:.2em .4em;border-radius:6px}}
pre{{background:{code_bg};border-radius:6px;padding:16px;overflow-x:auto;max-width:100%;margin:0 0 16px}}
pre code{{background:none;padding:0;font-size:85%;white-space:pre;display:block}}
table{{border-collapse:collapse;display:block;max-width:100%;width:max-content;overflow-x:auto;margin:0 0 16px}}
th,td{{border:1px solid {border};padding:6px 13px}}
th{{font-weight:600;background:{code_bg}}}
blockquote{{margin:0 0 16px;padding:0 1em;color:{muted};border-left:.25em solid {border}}}
hr{{border:0;border-top:1px solid {border};margin:24px 0}}
ul,ol{{padding-left:2em;margin:0 0 16px}}
li+li{{margin-top:.25em}}
</style></head><body><article class="markdown-body">{body}</article>
<script>document.documentElement.setAttribute("data-h", document.documentElement.scrollHeight);</script></body></html>'''
                safe = Path(filename).stem.replace(".", "-")
                page = TMP / f"preview-{safe}-{theme}-{width}.html"
                page.write_text(html, encoding="utf-8")
                out = RESEARCH / f"readme-preview-{theme}-{width}.png"
                # Render tall, then trim the empty background at the foot of the page.
                tall = 17000 if width == 900 else 24000
                chromium(page, out, width, tall)
                im = Image.open(out).convert("RGB")
                bg_rgb = tuple(int(bg[i:i + 2], 16) for i in (1, 3, 5))
                px = im.load()
                w, h = im.size
                bottom = h
                while bottom > 1:
                    if any(px[x, bottom - 1] != bg_rgb for x in range(0, w, 3)):
                        break
                    bottom -= 1
                bottom = min(h, bottom + 28)
                im.crop((0, 0, w, bottom)).save(out)


def find_iso(arg: str | None) -> str:
    if arg:
        return arg
    env = os.environ.get("ISO_SCENE")
    if env:
        return env
    local = ROOT / "target" / "release" / "iso-scene"
    if local.exists():
        return str(local)
    found = shutil.which("iso-scene")
    if found:
        return found
    raise SystemExit("iso-scene binary not found; pass --iso PATH or build target/release/iso-scene")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--iso", help="path to iso-scene built from this source tree")
    parser.add_argument("--skip-research", action="store_true",
                        help="only rebuild published docs/cover.webp and examples/*.webp")
    parser.add_argument("--skip-previews", action="store_true",
                        help="skip README light/dark 360/900 previews")
    parser.add_argument("--only-previews", action="store_true",
                        help="only regenerate README previews from the current README files")
    args = parser.parse_args()

    builder = Builder(find_iso(args.iso))
    builder.prepare()
    if args.only_previews:
        if not args.skip_previews:
            builder.build_readme_previews()
        return 0
    renders = builder.render_all()
    builder.build_published(renders)
    if not args.skip_research:
        builder.build_research(renders)
        if not args.skip_previews:
            builder.build_readme_previews()
    print("built docs/cover.webp, examples/*.webp and research sheets in .agent/out/cover/")
    return 0


if __name__ == "__main__":
    sys.exit(main())
