#!/usr/bin/env python3
"""
Performance Overview for the Stinger Files README.

One compact before/after chart. Grey = pre-fix upstream v1.1.3 code path,
ember = Stinger Files. Shared logarithmic time axis so the rows are comparable.
No glow, no vignette, no decorative cards.
"""
from __future__ import annotations

import math
import subprocess
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "docs" / "readme"

W, H = 1600, 1000

BG = "#101012"
INK = "#f4f2ee"
SECONDARY = "#a9a9b2"
MUTED = "#8a8a94"
GRID = "#2a2a30"
BEFORE = "#6b6b76"
EMBER = "#ff6a1a"

FONT = "'Segoe UI', 'Helvetica Neue', Arial, sans-serif"
MONO = "'Cascadia Mono', Consolas, 'Courier New', monospace"

X0 = 600          # bar start
BAR_W = 620       # full bar width
X_END = 1530      # right edge for the speed-up column
X_LEFT = 70
ROW_TOP = 300
ROW_H = 136

# Times in seconds. (label, sublabel, before_s, after_s, before_text, after_text, speedup)
ROWS_EN = [
    ("Folder open", "Elevated instance · one folder",
     4.282, 0.064, "4282 ms", "64 ms", "67×"),
    ("Drag payload", "50,000 items",
     2.21, 0.010, "2.21 s", "0.01 s", "221×"),
    ("Read drop list", "256,000 items",
     1037.0, 0.032, "1037 s", "0.032 s", "≈32,400×"),
    ("Clipboard set", "356,000 items",
     1020.0, 0.135, "≈17 min*", "0.135 s", "≈7,500×*"),
]

ROWS_RU = [
    ("Открытие папки", "Elevated-инстанс · одна папка",
     4.282, 0.064, "4 282 мс", "64 мс", "67×"),
    ("Пакет перетаскивания", "50 000 элементов",
     2.21, 0.010, "2,21 с", "0,01 с", "221×"),
    ("Чтение drop-списка", "256 000 элементов",
     1037.0, 0.032, "1 037 с", "0,032 с", "≈32 400×"),
    ("Запись в буфер", "356 000 элементов",
     1020.0, 0.135, "≈17 мин*", "0,135 с", "≈7 500×*"),
]

LO = math.log10(0.005)
HI = math.log10(10000.0)
SPAN = HI - LO

TICKS = [
    (0.01, "10 ms"), (0.1, "100 ms"), (1.0, "1 s"), (10.0, "10 s"),
    (100.0, "100 s"), (1000.0, "1000 s"), (10000.0, "10 000 s"),
]


def frac(t: float) -> float:
    return (math.log10(t) - LO) / SPAN


def esc(s: str) -> str:
    return (s.replace("&", "&amp;").replace("<", "&lt;").replace(">", "&gt;"))


def bar_width(t: float, minimum: float = 4.0) -> float:
    return max(minimum, frac(t) * BAR_W)


