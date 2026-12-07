#!/usr/bin/env python3
"""
Generates professional comparison images for Stinger Files README.
Creates SVG and PNG versions in both English and Russian.
"""
from pathlib import Path
import subprocess
import sys

ROOT = Path(__file__).resolve().parent.parent
ASSETS = ROOT / "crates" / "rf-app" / "assets"
DOCS_README = ROOT / "docs" / "readme"
TOOLS = ROOT / "tools"

# Colour palette
INK = "#f2f0ec"
EMBER = "#ff6a1a"
EMBER_DARK = "#cc5516"
DARK_BG = "#0d0d0f"
DARK_CARD = "#161618"
DARK_BORDER = "#2a2a2e"
TEXT_PRIMARY = "#e8e8ea"
TEXT_SECONDARY = "#a0a0a5"
TEXT_MUTED = "#6a6a70"
GREEN = "#2eb872"
GREEN_DARK = "#1e8a54"
RED = "#ff5a5a"
BLUE = "#5a9fff"
PURPLE = "#c084fc"

# Fonts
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
        print(f"  ⚠ No Chrome/Edge found, skipping PNG for {svg_path.name}")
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
# IMAGE 1: Performance Comparison (Stinger Files vs Rusty Files)
# ═══════════════════════════════════════════════════════════════════════

