#!/usr/bin/env python3
"""
Generates premium promo images for Stinger Files README.
Clean, marketing-style posters — one key message per image.
"""
from pathlib import Path
import subprocess
import sys

ROOT = Path(__file__).resolve().parent.parent
DOCS_README = ROOT / "docs" / "readme"
TOOLS = ROOT / "tools"

# Stinger Files brand colours
INK = "#f2f0ec"
EMBER = "#ff6a1a"
EMBER_SOFT = "#ff8c42"
EMBER_DIM = "#ff6a1a44"
DARK_BG = "#0a0a0c"
DARK_CARD = "#131315"
DARK_BORDER = "#232326"
TEXT_PRIMARY = "#eaeaf0"
TEXT_SECONDARY = "#a8a8b0"
TEXT_MUTED = "#6a6a78"
GREEN = "#2eb872"

FONT_FAMILY = "'Segoe UI', -apple-system, BlinkMacSystemFont, 'Helvetica Neue', sans-serif"
FONT_MONO = "'JetBrains Mono', 'Fira Code', 'Consolas', monospace"

def ensure_dirs():
    DOCS_README.mkdir(parents=True, exist_ok=True)

def write_svg(path: Path, content: str):
    path.write_text(content, encoding="utf-8", newline="\n")
    print(f"  [OK] {path.relative_to(ROOT)}")

def svg_to_png(svg_path: Path, png_path: Path, width: int = 1600):
    """Convert SVG to PNG using headless Chrome."""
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
        print(f"  [WARN] No Chrome/Edge found, skipping PNG for {svg_path.name}")
        return
    try:
        work = svg_path.parent
        html = work / f"_tmp_{svg_path.stem}.html"
        with open(svg_path, encoding="utf-8") as f:
            svg = f.read()
        html.write_text(
            f"<!doctype html><html><body style='margin:0;background:transparent'>{svg}</body></html>",
            encoding="utf-8"
        )
        out = png_path
        # Use 2x device scale for crisp PNG
        subprocess.run([
            exe, "--headless=new", "--disable-gpu", "--hide-scrollbars",
            "--force-device-scale-factor=2", f"--user-data-dir={work / 'profile'}",
            "--default-background-color=00000000",
            f"--window-size={width},{int(width * 9 / 16)}",
            f"--screenshot={out}", f"file:///{html.as_posix()}"
        ], check=True, capture_output=True, timeout=30)
        html.unlink(missing_ok=True)
        print(f"  [OK] {png_path.relative_to(ROOT)}")
    except Exception as e:
        print(f"  [WARN] PNG conversion failed for {svg_path.name}: {e}")

# ═══════════════════════════════════════════════════════════════════════
# ICON: minimal Stinger Files folder icon (inline SVG path)
# ═══════════════════════════════════════════════════════════════════════

FOLDER_ICON_PATH = (
    "M129.37 0l157.46 0c35.27,0 65.63,12.57 90.57,37.52l14.27 14.27c24.94,24.94 55.3,37.52 90.57,37.52l415.66 0c70.55,0 128.09,57.54 128.09,128.09l0 504.27c0,70.55 -57.54,128.09 -128.09,128.09l-768.54 0c-70.55,0 -128.09,-57.54 -128.09,-128.09l0 -593.58c0,-70.55 57.54,-128.09 128.09,-128.09z"
)
STINGER_PATH = "M8 6l6 6-6 6h2l6-6-6-6z"  # the ">" chevron

def folder_icon_svg(size: float, cx: float, cy: float, fill_colour: str = EMBER) -> str:
    """Returns an SVG group with the folder icon centred at (cx, cy) at given size."""
    # The original viewBox is roughly 1027x1027, folder path fits in that.
    # Scale factor to get desired size (size = height of folder)
    scale = size / 1027.28
    tx = cx - 513.64 * scale
    ty = cy - 513.64 * scale - 53.09 * scale  # account for viewBox y offset
    return f'''<g transform="translate({tx:.2f} {ty:.2f}) scale({scale:.6f})">
  <path d="{FOLDER_ICON_PATH}" fill="#1c1c1f"/>
  <path d="{FOLDER_ICON_PATH}" fill="#050506" opacity="0.9"/>
  <path d="{STINGER_PATH}" transform="translate(201 227.5) scale(26)" fill="{fill_colour}"/>
</g>'''