def build(lang: str) -> str:
    ru = lang == "ru"
    if ru:
        brand = "STINGER FILES"
        headline = "Обзор производительности"
        subtitle = "Rusty Files v1.1.3 (серый) против Stinger Files (оранжевый). Одна машина, тот же сценарий."
        before_legend = "До · та же кодовая база v1.1.3"
        after_legend = "После · Stinger Files"
        col_scenario = "СЦЕНАРИЙ"
        col_axis = "ВРЕМЯ · ЛОГАРИФМИЧЕСКАЯ ШКАЛА"
        col_speed = "УСКОРЕНИЕ"
        rows = ROWS_RU
        foot1 = ("Замеры на одной машине Windows 11 x64 (SSD). Полосы на общей логарифмической шкале времени, "
                 "строки сопоставимы.")
        foot2 = ("* Значение для буфера обмена до фикса оценено по стоимости CIDA. База — та же кодовая ветка "
                 "v1.1.3 до фикса, а не повторный прогон официальной сборки.")
        foot3 = "Абсолютные значения зависят от железа; методика и команды — в BENCHMARKS.md."
    else:
        brand = "STINGER FILES"
        headline = "Performance Overview"
        subtitle = "Rusty Files v1.1.3 code path (grey) vs Stinger Files (ember). One machine, same scenario."
        before_legend = "Before · same v1.1.3 code path"
        after_legend = "After · Stinger Files"
        col_scenario = "SCENARIO"
        col_axis = "TIME · LOGARITHMIC SCALE"
        col_speed = "SPEED-UP"
        rows = ROWS_EN
        foot1 = ("Measured on one Windows 11 x64 machine (SSD). Bars share a logarithmic time scale, so rows are "
                 "comparable.")
        foot2 = ("* Before clipboard value estimated from the CIDA cost. Baseline is the v1.1.3 code path before "
                 "each fix, not a re-run of the official build.")
        foot3 = "Absolute times vary by hardware; methods and commands are in BENCHMARKS.md."

    parts: list[str] = []
    parts.append(
        f'<?xml version="1.0" encoding="UTF-8"?>\n'
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {W} {H}" width="{W}" height="{H}">\n'
        f'  <rect width="{W}" height="{H}" fill="{BG}"/>\n'
    )

    # Header
    parts.append(
        f'  <text x="{X_LEFT}" y="92" font-family="{FONT}" font-size="17" font-weight="600" '
        f'letter-spacing="4.5" fill="{EMBER}">{brand}</text>\n'
        f'  <text x="{X_LEFT}" y="164" font-family="{FONT}" font-size="54" font-weight="700" '
        f'letter-spacing="-0.5" fill="{INK}">{esc(headline)}</text>\n'
        f'  <text x="{X_LEFT}" y="204" font-family="{FONT}" font-size="20" fill="{SECONDARY}">'
        f'{esc(subtitle)}</text>\n'
    )

    # Legend, right aligned above the divider
    ly1, ly2 = 86, 118
    parts.append(
        f'  <rect x="1198" y="{ly1 - 12}" width="13" height="13" rx="2" fill="{BEFORE}"/>\n'
        f'  <text x="1222" y="{ly1}" font-family="{FONT}" font-size="17" fill="{SECONDARY}">'
        f'{esc(before_legend)}</text>\n'
        f'  <rect x="1198" y="{ly2 - 12}" width="13" height="13" rx="2" fill="{EMBER}"/>\n'
        f'  <text x="1222" y="{ly2}" font-family="{FONT}" font-size="17" fill="{SECONDARY}">'
        f'{esc(after_legend)}</text>\n'
    )

    # Divider + column headers
    parts.append(
        f'  <line x1="{X_LEFT}" y1="238" x2="{X_END}" y2="238" stroke="{GRID}" stroke-width="1"/>\n'
        f'  <text x="{X_LEFT}" y="272" font-family="{FONT}" font-size="16" font-weight="600" '
        f'letter-spacing="2" fill="{MUTED}">{col_scenario}</text>\n'
        f'  <text x="{X0}" y="272" font-family="{FONT}" font-size="16" font-weight="600" '
        f'letter-spacing="2" fill="{MUTED}">{col_axis}</text>\n'
        f'  <text x="{X_END}" y="272" text-anchor="end" font-family="{FONT}" font-size="16" '
        f'font-weight="600" letter-spacing="2" fill="{MUTED}">{col_speed}</text>\n'
    )

    # Grid lines and tick labels
    grid_top = ROW_TOP - 10
    grid_bottom = ROW_TOP + ROW_H * len(rows) - 28
    for value, label in TICKS:
        x = X0 + frac(value) * BAR_W
        parts.append(
            f'  <line x1="{x:.1f}" y1="{grid_top}" x2="{x:.1f}" y2="{grid_bottom}" '
            f'stroke="{GRID}" stroke-width="1"/>\n'
            f'  <text x="{x:.1f}" y="{grid_bottom + 26}" text-anchor="middle" font-family="{MONO}" '
            f'font-size="17" fill="{MUTED}">{label}</text>\n'
        )

    # Rows
    for i, (label, sub, before_s, after_s, before_txt, after_txt, speed) in enumerate(rows):
        y = ROW_TOP + i * ROW_H
        before_y = y + 16
        after_y = y + 46
        bw = bar_width(before_s)
        aw = bar_width(after_s)

        parts.append(
            f'  <text x="{X_LEFT}" y="{y + 34}" font-family="{FONT}" font-size="27" font-weight="600" '
            f'fill="{INK}">{esc(label)}</text>\n'
            f'  <text x="{X_LEFT}" y="{y + 62}" font-family="{FONT}" font-size="20" fill="{MUTED}">'
            f'{esc(sub)}</text>\n'
            f'  <rect x="{X0}" y="{before_y}" width="{bw:.1f}" height="16" rx="2" fill="{BEFORE}"/>\n'
            f'  <text x="{X0 + bw + 12:.1f}" y="{before_y + 13}" font-family="{MONO}" font-size="21" font-weight="600" '
            f'fill="#d6d6de">{before_txt}</text>\n'
            f'  <rect x="{X0}" y="{after_y}" width="{aw:.1f}" height="16" rx="2" fill="{EMBER}"/>\n'
            f'  <text x="{X0 + aw + 12:.1f}" y="{after_y + 13}" font-family="{MONO}" font-size="21" font-weight="600" '
            f'fill="{EMBER}">{after_txt}</text>\n'
            f'  <text x="{X_END}" y="{y + 48}" text-anchor="end" font-family="{FONT}" font-size="32" '
            f'font-weight="700" fill="{EMBER}">{esc(speed)}</text>\n'
        )

    # Footer
    foot_y = grid_bottom + 72
    parts.append(
        f'  <line x1="{X_LEFT}" y1="{foot_y - 22}" x2="{X_END}" y2="{foot_y - 22}" '
        f'stroke="{GRID}" stroke-width="1"/>\n'
        f'  <text x="{X_LEFT}" y="{foot_y + 8}" font-family="{FONT}" font-size="17" fill="{MUTED}">'
        f'{esc(foot1)}</text>\n'
        f'  <text x="{X_LEFT}" y="{foot_y + 34}" font-family="{FONT}" font-size="17" fill="{MUTED}">'
        f'{esc(foot2)}</text>\n'
        f'  <text x="{X_LEFT}" y="{foot_y + 60}" font-family="{FONT}" font-size="17" fill="{MUTED}">'
        f'{esc(foot3)}</text>\n'
        f'</svg>\n'
    )
    return "".join(parts)