def create_perf_comparison(lang: str = "en"):
    is_ru = lang == "ru"
    
    if is_ru:
        title = "Производительность: Stinger Files vs Rusty Files"
        subtitle = "Замеры на одной машине (Windows 11 x64, SSD). Before/After — до и после исправлений форка."
        note = "Примечание: ускорение обработки списка путей ≠ ускорение физического перемещения. Снижение нагрузки индексации связано с уменьшением области сканирования."
        metrics = [
            ("drag_payload_50k", "Drag payload 50 000 файлов (вне UI-потока)", "2.21 с", "0.01 с", "221×", EMBER),
            ("drop_hover_50k", "Наведение на цель (50 000, тот же drag)", "каждый кадр", "1 скан/цель", "—", EMBER),
            ("hdrop_read_50k", "Чтение списка 50 000 (DragQueryFileW)", "37.7 с", "0.010 с", "3770×", GREEN),
            ("hdrop_read_256k", "Чтение списка 256 000 (DragQueryFileW)", "1037 с", "0.032 с", "32400×", GREEN),
            ("clipboard_356k", "Ctrl+X 356 000 элементов (CIDA пропущен)", "~17 мин, 11 ГБ RAM", "0.135 с, МБ RAM", "7500×", EMBER),
            ("folder_open_elevated", "Открытие папки (elevated инстанс)", "4282 мс", "64 мс", "67×", BLUE),
            ("four_opens", "4 открытия подряд (1 процесс)", "каждый новый", "95/122/154/169 мс", "—", BLUE),
            ("ram_indexing", "RAM фоновой индексации", "1358+ МБ", "204–211 МБ", "6.4×↓", PURPLE),
            ("cpu_indexing", "CPU время индексации (100 000)", "984 с", "118 с", "8.3×↓", PURPLE),
            ("ram_instances", "RAM при накоплении экземпляров", "1900 МБ", "210 МБ", "9×↓", PURPLE),
        ]
        before_label = "До (Rusty Files / upstream)"
        after_label = "После (Stinger Files)"
        speedup_label = "Ускорение / Δ"
    else:
        title = "Performance: Stinger Files vs Rusty Files"
        subtitle = "Measured on one machine (Windows 11 x64, SSD). Before/After — before and after fork fixes."
        note = "Note: path-list processing speedup ≠ physical move speedup. Indexing load reduction partly from smaller scan scope."
        metrics = [
            ("drag_payload_50k", "Drag payload 50,000 files (off UI thread)", "2.21 s", "0.01 s", "221×", EMBER),
            ("drop_hover_50k", "Drop-target hover (50,000, same drag)", "every frame", "1 scan/target", "—", EMBER),
            ("hdrop_read_50k", "Read 50,000-item drop list (DragQueryFileW)", "37.7 s", "0.010 s", "3770×", GREEN),
            ("hdrop_read_256k", "Read 256,000-item drop list (DragQueryFileW)", "1037 s", "0.032 s", "32400×", GREEN),
            ("clipboard_356k", "Ctrl+X 356,000 items (CIDA skipped)", "~17 min, 11 GB RAM", "0.135 s, MBs RAM", "7500×", EMBER),
            ("folder_open_elevated", "Folder open (elevated instance running)", "4282 ms", "64 ms", "67×", BLUE),
            ("four_opens", "4 opens in a row (1 process)", "new process each", "95/122/154/169 ms", "—", BLUE),
            ("ram_indexing", "Background indexing RAM", "1358+ MB", "204–211 MB", "6.4×↓", PURPLE),
            ("cpu_indexing", "Indexing CPU time (100,000 items)", "984 s", "118 s", "8.3×↓", PURPLE),
            ("ram_instances", "RAM from instance accumulation", "1900 MB", "210 MB", "9×↓", PURPLE),
        ]
        before_label = "Before (Rusty Files / upstream)"
        after_label = "After (Stinger Files)"
        speedup_label = "Speedup / Δ"
    
    w, h = 1600, 1200
    card_h = 80
    header_h = 140
    row_h = 84
    start_y = header_h + 40
    
    rows = len(metrics)
    content_h = start_y + rows * row_h + 60
    h = max(h, content_h)
    
    def esc(s): return s.replace("&", "&amp;").replace("<", "&lt;").replace(">", "&gt;")
    
    svg = f'''<?xml version="1.0" encoding="UTF-8"?>
<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w} {h}" width="{w}" height="{h}">
  <defs>
    <linearGradient id="bgGrad" x1="0" y1="0" x2="0" y2="1">
      <stop offset="0" stop-color="#0f0f11"/><stop offset="1" stop-color="#080809"/>
    </linearGradient>
    <linearGradient id="cardGrad" x1="0" y1="0" x2="0" y2="1">
      <stop offset="0" stop-color="#1a1a1d"/><stop offset="1" stop-color="#131315"/>
    </linearGradient>
    <linearGradient id="emberGrad" x1="0" y1="0" x2="1" y2="0">
      <stop offset="0" stop-color="#ff8c42"/><stop offset="1" stop-color="#ff5500"/>
    </linearGradient>
    <linearGradient id="greenGrad" x1="0" y1="0" x2="1" y2="0">
      <stop offset="0" stop-color="#4ade80"/><stop offset="1" stop-color="#16a34a"/>
    </linearGradient>
    <linearGradient id="blueGrad" x1="0" y1="0" x2="1" y2="0">
      <stop offset="0" stop-color="#60a5fa"/><stop offset="1" stop-color="#2563eb"/>
    </linearGradient>
    <linearGradient id="purpleGrad" x1="0" y1="0" x2="1" y2="0">
      <stop offset="0" stop-color="#d8b4fe"/><stop offset="1" stop-color="#a855f7"/>
    </linearGradient>
    <filter id="glow" x="-50%" y="-50%" width="200%" height="200%">
      <feGaussianBlur stdDeviation="4" result="blur"/><feMerge><feMergeNode in="blur"/><feMergeNode in="SourceGraphic"/></feMerge>
    </filter>
  </defs>
  <rect width="{w}" height="{h}" fill="url(#bgGrad)"/>
  
  <!-- Header -->
  <text x="{w//2}" y="56" font-family="{FONT_FAMILY}" font-size="28" font-weight="700" fill="{INK}" text-anchor="middle" letter-spacing="0.5">{esc(title)}</text>
  <text x="{w//2}" y="92" font-family="{FONT_FAMILY}" font-size="15" fill="{TEXT_SECONDARY}" text-anchor="middle">{esc(subtitle)}</text>
  
  <!-- Legend -->
  <g transform="translate(80, 124)">
    <rect width="180" height="28" rx="14" fill="{DARK_CARD}" stroke="{DARK_BORDER}"/>
    <text x="90" y="19" font-family="{FONT_FAMILY}" font-size="12" font-weight="600" fill="{TEXT_PRIMARY}" text-anchor="middle">{esc(before_label)}</text>
  </g>
  <g transform="translate(560, 124)">
    <rect width="180" height="28" rx="14" fill="{DARK_CARD}" stroke="{DARK_BORDER}"/>
    <text x="90" y="19" font-family="{FONT_FAMILY}" font-size="12" font-weight="600" fill="{TEXT_PRIMARY}" text-anchor="middle">{esc(after_label)}</text>
  </g>
  <g transform="translate(1040, 124)">
    <rect width="180" height="28" rx="14" fill="{DARK_CARD}" stroke="{DARK_BORDER}"/>
    <text x="90" y="19" font-family="{FONT_FAMILY}" font-size="12" font-weight="600" fill="{TEXT_PRIMARY}" text-anchor="middle">{esc(speedup_label)}</text>
  </g>
  
  <!-- Table Header -->
  <rect x="60" y="{start_y - 6}" width="1480" height="38" rx="8" fill="{DARK_CARD}" stroke="{DARK_BORDER}"/>
  <text x="100" y="{start_y + 18}" font-family="{FONT_FAMILY}" font-size="13" font-weight="600" fill="{TEXT_MUTED}">{esc("Scenario" if not is_ru else "Сценарий")}</text>
  <text x="600" y="{start_y + 18}" font-family="{FONT_FAMILY}" font-size="13" font-weight="600" fill="{TEXT_MUTED}" text-anchor="end">{esc(before_label)}</text>
  <text x="960" y="{start_y + 18}" font-family="{FONT_FAMILY}" font-size="13" font-weight="600" fill="{TEXT_MUTED}" text-anchor="end">{esc(after_label)}</text>
  <text x="1320" y="{start_y + 18}" font-family="{FONT_FAMILY}" font-size="13" font-weight="600" fill="{TEXT_MUTED}" text-anchor="end">{esc(speedup_label)}</text>
  <text x="1540" y="{start_y + 18}" font-family="{FONT_FAMILY}" font-size="13" font-weight="600" fill="{TEXT_MUTED}" text-anchor="end">{esc("SF" if not is_ru else "SF")}</text>
  
  <!-- Rows -->
'''
    sf_ids = ["SF-007", "SF-007", "SF-007", "SF-007", "SF-008", "SF-010", "SF-010", "SF-007/010", "SF-007/010", "SF-007/010"]
    
    for i, (key, label, before, after, speedup, accent) in enumerate(metrics):
        y = start_y + 42 + i * row_h
        row_bg = DARK_CARD if i % 2 == 0 else "#111113"
        
        # Row background
        svg += f'  <rect x="60" y="{y - 4}" width="1480" height="{row_h - 8}" rx="6" fill="{row_bg}" stroke="{DARK_BORDER}" stroke-width="0.5"/>\n'
        
        # Scenario label
        svg += f'  <text x="100" y="{y + 26}" font-family="{FONT_FAMILY}" font-size="14" font-weight="500" fill="{TEXT_PRIMARY}">{esc(label)}</text>\n'
        
        # Before value
        svg += f'  <text x="590" y="{y + 26}" font-family="{FONT_MONO}" font-size="14" fill="{TEXT_SECONDARY}" text-anchor="end">{esc(before)}</text>\n'
        
        # After value
        svg += f'  <text x="950" y="{y + 26}" font-family="{FONT_MONO}" font-size="14" font-weight="600" fill="{INK}" text-anchor="end">{esc(after)}</text>\n'
        
        # Speedup badge
        badge_w = 140
        badge_x = 1250
        svg += f'  <rect x="{badge_x}" y="{y + 2}" width="{badge_w}" height="32" rx="16" fill="{accent}22" stroke="{accent}66" stroke-width="1"/>\n'
        svg += f'  <text x="{badge_x + badge_w//2}" y="{y + 23}" font-family="{FONT_FAMILY}" font-size="12" font-weight="700" fill="{accent}" text-anchor="middle">{esc(speedup)}</text>\n'
        
        # SF id
        svg += f'  <text x="1540" y="{y + 26}" font-family="{FONT_MONO}" font-size="12" fill="{TEXT_MUTED}" text-anchor="end">{esc(sf_ids[i] if i < len(sf_ids) else "")}</text>\n'
    
    # Note
    note_y = start_y + 42 + rows * row_h + 30
    svg += f'''  <text x="{w//2}" y="{note_y}" font-family="{FONT_FAMILY}" font-size="13" fill="{TEXT_MUTED}" text-anchor="middle" style="font-style: italic;">{esc(note)}</text>
  
  <!-- Footer branding -->
  <g transform="translate({w//2 - 100}, {h - 50})">
    <svg width="200" height="40" viewBox="0 0 200 40">
      <text x="100" y="28" font-family="{FONT_FAMILY}" font-size="14" font-weight="600" fill="{TEXT_MUTED}" text-anchor="middle">Stinger Files</text>
    </svg>
  </g>
</svg>'''
    
    return svg