# ═══════════════════════════════════════════════════════════════════════
# BASE TEMPLATE
# ═══════════════════════════════════════════════════════════════════════

CANVAS_W = 1600
CANVAS_H = 900  # 16:9

def base_svg(inner: str, lang: str = "en") -> str:
    """Wrap inner content in the standard canvas with subtle vignette."""
    return f'''<?xml version="1.0" encoding="UTF-8"?>
<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {CANVAS_W} {CANVAS_H}" width="{CANVAS_W}" height="{CANVAS_H}">
  <defs>
    <radialGradient id="vignette" cx="50%" cy="50%" r="70%">
      <stop offset="0" stop-color="#0f0f12" stop-opacity="0"/>
      <stop offset="1" stop-color="#050507" stop-opacity="1"/>
    </radialGradient>
    <linearGradient id="emberGrad" x1="0" y1="0" x2="1" y2="0">
      <stop offset="0" stop-color="#ff8c42"/><stop offset="1" stop-color="#ff5500"/>
    </linearGradient>
    <filter id="softGlow" x="-30%" y="-30%" width="160%" height="160%">
      <feGaussianBlur stdDeviation="6" result="blur"/>
      <feMerge><feMergeNode in="blur"/><feMergeNode in="SourceGraphic"/></feMerge>
    </filter>
    <filter id="textGlow" x="-50%" y="-50%" width="200%" height="200%">
      <feGaussianBlur stdDeviation="2" result="blur"/>
      <feMerge><feMergeNode in="blur"/><feMergeNode in="SourceGraphic"/></feMerge>
    </filter>
  </defs>
  <!-- Background -->
  <rect width="{CANVAS_W}" height="{CANVAS_H}" fill="url(#vignette)"/>
  {inner}
  <!-- Subtle brand mark bottom right -->
  <g transform="translate({CANVAS_W - 100}, {CANVAS_H - 50})" opacity="0.15">
    {folder_icon_svg(80, 40, 40, EMBER)}
  </g>
</svg>'''

# ═══════════════════════════════════════════════════════════════════════
# IMAGE 1: Folders open instantly (handoff fix)
# ═══════════════════════════════════════════════════════════════════════

def create_promo_open_speed(lang: str = "en"):
    is_ru = lang == "ru"
    
    if is_ru:
        headline = "Папки открываются мгновенно"
        stat_main = "64 мс"
        stat_sub = "до 67× быстрее при elevated-инстансе"
        footnote = "Замер на одной Windows 11 x64 машине. Относительные результаты зависят от железа."
    else:
        headline = "Folders open instantly"
        stat_main = "64 ms"
        stat_sub = "up to 67× faster with elevated instance"
        footnote = "Measured on one Windows 11 x64 machine. Relative results vary by hardware."
    
    # Layout: centred composition
    # Icon at top, then headline, then big stat, then sub-stat, then footnote at bottom
    cx = CANVAS_W // 2
    
    inner = f'''
  <!-- Folder icon -->
  <g transform="translate({cx - 80}, 120)">
    {folder_icon_svg(160, 80, 80, EMBER)}
  </g>
  
  <!-- Headline -->
  <text x="{cx}" y="320" font-family="{FONT_FAMILY}" font-size="42" font-weight="700" 
        fill="{INK}" text-anchor="middle" letter-spacing="0.5" filter="url(#textGlow)">
    {headline}
  </text>
  
  <!-- Main stat -->
  <text x="{cx}" y="420" font-family="{FONT_MONO}" font-size="96" font-weight="800" 
        fill="{EMBER}" text-anchor="middle" filter="url(#softGlow)">
    {stat_main}
  </text>
  
  <!-- Sub stat -->
  <text x="{cx}" y="490" font-family="{FONT_FAMILY}" font-size="20" font-weight="400" 
        fill="{TEXT_SECONDARY}" text-anchor="middle" letter-spacing="0.3">
    {stat_sub}
  </text>
  
  <!-- Divider line -->
  <line x1="{cx - 200}" y1="530" x2="{cx + 200}" y2="530" 
        stroke="{DARK_BORDER}" stroke-width="1" stroke-dasharray="8,4"/>
  
  <!-- Footnote -->
  <text x="{cx}" y="580" font-family="{FONT_FAMILY}" font-size="15" font-weight="400" 
        fill="{TEXT_MUTED}" text-anchor="middle" style="font-style: italic;">
    {footnote}
  </text>
'''
    return base_svg(inner, lang)