def write_svg(path: Path, content: str) -> None:
    path.write_text(content, encoding="utf-8", newline="\n")
    print(f"  [OK] {path.relative_to(ROOT)}")


def png(svg_path: Path, png_path: Path) -> None:
    exe = None
    for p in (
        r"C:\Program Files\Google\Chrome\Application\chrome.exe",
        r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
        r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
    ):
        if Path(p).exists():
            exe = p
            break
    if not exe:
        print(f"  [WARN] no Chrome/Edge, skipped {png_path.name}")
        return
    work = svg_path.parent
    html = work / f"_tmp_{svg_path.stem}.html"
    profile = Path(tempfile.gettempdir()) / "sf-chrome-profile"
    svg = svg_path.read_text(encoding="utf-8")
    html.write_text(
        "<!doctype html><html><body style='margin:0;background:#101012'>"
        + svg + "</body></html>",
        encoding="utf-8",
    )
    try:
        subprocess.run(
            [exe, "--headless=new", "--disable-gpu", "--hide-scrollbars",
             "--force-device-scale-factor=2", f"--user-data-dir={profile}",
             f"--window-size={W},{H}", f"--screenshot={png_path}", f"file:///{html.as_posix()}"],
            check=True, capture_output=True, timeout=45,
        )
        print(f"  [OK] {png_path.relative_to(ROOT)}")
    except Exception as e:  # noqa: BLE001
        print(f"  [WARN] PNG failed for {svg_path.name}: {e}")
    finally:
        html.unlink(missing_ok=True)