# ═══════════════════════════════════════════════════════════════════════
# IMAGE 2: Massive File Operations
# ═══════════════════════════════════════════════════════════════════════

def create_massive_ops(lang: str = "en"):
    is_ru = lang == "ru"
    
    if is_ru:
        title = "Массовые файловые операции — реальные замеры"
        subtitle = "Stinger Files v1.1.3-stinger.2. Windows 11 x64, SSD, 256 000 папок (каждая с подпапкой и файлом) = 768 000 объектов."
        conditions = "Условия: один том NTFS, кэш SSD прогрет. Синтетический тест — не гарантия для всех сценариев."
        ops = [
            ("copy", "Копирование", "89.9 s", "14.8 s", "0.3 s"),
            ("move", "Перемещение (тот же том)", "79.8 s", "14.8 s", "0.3 s"),
            ("cancel", "Отмена на полпути", "N/A", "N/A", "0.1 s"),
        ]
        metrics = [
            ("1 000 папок", "0.3 s", "0.002 s", "0.001 s"),
            ("50 000 папок", "14.8 s", "0.021 s", "0.006 s"),
            ("256 000 папок", "89.9 s", "0.101 s", "0.054 s"),
            ("356 000 папок", "120.8 s", "0.135 s", "0.075 s"),
        ]
        peak_ram = "598.3 МБ"
        ui_latency = "111 мс"
        no_timeouts = "0 таймаутов"
        ram_label = "Пиковая RAM приёмника (356k)"
        latency_label = "Макс. задержка UI"
        timeouts_label = "Таймауты интерфейса"
    else:
        title = "Massive File Operations — Real Measurements"
        subtitle = "Stinger Files v1.1.3-stinger.2. Windows 11 x64, SSD, 256,000 folders (each with subfolder + file) = 768,000 objects."
        conditions = "Conditions: single NTFS volume, warm SSD cache. Synthetic test — not a universal guarantee."
        ops = [
            ("copy", "Copy", "89.9 s", "14.8 s", "0.3 s"),
            ("move", "Move (same volume)", "79.8 s", "14.8 s", "0.3 s"),
            ("cancel", "Cancel mid-run", "N/A", "N/A", "0.1 s"),
        ]
        metrics = [
            ("1,000 folders", "0.3 s", "0.002 s", "0.001 s"),
            ("50,000 folders", "14.8 s", "0.021 s", "0.006 s"),
            ("256,000 folders", "89.9 s", "0.101 s", "0.054 s"),
            ("356,000 folders", "120.8 s", "0.135 s", "0.075 s"),
        ]
        peak_ram = "598.3 MB"
        ui_latency = "111 ms"
        no_timeouts = "0 timeouts"
        ram_label = "Peak receiver RAM (356k)"
        latency_label = "Max UI latency"
        timeouts_label = "UI timeouts"
    
    w, h = 1600, 1000
    
    def esc(s): return s.replace("&", "&amp;").replace("<", "&lt;").replace(">", "&gt;")
    
    svg = f'''<?xml version="1.0" encoding="UTF-8"?>
<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w} {h}" width="{w}" height="{h}">
  <defs>
    <linearGradient id="bgGrad" x1="0" y1="0" x2="0" y2="1">
      <stop offset="0" stop-color="#0f0f11"/><stop offset="1" stop-color="#080809"/>
    </linearGradient>
    <linearGradient id="cardGrad" x1="0" y1="0" x2="0" y2="1">
      <stop offset="0" stop-color="#1a1a1d"/><stop offset="1" stop-color="#131315"/>
    </linearGradient>
    <linearGradient id="barGrad1" x1="0" y1="0" x2="1" y2="0">
      <stop offset="0" stop-color="#ff6a1a"/><stop offset="1" stop-color="#ff9e5a"/>
    </linearGradient>
    <linearGradient id="barGrad2" x1="0" y1="0" x2="1" y2="0">
      <stop offset="0" stop-color="#2eb872"/><stop offset="1" stop-color="#16a34a"/>
    </linearGradient>
    <filter id="softGlow" x="-20%" y="-20%" width="140%" height="140%">
      <feGaussianBlur stdDeviation="8" result="blur"/><feMerge><feMergeNode in="blur"/><feMergeNode in="SourceGraphic"/></feMerge>
    </filter>
  </defs>
  <rect width="{w}" height="{h}" fill="url(#bgGrad)"/>
  
  <!-- Header -->
  <text x="{w//2}" y="56" font-family="{FONT_FAMILY}" font-size="28" font-weight="700" fill="{INK}" text-anchor="middle">{esc(title)}</text>
  <text x="{w//2}" y="92" font-family="{FONT_FAMILY}" font-size="15" fill="{TEXT_SECONDARY}" text-anchor="middle">{esc(subtitle)}</text>
  
  <!-- Horizontal bars for main operations -->
  <g transform="translate(80, 150)">
'''
    
    bar_h = 48
    bar_gap = 20
    max_val = 120.8  # seconds for 356k copy
    bar_max_w = 1000
    
    for i, (key, label, copy_t, move_t, cancel_t) in enumerate(ops):
        y = i * (bar_h + bar_gap)
        copy_s = float(copy_t.replace(' s', '')) if copy_t != 'N/A' else 0
        move_s = float(move_t.replace(' s', '')) if move_t != 'N/A' else 0
        
        # Label
        svg += f'    <text x="0" y="{y + bar_h//2 + 5}" font-family="{FONT_FAMILY}" font-size="15" font-weight="600" fill="{TEXT_PRIMARY}">{esc(label)}</text>\n'
        
        # Copy bar
        cw = (copy_s / max_val) * bar_max_w if copy_s > 0 else 0
        svg += f'    <rect x="200" y="{y + 4}" width="{cw}" height="{bar_h - 8}" rx="4" fill="url(#barGrad1)" filter="url(#softGlow)"/>\n'
        svg += f'    <text x="{200 + cw + 12}" y="{y + bar_h//2 + 5}" font-family="{FONT_MONO}" font-size="13" font-weight="600" fill="{EMBER}">{esc(copy_t)}</text>\n'
        
        # Move bar
        if move_s > 0:
            mw = (move_s / max_val) * bar_max_w
            svg += f'    <rect x="200" y="{y + bar_h + 4}" width="{mw}" height="{bar_h - 8}" rx="4" fill="url(#barGrad2)"/>\n'
            svg += f'    <text x="{200 + mw + 12}" y="{y + bar_h + bar_h//2 + 5}" font-family="{FONT_MONO}" font-size="13" font-weight="600" fill="{GREEN}">{esc(move_t)}</text>\n'
    
    svg += '''  </g>
  
  <!-- Clipboard metrics table -->
  <g transform="translate(80, 350)">
'''
    
    # Table header
    col_x = [0, 200, 420, 640]
    col_w = [180, 200, 200, 200]
    headers = ["Selection" if not is_ru else "Выбор", "Drag (copy)" if not is_ru else "Drag (копия)", "Clipboard set" if not is_ru else "В буфер", "Clipboard get" if not is_ru else "Из буфера"]
    
    svg += f'    <rect x="0" y="0" width="840" height="40" rx="8" fill="{DARK_CARD}" stroke="{DARK_BORDER}"/>\n'
    for j, (hdr, cx) in enumerate(zip(headers, col_x)):
        svg += f'    <text x="{cx + 10}" y="26" font-family="{FONT_FAMILY}" font-size="13" font-weight="600" fill="{TEXT_MUTED}">{esc(hdr)}</text>\n'
    
    for i, (sel, drag_t, clip_set, clip_get) in enumerate(metrics):
        y = 48 + i * 44
        row_bg = DARK_CARD if i % 2 == 0 else "#111113"
        svg += f'    <rect x="0" y="{y}" width="840" height="40" rx="6" fill="{row_bg}" stroke="{DARK_BORDER}" stroke-width="0.5"/>\n'
        svg += f'    <text x="{col_x[0] + 10}" y="{y + 26}" font-family="{FONT_FAMILY}" font-size="14" font-weight="500" fill="{TEXT_PRIMARY}">{esc(sel)}</text>\n'
        svg += f'    <text x="{col_x[1] + col_w[1] - 10}" y="{y + 26}" font-family="{FONT_MONO}" font-size="13" fill="{EMBER}" text-anchor="end">{esc(drag_t)}</text>\n'
        svg += f'    <text x="{col_x[2] + col_w[2] - 10}" y="{y + 26}" font-family="{FONT_MONO}" font-size="13" font-weight="600" fill="{INK}" text-anchor="end">{esc(clip_set)}</text>\n'
        svg += f'    <text x="{col_x[3] + col_w[3] - 10}" y="{y + 26}" font-family="{FONT_MONO}" font-size="13" font-weight="600" fill="{INK}" text-anchor="end">{esc(clip_get)}</text>\n'
    
    # Key metrics cards
    svg += '''  </g>
  
  <g transform="translate(960, 350)">
'''
    
    cards = [
        (ram_label, peak_ram, EMBER),
        (latency_label, ui_latency, BLUE),
        (timeouts_label, no_timeouts, GREEN),
    ]
    
    for i, (label, value, color) in enumerate(cards):
        y = i * 130
        svg += f'''    <rect x="0" y="{y}" width="560" height="110" rx="16" fill="{DARK_CARD}" stroke="{DARK_BORDER}"/>
    <text x="280" y="{y + 38}" font-family="{FONT_FAMILY}" font-size="15" fill="{TEXT_SECONDARY}" text-anchor="middle">{esc(label)}</text>
    <text x="280" y="{y + 86}" font-family="{FONT_MONO}" font-size="32" font-weight="700" fill="{color}" text-anchor="middle" filter="url(#softGlow)">{esc(value)}</text>
'''
    
    # Conditions note
    note_y = h - 80
    svg += f'''  <text x="{w//2}" y="{note_y}" font-family="{FONT_FAMILY}" font-size="13" fill="{TEXT_MUTED}" text-anchor="middle" style="font-style: italic;">{esc(conditions)}</text>
  
  <!-- Footer -->
  <g transform="translate({w//2 - 100}, {h - 50})">
    <text x="100" y="28" font-family="{FONT_FAMILY}" font-size="14" font-weight="600" fill="{TEXT_MUTED}" text-anchor="middle">Stinger Files</text>
  </g>
</svg>'''
    
    return svg