# ═══════════════════════════════════════════════════════════════════════
# IMAGE 2: Massive drag-and-drop without UI freeze
# ═══════════════════════════════════════════════════════════════════════

def create_promo_massive_ops(lang: str = "en"):
    is_ru = lang == "ru"
    
    if is_ru:
        headline = "Массовое перетаскивание без зависаний"
        stats = [
            ("256 000", "папок"),
            ("111 мс", "макс. задержка UI"),
            ("0", "таймаутов"),
        ]
        footnote = "356 000 папок также протестировано. Один том NTFS, прогретый SSD-кэш."
    else:
        headline = "Massive drag-and-drop without UI freeze"
        stats = [
            ("256,000", "folders"),
            ("111 ms", "max UI latency"),
            ("0", "timeouts"),
        ]
        footnote = "356,000 folders also tested. Single NTFS volume, warm SSD cache."
    
    cx = CANVAS_W // 2
    
    # Three stat cards horizontally centred
    card_w = 320
    card_h = 180
    gap = 40
    total_w = 3 * card_w + 2 * gap
    start_x = cx - total_w // 2
    card_y = 380
    
    stat_cards = ""
    for i, (value, label) in enumerate(stats):
        x = start_x + i * (card_w + gap)
        accent = EMBER if i == 0 else (GREEN if i == 2 else TEXT_SECONDARY)
        stat_cards += f'''
  <!-- Stat card {i+1} -->
  <g transform="translate({x}, {card_y})">
    <rect x="0" y="0" width="{card_w}" height="{card_h}" rx="16" 
          fill="{DARK_CARD}" stroke="{DARK_BORDER}" stroke-width="1"/>
    <text x="{card_w//2}" y="56" font-family="{FONT_MONO}" font-size="56" font-weight="800" 
          fill="{accent}" text-anchor="middle" filter="url(#softGlow)">
      {value}
    </text>
    <text x="{card_w//2}" y="130" font-family="{FONT_FAMILY}" font-size="17" font-weight="400" 
          fill="{TEXT_SECONDARY}" text-anchor="middle" letter-spacing="0.2">
      {label}
    </text>
  </g>'''
    
    inner = f'''
  <!-- Folder icon -->
  <g transform="translate({cx - 80}, 100)">
    {folder_icon_svg(160, 80, 80, EMBER)}
  </g>
  
  <!-- Headline -->
  <text x="{cx}" y="290" font-family="{FONT_FAMILY}" font-size="40" font-weight="700" 
        fill="{INK}" text-anchor="middle" letter-spacing="0.5" filter="url(#textGlow)">
    {headline}
  </text>
  
  {stat_cards}
  
  <!-- Divider -->
  <line x1="{cx - 300}" y1="620" x2="{cx + 300}" y2="620" 
        stroke="{DARK_BORDER}" stroke-width="1" stroke-dasharray="8,4"/>
  
  <!-- Footnote -->
  <text x="{cx}" y="660" font-family="{FONT_FAMILY}" font-size="15" font-weight="400" 
        fill="{TEXT_MUTED}" text-anchor="middle" style="font-style: italic;">
    {footnote}
  </text>
'''
    return base_svg(inner, lang)

# ═══════════════════════════════════════════════════════════════════════
# IMAGE 3: Large selections handled in milliseconds
# ═══════════════════════════════════════════════════════════════════════