def check_geometry() -> None:
    """Rough overflow check with the real Windows font metrics."""
    try:
        from PIL import ImageFont
    except Exception as e:  # noqa: BLE001
        print(f"  [WARN] Pillow missing, no text check: {e}")
        return
    fonts = Path(r"C:\Windows\Fonts")
    reg = ImageFont.truetype(str(fonts / "segoeui.ttf"), 17)
    semi = ImageFont.truetype(str(fonts / "segoeuib.ttf"), 27)
    head = ImageFont.truetype(str(fonts / "segoeuib.ttf"), 54)
    sub = ImageFont.truetype(str(fonts / "segoeui.ttf"), 20)
    mono = ImageFont.truetype(str(fonts / "consola.ttf"), 21)
    mult = ImageFont.truetype(str(fonts / "segoeuib.ttf"), 32)

    issues = 0
    if head.getlength("Performance Overview") > X_END - X_LEFT:
        print("  [WARN] English headline overflows")
        issues += 1
    if sub.getlength(
        "Rusty Files v1.1.3 code path (grey) vs Stinger Files (ember). One machine, same scenario."
    ) > 1060:
        print("  [WARN] English subtitle reaches the legend area")
        issues += 1
    for label, _sub, *_ in ROWS_EN + ROWS_RU:
        if semi.getlength(label) > 500:
            print(f"  [WARN] row label overflows: {label}")
            issues += 1

    foot_lines = [
        "Measured on one Windows 11 x64 machine (SSD). Bars share a logarithmic time scale, so rows are "
        "comparable.",
        "* Before clipboard value estimated from the CIDA cost. Baseline is the v1.1.3 code path before "
        "each fix, not a re-run of the official build.",
        "Absolute times vary by hardware; methods and commands are in BENCHMARKS.md.",
        "Замеры на одной машине Windows 11 x64 (SSD). Полосы на общей логарифмической шкале времени, "
        "строки сопоставимы.",
        "* Значение для буфера обмена до фикса оценено по стоимости CIDA. База — та же кодовая ветка "
        "v1.1.3 до фикса, а не повторный прогон официальной сборки.",
        "Абсолютные значения зависят от железа; методика и команды — в BENCHMARKS.md.",
    ]
    for line in foot_lines:
        if reg.getlength(line) > X_END - X_LEFT:
            print(f"  [WARN] footnote line overflows: {line[:40]}...")
            issues += 1

    for rows in (ROWS_EN, ROWS_RU):
        for _label, _sub, before_s, after_s, before_txt, after_txt, speed in rows:
            before_end = X0 + bar_width(before_s) + 12 + mono.getlength(before_txt)
            after_end = X0 + bar_width(after_s) + 12 + mono.getlength(after_txt)
            mult_start = X_END - mult.getlength(speed)
            if max(before_end, after_end) + 20 > mult_start:
                print(f"  [WARN] value label collides with the speed-up column: {speed}")
                issues += 1

    print(f"  [OK] geometry check: {issues} issue(s)")


def main() -> None:
    OUT.mkdir(parents=True, exist_ok=True)
    print("Generating Performance Overview...")
    for lang, suffix in (("en", ""), ("ru", "-ru")):
        svg_path = OUT / f"performance-overview{suffix}.svg"
        png_path = OUT / f"performance-overview{suffix}.png"
        write_svg(svg_path, build(lang))
        png(svg_path, png_path)
    check_geometry()
    print("\n[OK] done")


if __name__ == "__main__":
    main()