# ═══════════════════════════════════════════════════════════════════════
# IMAGE 3: Feature Comparison Table
# ═══════════════════════════════════════════════════════════════════════

def create_feature_comparison(lang: str = "en"):
    is_ru = lang == "ru"
    
    if is_ru:
        title = "Сравнение возможностей: Rusty Files vs Stinger Files"
        subtitle = "Функции upstream (●) и доработки форка (◆). База: Rusty Files v1.1.3 → Stinger Files v1.1.3-stinger.2"
        features = [
            ("archive_multi", "До 10 независимых архивов за операцию", False, True, "SF-001"),
            ("conflict_mgr", "Менеджер конфликтов (Keep newer/older, bulk, compare)", True, True, "SF-005"),
            ("ctx_menu_custom", "Настраиваемые расширения контекстного меню", False, True, "SF-006"),
            ("ctx_menu_pin", "Закрепление сторонних расширений на 1-м уровне", False, True, "SF-006"),
            ("drag_large", "Оптимизированное массовое перетаскивание (>4096)", False, True, "SF-007"),
            ("clipboard_large", "Оптимизированный буфер обмена (>4096, CIDA skip)", False, True, "SF-008"),
            ("index_limit", "Ограничение фоновой индексации (ресурсы)", False, True, "SF-007/010"),
            ("resume_dedup", "Защита от дублирования восстановления", False, True, "SF-009"),
            ("ipc_fix", "Исправленное межпроцессное взаимодействие", False, True, "SF-010"),
            ("update_protect", "Защита изменений форка от upstream-обновлений", False, True, "SF-003/004"),
            ("tabs", "Вкладки и двухпанельный режим", True, True, "upstream"),
            ("archives", "Архивы как папки (ZIP, RAR, 7z, tar)", True, True, "upstream"),
            ("search", "Мгновенный поиск по индексу", True, True, "upstream"),
            ("bulk_rename", "Массовое переименование", True, True, "upstream"),
            ("copy_engine", "Собственный движок копирования", True, True, "upstream"),
            ("undo", "Отмена операций", True, True, "upstream"),
            ("default_fm", "Файловый менеджер по умолчанию", True, True, "upstream"),
            ("open_save", "Диалоги Открыть/Сохранить (DLL)", True, True, "upstream"),
        ]
        upstream_label = "Rusty Files (upstream)"
        fork_label = "Stinger Files (fork)"
        legend_upstream = "● — из upstream"
        legend_fork = "◆ — доработка форка"
    else:
        title = "Feature Comparison: Rusty Files vs Stinger Files"
        subtitle = "Upstream features (●) and fork additions (◆). Base: Rusty Files v1.1.3 → Stinger Files v1.1.3-stinger.2"
        features = [
            ("archive_multi", "Up to 10 independent archives per operation", False, True, "SF-001"),
            ("conflict_mgr", "Conflict manager (Keep newer/older, bulk, compare)", True, True, "SF-005"),
            ("ctx_menu_custom", "Customizable shell extensions in context menu", False, True, "SF-006"),
            ("ctx_menu_pin", "Pin 3rd-party extensions to first menu level", False, True, "SF-006"),
            ("drag_large", "Optimized massive drag-and-drop (>4096 items)", False, True, "SF-007"),
            ("clipboard_large", "Optimized clipboard (>4096, CIDA skipped)", False, True, "SF-008"),
            ("index_limit", "Background indexing resource limits", False, True, "SF-007/010"),
            ("resume_dedup", "Duplicate resume protection", False, True, "SF-009"),
            ("ipc_fix", "Fixed cross-integrity-level IPC", False, True, "SF-010"),
            ("update_protect", "Fork changes protected from upstream updates", False, True, "SF-003/004"),
            ("tabs", "Tabs and dual-pane mode", True, True, "upstream"),
            ("archives", "Archives as folders (ZIP, RAR, 7z, tar)", True, True, "upstream"),
            ("search", "Instant indexed search", True, True, "upstream"),
            ("bulk_rename", "Bulk rename", True, True, "upstream"),
            ("copy_engine", "Custom copy engine", True, True, "upstream"),
            ("undo", "Operation undo", True, True, "upstream"),
            ("default_fm", "Default file manager registration", True, True, "upstream"),
            ("open_save", "Open/Save dialogs (DLL)", True, True, "upstream"),
        ]
        upstream_label = "Rusty Files (upstream)"
        fork_label = "Stinger Files (fork)"
        legend_upstream = "● — from upstream"
        legend_fork = "◆ — fork addition"
    
    w, h = 1600, 1100
    row_h = 44
    start_y = 160
    
    def esc(s): return s.replace("&", "&amp;").replace("<", "&lt;").replace(">", "&gt;")
    
    svg = f'''<?xml version="1.0" encoding="UTF-8"?>
<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w} {h}" width="{w}" height="{h}">
  <defs>
    <linearGradient id="bgGrad" x1="0" y1="0" x2="0" y2="1">
      <stop offset="0" stop-color="#0f0f11"/><stop offset="1" stop-color="#080809"/>
    </linearGradient>
    <linearGradient id="cardGrad" x1="0" y1="0" x2="0" y2="1">
      <stop offset="0" stop-color="#1a1a1d"/><stop offset="1" stop-color="#131315"/>
    </linearGradient>
    <filter id="dotGlow" x="-50%" y="-50%" width="200%" height="200%">
      <feGaussianBlur stdDeviation="3" result="blur"/><feMerge><feMergeNode in="blur"/><feMergeNode in="SourceGraphic"/></feMerge>
    </filter>
  </defs>
  <rect width="{w}" height="{h}" fill="url(#bgGrad)"/>
  
  <!-- Header -->
  <text x="{w//2}" y="56" font-family="{FONT_FAMILY}" font-size="28" font-weight="700" fill="{INK}" text-anchor="middle">{esc(title)}</text>
  <text x="{w//2}" y="92" font-family="{FONT_FAMILY}" font-size="15" fill="{TEXT_SECONDARY}" text-anchor="middle">{esc(subtitle)}</text>
  
  <!-- Column headers -->
  <g transform="translate(80, 124)">
    <rect width="720" height="40" rx="8" fill="{DARK_CARD}" stroke="{DARK_BORDER}"/>
    <text x="360" y="26" font-family="{FONT_FAMILY}" font-size="14" font-weight="600" fill="{TEXT_PRIMARY}" text-anchor="middle">{esc("Feature / Возможность")}</text>
  </g>
  <g transform="translate(840, 124)">
    <rect width="300" height="40" rx="8" fill="{DARK_CARD}" stroke="{DARK_BORDER}"/>
    <text x="150" y="26" font-family="{FONT_FAMILY}" font-size="14" font-weight="600" fill="{TEXT_PRIMARY}" text-anchor="middle">{esc(upstream_label)}</text>
  </g>
  <g transform="translate(1180, 124)">
    <rect width="300" height="40" rx="8" fill="{DARK_CARD}" stroke="{DARK_BORDER}"/>
    <text x="150" y="26" font-family="{FONT_FAMILY}" font-size="14" font-weight="600" fill="{TEXT_PRIMARY}" text-anchor="middle">{esc(fork_label)}</text>
  </g>
  <g transform="translate(1520, 124)">
    <rect width="80" height="40" rx="8" fill="{DARK_CARD}" stroke="{DARK_BORDER}"/>
    <text x="40" y="26" font-family="{FONT_FAMILY}" font-size="13" font-weight="600" fill="{TEXT_MUTED}" text-anchor="middle">{esc("Ref")}</text>
  </g>
  
  <!-- Rows -->
'''
    
    for i, (key, label, upstream, fork, ref) in enumerate(features):
        y = start_y + i * row_h
        row_bg = DARK_CARD if i % 2 == 0 else "#111113"
        
        svg += f'  <rect x="80" y="{y}" width="720" height="{row_h - 6}" rx="6" fill="{row_bg}" stroke="{DARK_BORDER}" stroke-width="0.5"/>\n'
        svg += f'  <text x="100" y="{y + row_h//2 + 4}" font-family="{FONT_FAMILY}" font-size="14" font-weight="500" fill="{TEXT_PRIMARY}">{esc(label)}</text>\n'
        
        # Upstream column
        up_x = 840 + 150
        up_y = y + row_h//2 + 5
        if upstream:
            svg += f'  <circle cx="{up_x}" cy="{up_y}" r="8" fill="{GREEN}" filter="url(#dotGlow)"/>\n'
            svg += f'  <text x="{up_x}" y="{up_y + 3}" font-family="{FONT_FAMILY}" font-size="14" font-weight="700" fill="{DARK_BG}" text-anchor="middle">●</text>\n'
        else:
            svg += f'  <circle cx="{up_x}" cy="{up_y}" r="8" fill="{DARK_BORDER}44" stroke="{DARK_BORDER}" stroke-width="1.5"/>\n'
            svg += f'  <text x="{up_x}" y="{up_y + 3}" font-family="{FONT_FAMILY}" font-size="14" fill="{TEXT_MUTED}" text-anchor="middle">—</text>\n'
        
        # Fork column
        fk_x = 1180 + 150
        if fork:
            svg += f'  <circle cx="{fk_x}" cy="{up_y}" r="8" fill="{EMBER}" filter="url(#dotGlow)"/>\n'
            svg += f'  <text x="{fk_x}" y="{up_y + 3}" font-family="{FONT_FAMILY}" font-size="14" font-weight="700" fill="{DARK_BG}" text-anchor="middle">◆</text>\n'
        else:
            svg += f'  <circle cx="{fk_x}" cy="{up_y}" r="8" fill="{DARK_BORDER}44" stroke="{DARK_BORDER}" stroke-width="1.5"/>\n'
            svg += f'  <text x="{fk_x}" y="{up_y + 3}" font-family="{FONT_FAMILY}" font-size="14" fill="{TEXT_MUTED}" text-anchor="middle">—</text>\n'
        
        # Ref column
        svg += f'  <text x="1560" y="{y + row_h//2 + 4}" font-family="{FONT_MONO}" font-size="12" fill="{TEXT_MUTED}" text-anchor="middle">{esc(ref)}</text>\n'
    
    # Legend
    legend_y = start_y + len(features) * row_h + 40
    svg += f'''  <g transform="translate(80, {legend_y})">
    <text x="0" y="0" font-family="{FONT_FAMILY}" font-size="13" font-weight="600" fill="{TEXT_SECONDARY}">{esc(legend_upstream)}</text>
    <circle cx="220" cy="-4" r="8" fill="{GREEN}" filter="url(#dotGlow)"/>
    <text x="220" y="3" font-family="{FONT_FAMILY}" font-size="12" font-weight="700" fill="{DARK_BG}" text-anchor="middle">●</text>
    <text x="250" y="0" font-family="{FONT_FAMILY}" font-size="13" font-weight="600" fill="{TEXT_SECONDARY}">{esc(legend_fork)}</text>
    <circle cx="530" cy="-4" r="8" fill="{EMBER}" filter="url(#dotGlow)"/>
    <text x="530" y="3" font-family="{FONT_FAMILY}" font-size="12" font-weight="700" fill="{DARK_BG}" text-anchor="middle">◆</text>
  </g>
  
  <!-- Footer -->
  <g transform="translate({w//2 - 100}, {h - 50})">
    <text x="100" y="28" font-family="{FONT_FAMILY}" font-size="14" font-weight="600" fill="{TEXT_MUTED}" text-anchor="middle">Stinger Files</text>
  </g>
</svg>'''
    
    return svg