def create_promo_large_selections(lang: str = "en"):
    is_ru = lang == "ru"
    
    if is_ru:
        headline = "Большие выделения — за миллисекунды"
        stats = [
            ("0.135 с", "запись в буфер"),
            ("0.075 с", "чтение из буфера"),
            ("356 000", "папок"),
        ]
        footnote = "CIDA пропускается для >4096 элементов. Буфер обмена не блокируется."
    else:
        headline = "Large selections handled in milliseconds"
        stats = [
            ("0.135 s", "clipboard set"),
            ("0.075 s", "clipboard get"),
            ("356,000", "folders"),
        ]
        footnote = "CIDA skipped for >4096 items. System clipboard never blocked."
    
    cx = CANVAS_W // 2
    
    # Two columns: left - headline + stat cards, right - visual representation
    # Actually, keep it simple: centred cards like image 2 but with time values
    card_w = 380
    card_h = 160
    gap = 30
    total_w = 3 * card_w + 2 * gap
    start_x = cx - total_w // 2
    card_y = 380
    
    stat_cards = ""
    for i, (value, label) in enumerate(stats):
        x = start_x + i * (card_w + gap)
        accent = EMBER if i < 2 else TEXT_SECONDARY
        stat_cards += f'''
  <!-- Stat card {i+1} -->
  <g transform="translate({x}, {card_y})">
    <rect x="0" y="0" width="{card_w}" height="{card_h}" rx="16" 
          fill="{DARK_CARD}" stroke="{DARK_BORDER}" stroke-width="1"/>
    <text x="{card_w//2}" y="54" font-family="{FONT_MONO}" font-size="48" font-weight="800" 
          fill="{accent}" text-anchor="middle" filter="url(#softGlow)">
      {value}
    </text>
    <text x="{card_w//2}" y="116" font-family="{FONT_FAMILY}" font-size="17" font-weight="400" 
          fill="{TEXT_SECONDARY}" text-anchor="middle" letter-spacing="0.2">
      {label}
    </text>
  </g>'''
    
    inner = f'''
  <!-- Folder icon -->
  <g transform="translate({cx - 80}, 100)">
    {folder_icon_svg(160, 80, 80, EMBER)}
  </g>
  
  <!-- Headline -->
  <text x="{cx}" y="290" font-family="{FONT_FAMILY}" font-size="40" font-weight="700" 
        fill="{INK}" text-anchor="middle" letter-spacing="0.5" filter="url(#textGlow)">
    {headline}
  </text>
  
  {stat_cards}
  
  <!-- Divider -->
  <line x1="{cx - 350}" y1="580" x2="{cx + 350}" y2="580" 
        stroke="{DARK_BORDER}" stroke-width="1" stroke-dasharray="8,4"/>
  
  <!-- Footnote -->
  <text x="{cx}" y="620" font-family="{FONT_FAMILY}" font-size="15" font-weight="400" 
        fill="{TEXT_MUTED}" text-anchor="middle" style="font-style: italic;">
    {footnote}
  </text>
'''
    return base_svg(inner, lang)

# ═══════════════════════════════════════════════════════════════════════
# MAIN
# ═══════════════════════════════════════════════════════════════════════

def main():
    ensure_dirs()
    
    print("Generating premium promo images...")
    
    # Image 1: Open speed
    for lang in ["en", "ru"]:
        svg = create_promo_open_speed(lang)
        suffix = "-ru" if lang == "ru" else ""
        svg_path = DOCS_README / f"promo-open-speed{suffix}.svg"
        png_path = DOCS_README / f"promo-open-speed{suffix}.png"
        write_svg(svg_path, svg)
        svg_to_png(svg_path, png_path, width=CANVAS_W)
    
    # Image 2: Massive ops
    for lang in ["en", "ru"]:
        svg = create_promo_massive_ops(lang)
        suffix = "-ru" if lang == "ru" else ""
        svg_path = DOCS_README / f"promo-massive-ops{suffix}.svg"
        png_path = DOCS_README / f"promo-massive-ops{suffix}.png"
        write_svg(svg_path, svg)
        svg_to_png(svg_path, png_path, width=CANVAS_W)
    
    # Image 3: Large selections
    for lang in ["en", "ru"]:
        svg = create_promo_large_selections(lang)
        suffix = "-ru" if lang == "ru" else ""
        svg_path = DOCS_README / f"promo-large-selections{suffix}.svg"
        png_path = DOCS_README / f"promo-large-selections{suffix}.png"
        write_svg(svg_path, svg)
        svg_to_png(svg_path, png_path, width=CANVAS_W)
    
    print("\n[OK] All promo images generated!")

if __name__ == "__main__":
    main()