# ═══════════════════════════════════════════════════════════════════════
# Main
# ═══════════════════════════════════════════════════════════════════════

def main():
    ensure_dirs()
    
    print("Generating comparison images...")
    
    # Image 1: Performance Comparison
    for lang in ["en", "ru"]:
        svg = create_perf_comparison(lang)
        svg_path = DOCS_README / f"perf-comparison{'-ru' if lang == 'ru' else ''}.svg"
        png_path = DOCS_README / f"perf-comparison{'-ru' if lang == 'ru' else ''}.png"
        write_svg(svg_path, svg)
        svg_to_png(svg_path, png_path, width=1600)
    
    # Image 2: Massive File Operations
    for lang in ["en", "ru"]:
        svg = create_massive_ops(lang)
        svg_path = DOCS_README / f"massive-ops{'-ru' if lang == 'ru' else ''}.svg"
        png_path = DOCS_README / f"massive-ops{'-ru' if lang == 'ru' else ''}.png"
        write_svg(svg_path, svg)
        svg_to_png(svg_path, png_path, width=1600)
    
    # Image 3: Feature Comparison
    for lang in ["en", "ru"]:
        svg = create_feature_comparison(lang)
        svg_path = DOCS_README / f"feature-comparison{'-ru' if lang == 'ru' else ''}.svg"
        png_path = DOCS_README / f"feature-comparison{'-ru' if lang == 'ru' else ''}.png"
        write_svg(svg_path, svg)
        svg_to_png(svg_path, png_path, width=1600)
    
    print("\n[OK] All comparison images generated!")
    print(f"  Location: {DOCS_README}")

if __name__ == "__main__":
    main()