# SF-019 — технический план (рабочий документ, не для коммита в upstream)

Задача: убрать мерцание (пересоздание popup-окна) и смещение строк контекстного меню в момент,
когда асинхронно приходят закреплённые расширения оболочки (Text Utils Pack).

## Первопричина (подтверждена по коду)

1. `MenuView::root_gen` входит в `LevelKey` **каждого** уровня (`fluent_menu.rs:266-270`);
   `sync_popups` строит `wanted` с `root_gen: m.root_gen` (620-624) и считает `keep` как длину
   префикса равных ключей через `take_while` (640). Любой инкремент `root_gen` ⇒ `keep = 0` ⇒
   все popup-окна уничтожаются (`remove_window` в `cx.defer`, 655-660) и открываются заново
   (644-649). Это и есть видимое мерцание.
2. Инкременты: `inline_pending` → 958; `set_pending` → 984 (held-back join) и 996 (пустой ответ →
   удаление строки).
3. Усиление: плейсхолдер — одна строка (`sub_items` 1012 `placeholder("Yükleniyor…")`) → N реальных
   строк, значит `bounds` уровня 0 тоже меняются (рост высоты) ⇒ окно всё равно пересоздаётся,
   и строки под блоком сдвигаются вниз.

Вывод: **нужны обе правки** — (a) меню должно открываться сразу в финальной высоте (кэш метаданных),
(b) замена должна идти без инкремента `root_gen` при равных `bounds`.

## Контракт кэша

Только то, из чего рисуется строка: `key`, `label`, `icon: Option<Arc<ShellIcon>>`, `has_children`.
`ShellItem` целиком кэшировать нельзя: `id` и `deferred` валидны только внутри своей COM-сессии
(`rf_win::ctxmenu::invoke` считает offset от `id − 1` в новой сессии ⇒ чужая команда). Реальные
строки всегда из свежего ответа shell; кэш — только для вида.

Инвалидация — по сигнатуре набора закреплённых ключей (sorted из `ShellExtPref`), что автоматически
учитывает `note_in_app` / `pin_winrar_once` (SF-014). Кэш — `std::sync::Mutex`, не `thread_local`:
все обращения на UI-потоке внутри `cx.update`.

## Locator (решение)

Не скан по меткам (коллизии с Turkish-метками app-строк) и не поле в `Menu` (конструкторов ~20).
Вместо этого `MenuView` получает поле `pinned_block: Option<(usize, usize)>` (начальный индекс,
число строк), задаваемое **до первого `sync_popups`** — по образцу существующего хука `hold` в
`show_ex` (363-365). Приватный `show_ex` получает параметр; публичные обёртки передают `None`.

Замена: `MenuView::swap_pinned(items, cx)` — splice реальных строк на диапазон `pinned_block`,
**без** `root_gen += 1`; `open` корректируется на дельту (если индекс после блока), `glides`
очищаются, `cx.notify()`. При N == N `bounds` равны ⇒ `keep` не нулевой ⇒ окно живёт, только
перерисовка. При N != N (кэш устарел) `bounds` расходятся ⇒ окно перестраивается — корректно и редко.

## Правки по файлам

1. `crates/rf-app/src/shell_exts.rs`
   - удалить мёртвые `PINNED_METADATA` (25-27), `PinnedMetadata` (32-38), сломанные
     `get_cached_pinned` (236-252) и `update_pinned_cache` (256-262) — они не компилируются (E0425);
   - добавить `PinnedMeta`, `PINNED_META: Mutex<Option<(Vec<PinnedMeta>, Vec<String>)>>`,
     `pinned_signature`, `store_pinned_meta`, `pinned_meta`; импорт `std::sync::Mutex`;
   - исправить doc-комментарии 9-11 и 21-24 (сейчас warn: unused doc comment).
2. `crates/rf-app/src/fluent_menu.rs`
   - поле `pinned_block` в `MenuView` + инициализация в `show_ex` + параметр `show_ex`;
   - `swap_pinned` (in-place, без `root_gen`);
   - ранний return в `inline_pending` (943) при отсутствии строки-плейсхолдера `Sub::Pending { key }` —
     сейчас он безусловно инкрементит `root_gen`, очищает `open`/`glides` даже когда менять нечего.
3. `crates/rf-app/src/ctx_menu.rs`
   - убрать lossy cache-hit ветки в `split_shell_items` (2078-2094: берёт `(pinned, _rest)`,
     оставляет нерасщеплённый `more_src` ⇒ дубли) и `load_shell_more` (2168-2184: возвращает
     `(pinned, keep)` с нерасщеплённым `keep`; на miss `pinned_src` вычисляется и отбрасывается ⇒
     строки исчезают);
   - `pinned_meta_rows(cx)` — строки из кэша, `enabled(false)` (нельзя кликать: нет сессии),
     иконка через `fluent_menu::shell_menu_icon`, иначе `icon(L::Puzzle)`;
   - в `items_menu` (753-756) и `background_menu` (857-860): при тёплом кэше вставлять N строк и
     передавать блок в `show_ex`; иначе как сейчас (`pinned_exts_row()` + placeholder);
   - в async-блоке (224-241) — `swap_pinned` вместо `set_pending`/`inline_pending`.

## Не трогать

SF-003/SF-004 (updater off), SF-006 (hide/pin/order/group + замер `the_arrangement_costs_microseconds_per_menu`,
`shell_exts.rs:526-544`), SF-013 (STA-пул, `SHELL_WAIT` 6 s, `session_bind`), SF-014 (WinRAR),
пути десктопных меню (`shell/desktop/menus.rs:136, 239, 266-271`).

## Проверки

- `cargo check -p rf-app --message-format=short` — должно быть 0 ошибок (сейчас 2×E0425).
- `cargo test -p rf-app -p rf-win -p rf-core`; юнит-тесты: `pinned_meta` инвалидируется по сигнатуре,
  `store_pinned_meta` не кэширует `id`/`deferred`, `swap_pinned` не меняет `root_gen` при равной
  структуре и корректирует `open`.
- Убедиться, что кэш вне `apply` (замер SF-006 не регрессит).
- Затем: review → tester → `CUSTOMIZATIONS.md` (SF-019 576-593, хвост SF-018 595-611),
  `CHANGELOG_STINGER.md` (104-109 + осколки 111-113, 115), `BENCHMARKS.md` при замерах,
  commit + `git push origin stinger/main`.

## Ход работ (чекпоинты)

- [x] Бэкап незакоммиченного: `C:\Users\aefre\AppData\Local\Temp\opencode\sf019-backup-20261210-112549`.
- [x] `shell_exts.rs`: мёртвый `PINNED_METADATA`/`get_cached_pinned`/`update_pinned_cache` удалены;
      добавлены `PinnedMeta`, `PINNED_META: Mutex<...>`, `pinned_signature`, `store_pinned_meta`
      (предикат покрыт групповыми строками SF-014), `pinned_meta`. `PinnedMeta.icon: Option<ShellIcon>`
      (не `Arc` — `shell_menu_icon` берёт `&ShellIcon`).
- [x] `ctx_menu.rs`: `split_shell_items` — расщепление всегда из своей сессии + `store_pinned_meta`
      после сплита; `load_shell_more` возвращён к исходной однострочной версии (без кэша —
      закоммиченная версия SF-019 там была несогласованной и ломала строки).
- [x] `cargo check -p rf-app` — exit 0, ошибок нет (E0133 в `rf-win/dnd.rs` — существующие warning'и).
      Остались warning'и «never used» для `pinned_meta`/полей `PinnedMeta` — уйдут после проводки.
- [ ] `fluent_menu.rs`: `pinned_block`, параметр `show_ex`, `swap_pinned`, ранний return в
      `inline_pending`.
- [ ] `ctx_menu.rs`: `pinned_meta_rows`, проводка в `items_menu`/`background_menu`/async-блок.
- [ ] Тесты (сигнатура, отсутствие `id`/`deferred` в кэше, `swap_pinned` без `root_gen`).
- [ ] `cargo test -p rf-app -p rf-win -p rf-core`; review → tester; документация; commit + push.

## Риск / что не проверено

- Холодный кэш (первое меню после запуска) по-прежнему даёт плейсхолдер → одноразовый flicker
  принимается как допустимый (как и до правки).
- Реальный двух-оконный прогон с Text Utils Pack не выполнялся без разрешения пользователя.
## SF-020 — 2026-12-12 recovery (local only)

HEAD and origin/stinger/main e0d97a341058bbcc9cbad65c7af3fbac149f0a0b.
Backup backup/sf020-20261212 at 0646f7b9112bb8d8797af1a2e2fe72dadde57bfa
contains both interrupted Rust edits and the original notes below. Separate index, empty snapshot diff.
No push, rebase, install, UI automation or changes to the installed app allowed.
GitHub latest: v1.1.3-stinger.2 (fork), v1.2.0 (upstream).
Merge base 3f13bb8be7c3707d4b20d65c67608128aff89357; v1.1.6 855359a5e21a15e525fe189ee0d593e8ad642e7a;
v1.2.0 7a0a0c8d7d9bc777e3002e01b3f951e0c5b4a3fe; fetched main 344c7b88852324b95d484491838903f83c272c9f.
Commit/file counts (-M -C): base to fork 59/187, base to release 658/517, release to main 94/192.

Recovery inventory (see CUSTOMIZATIONS for history; historical claims are not fresh acceptance tests):

| SF | Scope | Evidence this run |
|---|---|---|
|001|Independent archives|selection split unit test|
|002|Fork identity|historical only|
|003|Updater guard|historical only; must remain enabled|
|004|Upstream alerts|version comparison tests, not live notifications|
|005|Conflict manager|no manual check|
|006|Extension preferences|ordering, hide, pin, group, persistence tests|
|007|Mass drag|no new drag run|
|008|Mass clipboard|no new 356k run|
|009|Resume deduplication|no interruption run|
|010|External folder opening|no timing run|
|011|Icons/metadata/installer|not installed|
|012|Index example|not run separately|
|013|STA pool|no live hang test|
|014|WinRAR grouping|synthetic grouping/icon tests passed|
|015|Independent archive counts|real RAR test ignored by suite|
|016|Conflict comparison|no live check|
|017|Ctrl double click|no live check|
|018|Journal test isolation|historical fix d5424305|
|019|Pinned cache|interrupted; old completion mark superseded|

Baseline and four failures: BENCHMARKS SF-020. Next: SF-021; SF-022 RAM cause unknown.
SF-023–029 and SD-001–004 pending. Old push instruction below superseded by local-only request.

## SF-021 — 2026-12-12 code checkpoint

Replaces the interrupted plan above. Architect traced popup churn to root generation
and geometry. Reviewer identified UI hashing cost and missing layout tests: bounded
input, cleared hover animation and added a swap test. Tester log and failures in
BENCHMARKS. One cache slot, no COM offsets; no live validation of TXT/archive,
mixed, background, Unicode, network, missing extensions, changing selections or
two-window behavior. Text Utils Pack and WinRAR still require manual acceptance.
SF-022 next: isolated process measurements; do not touch running user instances.

## SF-022 — initial observations, still open

See BENCHMARKS SF-022. Isolated 100k-file open peaked at 126709760 bytes private
commit, not 16.4 GB. No demonstrated cause. Existing controls: `image_cache.rs`
thumbnail LRU and deferred GPUI drop_image, `fluent_menu.rs` 256 icon entries,
`foldersize.rs` default 20000, `ctxmenu.rs` four sessions per STA, `sta.rs` six
shell threads. These limits alone do not prove bounded total memory. Next probes:
repeat navigation/preview and cancellation in one process, profile queued work,
GPU eviction, clipboard and helper PIDs. No mouse/keyboard automation authorized.
Continue independent upstream audit against pinned SHAs, not a moving main.

## SF-023 — comparison saved; semantic review incomplete

See UPSTREAM_AUDIT.md and JSONL. Reproduction script verified against all three
spans; character patches outside checkout. Next: test SF-024-A TAR budget
accounting; keep other changes pending rather than merging entire commits.

## SF-024-A — TAR budget adapted, regression verified

Before/after and isolated four-crate run: BENCHMARKS. Reviewer confirmed shared
accounting. The small allocation branch is limited to 4 MiB; sanitize rejects
unsafe names and returns None for empty normalized paths, not traversal. No
unrelated worker changes. Next independent unit: SF-024-B no-clobber creation.

## SF-024-B — local checkpoint

Windows regression run in BENCHMARKS. Creation tries numbered names on part
collision. An edit refuses an existing part, even after a crash; preserve it for
manual inspection. No hostile live path swap guarantee. Failed cleanup can leave
a part. macOS exclusive rename not built here. Next: review 07a82817 extraction
link checks across internal and external engines before SF-025. SF-021 live menu,
SF-022 growth reproduction, SF-023 semantic review and remaining SF/SD stages open.

## SF-024-C — pre-existing link checks

ZIP regression reproduced; ZIP and TAR junction tests pass after adaptation.
Workspace result in BENCHMARKS. Existing internal extraction paths check ancestors;
not race-proof against simultaneous directory changes. No mass upstream merge.
SF-024 A/B/C are separate local units, not completion of all SF-024. Next:
remaining high-risk transfer/undo review and SF-025 recursive archive planning.

## SD-001 — independent source investigation

Source found and pinned, HTTP-only loopback verification with cached dependencies
in BENCHMARKS. STINGER_DOWNLOAD_ARCHITECTURE.md records protocol, license gates
and SD-002–004 proposals. Full dependency resolution blocked offline; no install
or repository dependency change. No Stinger downloader binary yet.

## SF-024-D — local merge replay

Adapted #1632; tested an actual local move, its undo pair and reverse move.
Existing destination item preserved. No live UI or cross-volume run. Two extra
test failures on first independent run passed both isolated and on full repeat;
see BENCHMARKS, do not claim these resolved.

## SF-026 — migration design only

Debug binary built from 3c36e8d6. PE product branding already present but binary
and shared directory names remain legacy. STINGER_MIGRATION.md records rollout
and rollback requirements. No profile, association or tray behavior changed.

## SF-027 — preliminary inventory

FEATURE_INVENTORY.md records defaults, module owners and open measurements.
HyperTask is an upstream add-on, not bundled here. No large feature removal.

## SF-028 — partial validation checkpoint, not a release

`sf028_integrity` reviewed and run twice successfully; see VALIDATION.md for
the current evidence, debug binary hash and open gates. Workspace through
SF-024-C plus 3-crate repeat after SF-024-D. Do not add these counts together.
All commits local. No tag, version bump, install or push. Do not infer completion
from historical checkboxes. Next priorities remain data integrity (other transfer,
network and IPC changes), sustained SF-022 profiling and SF-025 recursive planning.
Current split uses top-level selection count in status_center.rs, assigns
remainder to last archive, and ignores the actual published name in compress_many.
SD-002/003 not implemented; SD-004 provider design only. SF-029 not built (на момент этой
контрольной точки; SF-029-A сделан позже — см. раздел «SF-029-A» в конце).

## 2026-12-13 SF-022-A — resumed at 151c9444

Seven successful engine cases in BENCHMARKS. 700k flat peak commit 377.2 MiB,
settled private 5.7 MiB. No proof of the reported 16.4 GB cause. Mock bin 100k
shows a 28.3 MiB transient increase while copying results. Inspect duplicate
selection/undo copies and progress backlog next. No real recycle tests allowed.
Upstream fetched v1.2.1 b8cf0b581fc3df214bc77757a590cfe22c87eea3 and main
4ce9b34cca0663e59a63786a9f06a951eee132a1. HyperDownload main a9b7bdf97d6aea809c76fab4ae881c01d6ba6b1d;
latest release still 0.2.1. No merge or install.

## SF-022-B — reduced transient copies

17 safe tests passed. 100k mock bin peak commit 104.4 → 70.3 MiB; retained
history 33.8 → 35.8 MiB; no long-term leak conclusion. No shell notifications
or GPUI in this probe. 100k callbacks are produced by the real record loop.
Next: bound queued progress without losing control messages, audit current
upstream and investigate real view snapshots. Do not query the user's bin.

## SF-024-E — additional upstream image safeguards

Adapted 50919ba1 and 94e266c5 from the fetched main after 1.2.1. Independent
50-test run passed. Next review upstream transfer integrity and new audit spans.

## SF-024-F — Nearby transfer integrity

Checked offer totals, concurrent stream claims, resume bounds, lengths and
hashes. Review follow-up: default absent offsets to zero and move destination
probes to a blocking worker. Independent validation: 11 unit + 8 loopback
passed, including resuming a partial file and retrying damaged content.
No live device test. Next: SF-022 progress queue and view retention; the
16.4 GB report remains unexplained. SF-023 semantic audit still incomplete.

## SF-022-C — progress backlog

Coalesced adjacent progress at the producer; retained control messages and
disconnected unanswered replies on shutdown. Independent review and 5 targeted
tests passed. Three isolated pairs at 700k named updates: ~65.3 MiB vs 4 KiB
private commit growth with no consumer. Next inspect selection/view snapshots
and retained operation history. No reproduction of 16.4 GB yet.

## SF-022-D — confirmed selection and pins

Move the selection once and borrow unchanged pins. Independent review and six
filtered tests passed. No real window test. Next quantify retained undo history
and view snapshots without touching the user's bin or discarding undo records.

## SF-024-G — prevent a direct restore overwriting a new occupant

Switched to non-replacing rename. Three targeted tests passed independently.
Next: SF-024-H, avoid stale recycle names after redo and keep unrelated redo
entries. Direct no-clobber alone does not establish source identity.

## SF-024-H — fresh recycle history

Implemented guarded replay and actual-result recording. Review follow-up:
return unstarted operations on closure drop. Independent run: 9 passed.
Partial or shell restores deliberately have no redo for that batch. A panic
after mutation cannot safely reconstruct progress. Path-based records still
cannot detect external file replacement. No real shell test. Resume SF-022
retention measurements and SF-023 audit next.

## SF-022-E — isolated retention measurements

Independent exact filters verified the two manual probes. 700k entries with
selection and one snapshot: 172.4 MiB above baseline. Separate 400k-pair
history: 74.2 MiB. Both below 1 MiB delta two seconds after dropping the test
data. Neither reproduces 16.4 GB. Next identify the exact process, operation
and memory counter in the report before a live isolated window run. Continue
SF-023 separately; no installation, publication or real bin access.

## SF-022-F — isolated PID measurements

User confirmed 16.4 GB was shown for Stinger Files itself; operation and
counter unknown. New private WS column present in all 44 samples. Empty
folder and 100k-file windows exited normally. Max sampled private WS 31.5
and 58.2 MiB respectively. Debug build at d2066c24 (hash in BENCHMARKS).
No cause established. Next investigate repeated work within one process
without input automation; continue selective upstream audit.

## SF-024-I — archive pause/cancel

Adapted #1951. Reproduced ignored pause and uninterruptible skipped reads,
including TAR. After review, cancelled progress is suppressed; independent
10-test selection passed. Next extend the frozen SF-023 inventory through
1.2.1 and the pinned main. The debug EXE from d2066c24 predates this fix.

## SF-023-B — mechanical inventory through 4ce9b34c

Default index reproduced; independent extended index matched. Upstream:
819 commits, 607 distinct destination paths, 102 overlap paths across four
spans. See UPSTREAM_AUDIT for the direct vs cumulative counts. Semantic
review remains open. Next SF-025: plan recursive independent archive batches
without changing legacy count mode or weakening no-clobber publication.

## SF-025 — independent ZIP archives under limits

Implemented `SplitLimits` and `compress_zip_parts` in rf-archive (a split ZIP
writer that knows the exact finished size, including ZIP64 end records and the
central directory), the AES path through the `zip` crate with an upper bound per
entry, and the dialog fields plus `status_center::compress_zip_limited` in
rf-app. Legacy count mode, multi-volume mode and the upstream updater are
untouched. Local commits only; no push, install or live system change.

Tests: `cargo test -p rf-archive --lib` 90 passed / 2 ignored (the 10000-file
run is one of them and passed separately), `cargo test -p rf-app --lib`
1345 passed / 17 ignored, `cargo test -p rf-core` 481 passed. `rf-win`:
2491 passed, 3 failed — `default_fm::tests::enable_disable_in_scratch_key`,
`dock::island::tests::a_popup_made_from_a_framed_window_has_no_frame_left`,
`look::pdf::tests::renders_a_page`; all three fail on a clean `main` too
(checked with `git stash`), so they are not SF-025 regressions.

Known limits: the encrypted path can end a few dozen bytes per entry below the
limit (upper bounds, never above); a streamed file larger than 64 MiB may be
compressed twice at a boundary; an archive that holds only folders can appear
when the size limit is smaller than the folder chain. Measurements in
BENCHMARKS; the GUI was not exercised in a live window in this step.

Test evidence and one flake: logs under `%TEMP%\opencode\sf025-verify-*`.
`transfer_view::tests::speeds_are_in_the_apps_own_sizes` failed once in a
parallel `cargo test -p rf-app --lib` ("44,0 МБ/sn": the unit word comes from
the interface language) and passed alone and on the repeated full run. The test
and `transfer_view.rs` are untouched by SF-025; its own comment records the
race with the test that walks every language. Not fixed or skipped here.

## SF-025-A — acceptance on 00cbee56 (2026-12-13, local only)

Reviewed 6c2e2a21..00cbee56. The previous AES upper-bound and GUI statements
above describe the old implementation, not acceptance. Four new tests failed
before fixes and passed afterwards. See CUSTOMIZATIONS and BENCHMARKS for the
changes, raw counters and independent tester results. Local architect and
reviewer returned no text; review of this change was by the lead, not an
independent sign-off. No installation or push. Pending: manual dialog, low
disk space/mid-write device failure, long-running memory and network tests.
Size/mtime checks are not snapshots and cannot detect all concurrent edits.
Workers can finish reads already in flight; pause is cooperative. Directory-only
parts are valid when a real directory tree needs them. A path whose required
headers cannot fit is an error. Recompression at file boundaries remains.

Unrelated issues, documented only:

* `rf-win/src/default_fm.rs:360`: heal registers current_exe (rf_win-*.exe)
  but is_enabled requires the substring rustyfiles. Same test binary copied
  under the isolated scratch name rustyfiles-test.exe passed, unchanged.
* `dock/island.rs:299`: DWM physical frame bounds 960/720/1266/966 vs
  virtualized 640/480/844/644, 144 DPI. Same test passed with process-only
  `__COMPAT_LAYER=HIGHDPIAWARE`. No display settings changed.
* `look/pdf.rs:139`: raw WinRT PNG IHDR for requested widths 200/400/800
  measured 280x140, 560x280, 1120x560 before the app decoder. DPI-aware
  rerun still failed. The Windows renderer's 1.4 multiplier is observed;
  its internal cause is not established. Do not equate this with the 1.5 DWM factor.
* `transfer_view.rs:717`: Latin MB assertion vs Cyrillic МБ. `i18n.rs:224`
  uses a thread-local UI language in tests but still writes process-wide
  `rf-core/src/format.rs:87` UNITS. Mixed МБ/sn is consistent with that race;
  no new failure in acceptance. `i18n_source.py --check` passes, full
  `i18n_check.py` fails for 47 incomplete locales. No test relaxed.

### Ручная приёмка GUI

Проверенный Release EXE: SHA-256
`0088A61D4FCB5D38AB9958E1D0DA5995DD4BB7A83EF2326FCEFEA06C76BB2B54`.
Два запуска из отдельной копии. Окно `samples - rustyfiles` отвечало.
UI Automation: 0 дочерних элементов. В первом логе `0x80070578` (invalid
window handle); второй запуск без UIA завершился с кодом 0 без такой ошибки.
Кнопки и поля вручную не проверены. Из нового PowerShell:

```powershell
$g = "$env:TEMP\opencode\accept025-182557\gui"
$env:RUSTYFILES_CONFIG_DIR = "$g\manual-$([guid]::NewGuid())"
New-Item -ItemType Directory $env:RUSTYFILES_CONFIG_DIR | Out-Null
$env:RUSTYFILES_MULTI_INSTANCE = '1'
& "$g\rustyfiles.exe" "$g\samples"
```

1. В тестовом окне выберите `tree`, контекстное меню архивации → «Создать
   архив…», не быструю команду ZIP. Каждый раз задавайте новое имя.
   Проверьте видимость кнопок, ввод, +/- и пресеты. По умолчанию ZIP,
   независимых архивов 1, лимиты 0 и 0, MB. Оба нуля → один обычный ZIP.
2. Файлов 3, размер 0 → четыре ZIP с 3/3/3/1 файлами. Распакуйте каждый
   отдельно: десять файлов по 96 КиБ, вложенная папка `文件` и `empty`.
3. Файлов 0, размер 200 KB → пять ZIP не больше 204800 байт. 1 MB и 1 GB
   → по одному ZIP. 1 KB → ошибка с именем файла. Файлов 1 и 200 KB →
   десять ZIP. Повторите с тестовым паролем, проверьте распаковку с ним.
4. Введите -1, 1.5, 10000001 файлов или 1000001 размера: отказ. С активным
   лимитом по очереди выберите 7z, деление на тома, число архивов 2 (для
   последнего выделите две позиции): отказ без создания файлов. Обнулите
   лимиты и отдельно проверьте прежние режимы.
5. Выберите `large` (3 × 96 МиБ), максимальное сжатие, 1 файл, 160 MB.
   Следите за прогрессом, поставьте на паузу, возобновите. После первой
   части снова приостановите и отмените без возобновления. Проверьте, что
   нет `.part`, все опубликованные ZIP читаются и исходники остались.
   Повторите с тем же именем: предыдущий ZIP не должен измениться.

## SF-025-B — компактное окно и контекстное меню, 2026-12-13

Пользователь подтвердил на SF-025-A открытие трёх независимых ZIP, паузу,
возобновление, отмену и пресеты количества. Претензия: обрезан низ формы.
На базе e9edbbfb переработана только сторона rf-app: четыре режима, фильтр
по формату, поле размера с единицей, прокрутка над кнопками, перевод RU.
Оба подменю «Выбрать» убраны, выделение и горячие клавиши сохранены.
При первом тесте реальный WinRAR без verb оставался в «Других параметрах».
После исправления TXT и ZIP трижды дали WinRAR, Text Utils Pack, Open with
Sublime Text; папка — WinRAR. Превью совпало. Команды не запускались.

Локальный архитектор дал частичный разбор; его вывод о единственном пункте
«Выбрать» не подтвердился. Ревьюер не вернул заключение, ревью выполнено
самостоятельно. Логи локального тестера сверены: 4420 passed, 3 failed,
62 ignored; те же default_fm, dock/island и look/pdf падают на чистой базе.
Проверки `cargo check --locked -p rf-app --all-targets`, debug и Release
успешны. `i18n_source.py --check` и `i18n_check.py ru-RU` прошли. Прочие
локали требуют перевода новых строк. Замеры и ограничения — в BENCHMARKS.

Изолированная сборка `%TEMP%\opencode\sf025-ui-200318\release\rustyfiles.exe`,
SHA-256 `9E1DE75BA1E8A0C561A52B4A373FDA16C1382EE328763FE102FE77C72B0E0B69`.
Отдельный `RUSTYFILES_CONFIG_DIR`, `RUSTYFILES_MULTI_INSTANCE=1`, данные
рядом в `samples`. Проверить вручную: `tree` → ZIP → по лимитам (3 файла);
четыре TXT → по количеству (2); переключить 7z, TAR и тома. Проверить кнопки
на малой высоте и повторное открытие меню в двух окнах. Реальный DPI кроме
150% и визуальное отсутствие мерцания не подтверждены. Без установки и push.

## SF-025-C — меню не перерисовывается при ответе Shell, 2026-12-13

Пользователь принял SF-025-B полностью и сообщил о мерцании: сначала меню с
пунктом «Расширения оболочки», затем пустой серый прямоугольник, затем
WinRAR/Text Utils/Sublime, с изменением размеров. Причина найдена замером, а
не догадкой: превью закреплённых строк кэшировалось по точному выделению
(папка + пути + настройки), поэтому каждый новый файл был промахом. Меню
открывалось с одной строкой-заглушкой; ответ Shell менял число строк,
`root_gen` рос, `sync_popups` закрывал и заново создавал окно popup — отсюда
один непокрашенный (серый) кадр, новая геометрия и потерянный hover.

Временный зонд на 36–38 открытиях (debug, без мыши и клавиатуры) на b0e18cf1:
19–22 пересоздания окна за прогон, p50 167–243 мс на открытие. После правки:
0 пересозданий, 2 изменения размера на месте (первое меню двух типов,
345→377 и 313→377 px), p50 170 мс — время открытия не изменилось.

Что сделано: превью кэшируется по типу элемента (расширение или фон папки),
до 8 типов и 512 КиБ, пустой ответ тоже запоминается; заглушка убирается до
создания окна, если у типа нет закреплённых строк. Уровень с изменившейся
высотой меняет размер на месте, а пересоздаётся только если сдвинулась его
позиция (меню, развёрнутое вверх у нижней кромки). Второго кэша и лишних
запросов к Shell нет. Убраны собственный пункт «Отправить», его переключатель
в настройках и весь код SendTo; системный «Отправить» остался в «Других
параметрах». WinRAR, Text Utils Pack и Sublime Text не тронуты.

Проверки: точечные тесты модулей (`fluent_menu:: shell_exts:: ctx_menu:: prompt::`) — 44 passed, 2 ignored; полная регрессия —
rf-app 1349/0/18, rf-archive 99/0/3, rf-core 481/0/0, rf-win 2491/3/41 (те же
три прежних падения); `archive_tools_live_shell` — exit 0, состав и порядок
прежние. `cargo check --all-targets` и Release-сборка успешны. Независимое
ревью: ревьюер на локальной модели снова завершился без текста (как и в
SF-025-B), поэтому diff проверен самостоятельно по пунктам: границы цикла
resize, отсутствие устаревшего превью и команд в кэше, мёртвый код после
удаления SendTo, сериализация старых настроек без поля `send_to`, тесты.
Тестер на локальной модели прогонял точечные тесты, live-shell, i18n и
`cargo check` независимо; его отчёт приложен к финальному сообщению.

Не измерено: два окна в одном процессе (нет автоматизации Ctrl+N), сравнение
пикселей, живая мышь, меню в Release-сборке (только запуск и закрытие). Первое
меню нового типа за запуск всё ещё подрастает один раз — на месте, без серого
кадра; это ограничение записано в BENCHMARKS.

## SF-025-D — классический вид меню по умолчанию, 2026-12-13

Пользователь принял SF-025-C, но сравнил Release-сборку с установленной
1.1.3-stinger.2 и увидел другое меню. Причина не в рендерере: `fluent_menu.rs`
не менялся относительно upstream v1.1.3. Изолированная конфигурация сборки
создала профиль с `menu_material = automatic`; на окне с HyperGlass это
liquid-вид: строки 34 px, отступы 8/6, капсула подсветки, свой разделитель.
В рабочем профиле пользователя `menu_material = micaalt` — классический вид:
строки 32 px, отступы 4/4, обычная подсветка. Там же `backdrop = micaalt`,
поэтому установленное приложение и выглядит как оригинальный Rusty Files.

Исправление: умолчание `MenuMaterial` — `MicaAlt`; явный выбор, включая
`automatic`, сохраняется и Automatic остаётся в настройках. На Windows 10 без
Mica умолчание откатывается на прежний Acrylic, а не на непрозрачный фон.
Рендерер, кэш и ресайз SF-025-C, закреплённые WinRAR/Text Utils/Sublime,
диалог архивации и удаление «Отправить» не тронуты.

Проверки: `settings::lenient_tests::popup_material_*` — 2 passed; фильтр
`settings::` и `fluent_menu::` — 41 passed; `cargo check --locked -p rf-app
--all-targets` — exit 0. Полная регрессия и Release-сборка — в BENCHMARKS.
Визуальное сравнение скриншотами не выполнено: пробник SF-025-C при
работающем втором экземпляре не создаёт окна меню. Сравнение сделано по
конфигурации и по коду метрик; ручную проверку внешнего вида выполняет
пользователь на изолированной сборке.

Итог: полная регрессия `sf025d-final-232337` — rf-app 1349/0/18, rf-archive
99/0/3, rf-core 481/0/0, rf-win 2491/3/41 (те же три прежних падения).
Изолированная сборка `%TEMP%\opencode\sf025d-rel-232529\rustyfiles.exe`,
SHA-256 `128078BAFF9F4EB27CE36CA7BF59EDE4DF993CA859AB73CA789F9533145CAA80`;
свежий профиль записал `menu_material = "micaalt"`, окно ответило, exit 0,
в логе нет ERROR и panic.

## SF-026 — Stinger Files (2026-12-14, только локально)

SF-025/A/B/C/D приняты пользователем. Исходная точка `stinger/main` / `6a7d553d`,
дерево было чистым. Инвентаризация и границы переименования — `CUSTOMIZATIONS.md`.
Новый основной EXE, оформление Windows, отдельные IPC и профили; в интерфейсе
загрузок — Stinger Download. Не менять движок, MEGA, Mica Alt и принятый дизайн.
Перенос только по `-MigrateProfile` до первого запуска, без слияния, см.
`STINGER_MIGRATION.md`. Интеграции нужно включать отдельно.

Architect выявил конфликты профилей, IPC и COM. Reviewer не вернул текста:
независимое ревью не подтверждено. После собственной проверки исправлены
заголовок загрузок, изоляция state pipe и применение иконки тестовой копии.
Tester: один полный прогон 4764/8/62; 5 регрессий локализации исправлены,
точечно 5/5. Три известных сбоя rf-win оставлены, подробности в BENCHMARKS.
Политика PowerShell заблокировала `scripts/test-stinger-install.ps1`;
синтаксис установщика проверен, установка/откат/удаление пока не подтверждены.
Не менять рабочую установку, не публиковать, не интегрировать upstream.

Первая изолированная Release-копия: чистое окно `Folder A - Stinger Files`,
`micaalt`, второй запуск добавил Folder B в первую копию (`--state`, две
вкладки), multi-instance открыл отдельное окно. Все процессы вышли с кодом 0.
Эту копию не использовать для установки: отдельная проверка `--stinger-stamp-link`
выявила STG_E_ACCESSDENIED. `rf-win/src/shortcut.rs`: при `STGM_READ` именно
`IPropertyStore::SetValue` возвращал `0x80030005`; теперь для записи используется
`STGM_READWRITE` с проверкой цели на том же объекте. Точечный Rust-тест и
проверка Debug CLI прошли (см. BENCHMARKS). Следующий шаг — собрать и проверить
Release из чистого локального коммита; окончательный путь и SHA-256 в отчёте.

### SF-026 — приёмка и подготовка перехода на 1.1.3

Пользователь подтвердил ручную проверку `95ca77c4`: контекстное меню,
архивация, WinRAR, Sublime Text, Text Utils Pack, копирование, перемещение,
ребрендинг. Предыдущий Release `c6cb4754f4dd08a5c735f08171f658f857c6e3f24c657c2ed54ae59b725a0477`
прошёл тесты окон, IPC, `--state`, ярлыка и Mica Alt.

Переход репетировался только в `%TEMP%\opencode` с синтетическими настройками.
Архитектор указал на отсутствие интеграционной проверки миграции. Не полагаемся
на APPDATA: Rust получает специальные папки Windows. В sandbox корни заданы
отдельно, без обращения к установленному профилю. Ревьюер прочитал три файла
без доступа к git diff, предупредил о заблокированной DLL, порядке публикации
и временных файлах. Учтено: проверка доступа, бэкап перед импортом, staging,
проверка SHA-256, восстановление данных ярлыка, отказ от принудительной
остановки программ. Старые копии и остатки аварийных стадий не чистить
автоматически. Инструкция перехода — `STINGER_MIGRATION.md`.

Для тестовых скриптов RemoteSigned только на процесс PowerShell. До и после:
MachinePolicy, UserPolicy, Process, CurrentUser, LocalMachine — Undefined.
Рабочий профиль, рабочая установка и системные ассоциации не использовались
для установки/обновления/отката. Реальный переход и push не разрешены.

Финальная регрессия после исправлений: первая компиляция остановилась до
тестов (Windows 1455), с `-j 1` все цели запущены. 4770 прошли, 62 пропущены,
остались только три известных падения rf-win (см. BENCHMARKS). Дальше —
изолированный Release, проверка цикла установки и сохранения после перезапуска;
путь и контрольные суммы пакета — в итоговом отчёте. Перед любым реальным
переходом потребуются отдельное разрешение и внешняя копия профиля.

## SF-027-A — локальная сборка для приёмки

SF-026 (`606ff2f5`) установлен и принят пользователем. Начали с чистого
дерева. Инцидент: 5 548 215 файлов, 48,34 ГБ, журнал 2 951 543 586 байт
без F. План записывается до создания каталогов и выполнения заданий;
отсутствие F не доказывает конкретную фазу или источник последующих изменений.
Размер журнала, ошибки record/sync и полная загрузка при восстановлении
остаются отдельными вопросами. Старые журналы не использовались.

Разделены закрытие панели, сворачивание, запрос отмены и завершение.
Закрытие рабочего окна не равно выходу. При выходе запрашивается отмена
файловых операций; потерянные вопросы не оставляют поток в ожидании.
Остановка кооперативная: уже переданный системный вызов не прерываем силой.
Для локального переноса перед удалением повторно сверяются метаданные;
это не побайтовая гарантия и не защита от всех внешних гонок.

Архитектор и ревьюер вернули пустые отчёты, независимое ревью не зачтено.
Собственная проверка: исправлены потеря окна конфликта и отказ mkdir.
Тестер: 101/0/5, после замечаний добавлены параллельные проверки, итог
101/0/5, замеры в BENCHMARKS.md. Release скопирован отдельно, SHA-256
`245d23a6e1d681d4b0a018227e4ad6cf804c17d17634535d9843aa032dfaa19e`.
Для приёмки только `%TEMP%\opencode\SF027-A-acceptance\Start-SF027-A.cmd`,
не запускать EXE напрямую. Не проверены запуск сценария, окна, задержка
отрисовки, системный диалог Windows и перенос между томами. Следом —
ручная приёмка и содержательное независимое ревью. Без установки и push.

Продолжение 2026-12-15: независимое ревью `2b8f0408` выявило два риска —
молчаливый успех перемещения при `remove_verified == false` и потерю Undo
для файлов, переданных оболочке из `out.failed`. Исправлено: `MoveIncomplete`
с числом оставшихся источников (файлы и каталоги; каталоги, оставшиеся только
из-за выбранного пользователем `Resolve::Skip`, не считаются ошибкой, а
пропущенные пути пишутся в журнал необязательной записью `K` для resume);
результаты дочернего трекера оболочки вливаются в undo родителя. Ревьюер
нашёл, что общий флаг skip мог скрыть чужой оставшийся каталог — исправлено
списком путей и тестом. Целевые тесты: rf-win 58 passed / 3 ignored,
rf-app 55 passed / 2 ignored, 0 ошибок. Release x64 SHA-256
`8f150a826719db1504721b6c412c2eed68087645dfc861aeeab3741d4b1cfa5e`.

Автоматическая GUI-приёмка (изолированный `SF027_SMOKE=1`, синтетика
128 × 256 KiB, лимит 2 МБ/с, только окна тестового процесса, без системного
буфера обмена): копирование между панелями — карточка Copying → Completed,
128/128 совпали по SHA-256, источник цел; отмена — Stopping… → Cancelled,
33 полных файла, временных/частичных нет, источник цел; закрытие окна во
время копирования — ожидание 6,22 с, 128/128 совпали, журнал пуст, процесс
завершился; второе окно в target само показало новую папку `source`;
перемещение в другую панель удалило источник из 128 файлов и записало
128/128 совпадающих по SHA-256, а Undo из палитры команд вернуло папку
`source` и удалило копию в target. Не проверены в GUI: фоновый режим/трей, системный диалог Windows, реальный
перенос между томами, Undo для переданного оболочке файла (только unit-тест),
ручная приёмка. Установка и push не выполнялись.

### SF-027-A — финальный аудит после 51e50635, 2026-12-15

Stinger-Reviewer подтвердил H1 и H3. Исправлен двойной подсчёт родителей
заблокированного файла и ложный успех делегированного Move. Успешный ответ
Windows без исчезновения источника теперь недостаточен. Повторный ревьюер
не вернул отчёт, повторное независимое ревью не засчитано. TOCTOU остаётся:
тест подтверждает сохранность изменённого по размеру источника, но сверка
размера/mtime и удаление по пути не атомарны, подмена с теми же метаданными
может быть не замечена.

Воспроизведено и исправлено зависание при закрытии последнего окна на паузе
без трея. С согласия завершён только зависший тестовый PID 20644. Финальный
Release x64: `4584644b34d118a1afc8635a5088632bde91f6cd2eceba8b9d9d15abec2a2c49`.
Stinger-Tester: 103 целевых теста прошли, 5 пропущены, 0 ошибок; отдельно
прошла отмена C: → D: (24/64 копии, все исходники целы). Отмена внутри
сканирования проверена тестом. GUI: отмена на паузе и закрытие на паузе
оставили по 32 целые копии, закрытие без паузы — 128/128. См. BENCHMARKS.md.
Кандидат для контролируемой установки, не стабильный релиз. Остались ручная
проверка трея/явного выхода и реального частичного отказа Windows. Полная
регрессия, установка, push и SF-027-B не выполнялись.

## SF-027-B — оптимизация журналирования, 2026-12-15/16

Основание: инцидент SF-026 (5 548 215 файлов, журнал 2 951 543 586 байт) и
замер SF-027-A. Рабочая установка SF-027-A, пользовательские файлы и
профиль не изменялись; push не выполнялся.

Architect (~22:58:08–22:59:58, ~1 м 50 с) разобрал накладные расходы: полные
абсолютные пути в каждой записи, один `F` на файл, полная загрузка журнала в
память и полный `rewrite` при resume. От идеи нового расширения `.jrn2` для
всех журналов отказались не сразу: по итогам обсуждения новый компактный
формат пишется в `.jrn2`, старые `.jrn` читаются и возобновляются.

`journal.rs`: переиспользуемый буфер `Writer`, потоковый `scan` с CRC и
`valid_len`, `append_at` обрезает хвост через `set_len` без перезаписи.
`fastcopy.rs`: токены путей `@root:rel` / `!abs`, компактные `J`/`N` с одним
токеном для обычного назначения, батчи `F` (64 на воркер, `F 0,1,0,2`; для
старых `.jrn` — одиночные `F`), битсет `DoneSet` с игнорированием индексов
вне числа `J`, потоковые `summarize`/`load_resume`/`read_head`, открытие
журнала `append_at(valid_len)` до подготовки resume, пропуск активных
операций `RUNNING` в `interrupted()`, скан `.jrn` и `.jrn2`; `resume_race`
обновлён. Добавлены тесты `scan_reports_valid_len...` и семь `sf027b_*`.

Stinger-Reviewer (запуск 23:21:18, повторная проверка 23:36:17) подтвердил
три замечания: журнал не был открыт во время подготовки resume (закрыто
ранним `append_at` и `is_running`), `DoneSet` мог выделить память по
индексу из `F` (закрыто ограничением `i < files`), resume старого `.jrn`
писал батчевые `F` (закрыто флагом `v2` в `Jr`). Дополнительное Low про
poisoned `RUNNING` в `RunTicket::drop` исправлено. Повторная проверка
подтвердила закрытие замечаний. Остаётся теоретическое кросс-процессное
окно во время `load_resume` до открытия `append_at` (не регрессия).

Stinger-Tester (запуск 23:57:05): `cargo check` rf-app all-targets и rf-win
examples — 0; journal 2/0/0; fastcopy 51/0/2 (старый `.jrn` отдельно 5/5);
целевые rf-win 69/0/4, rf-app 55/0/2; полный rf-app 1352/0/18; полный
rf-win 2514/3/43, три падения — известные environmental из BENCHMARKS
(default_fm, dock island, PDF), вне изменённых файлов. `git diff --check`
чист, новых зависимостей нет.

Замер Release (`sf027b_journal_bench`): 200 000 заданий — журнал
76 600 221 → 17 400 223 байт, запись 151.3 → 155.4 мс, `interrupted()`
177.4 → 14.1 мс, resume load+prepare 9.755 → 9.767 с (исходники в стенде
отсутствуют, копирование не измеряется), copy 2000×4KiB с журналом
[373.1, 402.1, 337.6] → [253.4, 243.2, 290.8] мс. Подробности и оговорки —
в BENCHMARKS.md.

Release x64: `cargo build --offline --locked --release -p rf-app --bin
stingerfiles -j 2` (6 м 39 с), SHA-256 `target/release/stingerfiles.exe` и
изолированной копии `%TEMP%\opencode\SF027-B-acceptance\bin\stingerfiles.exe`:
`e7406c69ce384dcdf53eb8092cb4677d802ff5d0f59e79b6e097be570bcc7b2a`.

Автоматизированная GUI-приёмка на синтетике 128×256 KiB (`SF027_SMOKE=1`,
изолированный профиль): копирование между панелями — 128/128 по SHA-256,
папка jobs пуста; перемещение — источник удалён, 128/128 совпали, Undo
вернул 128 файлов источника и убрал копию; убийство только тестового
процесса на середине копирования (16 файлов) оставило `.jrn2` 5 266 байт с
токенами `@root:rel`, `resumecopy` завершил 128/128 по SHA-256, источник цел,
лишних/временных файлов нет, журнал удалён. Не проверялись: кросс-процессная
гонка resume, ARM64, живые диалоги оболочки, матрица трея/выхода на этой
сборке. Установка, изменение пользовательского профиля и push не выполнялись.

## SF-027-B — финальная проверка перед релизом, 2026-12-16

Профилирование Resume (Release x64, `sf027b_journal_bench`, 200 000 заданий,
исходники отсутствуют): всего 9.57 с; `read_head`+`claim` 0.08 мс,
`load_resume` 109 мс, `append_at` 0.12 мс, цикл подготовки 8.79 с,
`threads_for` 0.7 мс, `run_jobs` 3.6 мс, `finish` <0.1 мс. В подготовке
600 000 файловых обращений (по `symlink_metadata` источника и назначения и
`remove_file` временного `.rfpart` на задание) заняли 8.64 с: источник 2.71 с,
назначение 2.75 с, удаление временного 3.18 с.

Исправления: `journal::Writer::lock` (read+write, `FILE_SHARE_READ`) берётся до
`read_head`/`load_resume`; sharing violation → `ALREADY_RUNNING`; блокировка
снимается перед `discard`; тот же хэндл использует `Writer::from_file_at` для
обрезки оборванного хвоста. `interrupted()`/`discard()` не могут удалить или
предложить активный журнал. В подготовке resume добавлен кэш отсутствующих
родительских папок `DirPresence`, `dst` проверяется только для Copy после
наличия источника (Rename не использует), очистка `.rfpart` пропускается при
отсутствии родителя или записи `finished` (для finished replace чистится),
убран дублирующий `remove_file` (его делает `run_job`). Resume 200 000 заданий
9.57 → 0.25 с; размер журнала, запись и `interrupted()` не изменились.

Добавлены 8 тестов `sf027b_*`: блокировка журнала, обрыв до батча `F` для
Copy/Move/Rename, частичное удаление источников Move, несовпавшая копия Move
сохраняет источник, оборванный батч `F`, Undo-пары журналируемого Copy.

Кросс-процессная проверка временным стендом (два дочерних процесса вызывают
`resume` одного `.jrn2`, 4×1 MiB, лимит 1 MiB/s, старт через 150 мс): один
`OK true` за 1.017 с, второй `ERR Bu işlem zaten çalışıyor` за 0.000 с;
назначение 4/4 совпало, `.rfpart` нет, журнал удалён.

Три environmental-теста подтверждены на базовом `37120aba` в изолированном
detached worktree (отдельный target, затем удалён): `default_fm.rs:372`
(`assertion failed: is_enabled(&root)`), `dock/island.rs:299` (`(960, 720,
1266, 966)` vs `(640, 480, 844, 644)`), `look/pdf.rs:139` (`(560, 280)` vs
`(400, 200)`). На изменённом дереве падают те же три, новых нет.

Stinger-Reviewer: критичных/средних замечаний нет. Low: сторонний читатель
без `FILE_SHARE_WRITE` может дать ложное «занято» (тот же best-effort
share-probe, что и раньше); кэш отсутствующей папки может пропустить
best-effort очистку `.rfpart` при конкурентном пересоздании папки; Undo для
пропущенных при resume файлов не восстанавливается (предсуществующее,
в журнале нет undo-записей).

Stinger-Tester: `cargo check` rf-app all-targets и rf-win examples — 0;
journal 2/0/0; fastcopy 59/0/2; rf-win targeted fastdelete 1/0, fileops 6/0/2,
engine_guard 11/0; rf-app targeted status_center 26/0/2, conflict_dialog 14/0,
last_window 2/0, transfer_view 5/0, i18n 4/0; полный rf-app 1352/0/18; полный
rf-win 2522/3/43 (три environmental выше). `git diff --check` чист, новых
зависимостей нет.

Release x64: `cargo build --offline --locked --release -p rf-app --bin
stingerfiles -j 2` (6 м 42 с), SHA-256 `target/release/stingerfiles.exe`:
`79761d5033ac2cd2d7f1effe01e156fc7749bf1f6335a452f746e0d9edfa260a`. Push,
установка и изменение пользовательского профиля не выполнялись.

### SF-027-B — итоговая приёмка и установка, 2026-12-16

Целевая GUI-приёмка итогового EXE (`target/release/stingerfiles.exe`, SHA-256
`79761d5033ac2cd2d7f1effe01e156fc7749bf1f6335a452f746e0d9edfa260a`, 59 564 032 байт)
выполнена на изолированном профиле `%TEMP%\opencode\SF027-B-final-acceptance`
(128×256 KiB синтетических файлов, `SF027_SMOKE=1`, `copy_speed_limit=2`,
`transfer_progress="card"`):
- Copy: 128/128 SHA-256 идентичны, `jobs` пуст, `.rfpart` и лишних файлов нет,
  карточка «Completed» с Open destination/Undo.
- Move + Undo: 128/128 идентичны, источник удалён; Undo вернул 128/128 файлов,
  `target` пуст, `jobs` пуст, `.rfpart` нет.
- Cancel во время копирования (16 файлов, `.jrn2` 5 280 байт): итог 32/128,
  все 32 SHA-256 идентичны, остальные не созданы, источник цел, `.rfpart` 0,
  `jobs` пуст, карточка «Cancelled».
- Kill процесса при 16 скопированных файлах: `.jrn2` 5 280 байт сохранился;
  после перезапуска в том же профиле показан промпт «A copy was cut off»;
  Resume продолжил копирование, итог 128/128 SHA-256 идентичны, источник цел,
  `.rfpart` 0, лишних файлов нет, `jobs` пуст, карточка «Completed» (Undo
  после Resume отсутствует — см. backlog SF-027-C).

Перед установкой: активных операций и журналов в `%APPDATA%\stingerfiles\jobs`
и `%LOCALAPPDATA%\stingerfiles` нет; пользовательский `stingerfiles.exe`
закрыт штатно через сообщение quit в search-pipe, DirectLook завершился сам;
`stinger-monitor.exe` не затронут. Создана внешняя резервная копия SF-027-A и
профилей в `%TEMP%\opencode\SF027-B-install-backup-20261216-013847`
(`Install`, `Roaming/Local-stingerfiles`, `Roaming/Local-rustyfiles`,
`StartMenu`, `SHA256.json`, `PRE_STATE.json`).

Установка `scripts\install-stinger.ps1 -NoBuild` прошла успешно (версия 1.1.3,
предыдущая копия в `backups\20261216-013908-1869566`). После установки:
SHA-256 установленного `stingerfiles.exe` =
`79761d5033ac2cd2d7f1effe01e156fc7749bf1f6335a452f746e0d9edfa260a`;
`directlook.exe`, `rustyfiles_dialog.dll`, `rustyfiles-shellguard.exe`
совпадают с `target\release`; `install-stinger.json` обновлён, `pending-*` нет;
ARP, ярлык и ассоциации (`Folder\shell\open`, `StingerFiles.Archive`) не
изменились. Запуск установленной сборки на пользовательском профиле открыл
окно с восстановленной вкладкой `session_tabs`, DirectLook запустился с
`--background`; `settings.toml` изменился только в `starts` (94→95),
`folder_history.json` — штатное обновление истории, остальные ключевые файлы
профиля (закладки, layouts, start-pins, tags, quicksearch, arrivals,
directlook.toml, desktop-layout) побайтно не изменились; `jobs` пуст, новых
`.jrn2`/`.rfpart` нет. Откат не потребовался.

Backlog SF-027-C: восстановление полноценного Undo после Resume (журнал не
хранит undo-записи для возобновлённых заданий). Технический долг (Low):
ложное «занято» при стороннем читателе без `FILE_SHARE_WRITE`; кэш отсутствующей
папки может пропустить best-effort очистку `.rfpart` при конкурентном
пересоздании папки; Undo не восстанавливает файлы, пропущенные при Resume.
Исходники не изменялись; изменения только в документации, push не выполнялся.

## SF-027-C — полноценный Undo после Resume, 2026-12-16

Базовый коммит `cc7b93a0`. Причина: журналы SF-027-B хранили план и номера
завершённых заданий, но не undo-пары уже выполненной части. После аварийного
завершения Resume возвращал Undo только для новых файлов; скопированные,
перемещённые и переименованные до аварии файлы оставались вне Undo. В старых
`.jrn`/`.jrn2` явных данных об undo-покрытии нет, и восстановление пар по плану
могло бы присвоить пользовательские файлы, уже лежавшие в месте назначения.

Architect (один анализ): формат `.jrn3` (v3) с тем же v2-кодированием путей и
батчами `F`; `U src dst` для корней новых деревьев (одна пара на всё дерево,
включая KeepBoth); в `J` регистр операции (`c`/`r` — своя пара, `C`/`R` — покрыто
парой каталога); v1/v2 читаются без синтеза пар с `UndoLimit::LegacyJournal`;
`Interrupted.undo` — только v3; при слиянии дубликатов `interrupted()`
предпочитает v3; UI показывает ограничение Undo.

Реализация:
- `rf-win/src/fastcopy.rs`: `JournalFormat {V1,V2,V3}` и `Jr.format`;
  `journal_start` пишет `.jrn3`, `U`-пары и `J` с `c/r/C/R`; `load_resume`
  разбирает `U` и выставляет `undo` только для v3; `interrupted()` учитывает
  `.jrn3` и предпочитает v3 при равном `done`; `resume()` для v1/v2 ставит
  `UndoLimit::LegacyJournal`, для v3 собирает доказанные `prior_undo`/`prior_done`
  (Rename без источника — по существующему dst или завершённому replace;
  Copy без источника — по завершённому `F` и dst; не-replace Copy с dst без `F`
  — только если dst обычный файл, не reparse; недоказанный исчезнувший источник
  даёт `UndoLimit::SourceMissing` без присвоения dst); отмена в фазе подготовки
  завершает операцию штатно с сохранением покрытия; `run_jobs_prior` и
  `keep_undo_on_stop` сохраняют пары при отмене/ошибке `create_dir` и при
  частичном сбое.
- `rf-win/src/fileops.rs`: `Tracker.undo_limited`.
- `rf-app/src/status_center.rs`: предупреждение в промпте Resume для журналов
  без Undo; `resume_job` после `fastcopy::resume` забирает результаты и создаёт
  один `UndoOp::Transferred` на всю операцию (для legacy — без Undo), ставит
  `undo_mark`; `on_done` показывает ограничение на карточке результата;
  `set_extras` учитывает `undo_supported`.
- `rf-app/src/undo.rs`: `present_pairs` отбрасывает пары с уже отсутствующим
  dst для Copy и Move.
- `rf-app/src/i18n_en.rs`: три новые строки (английский текст в обоих местах).
- `rf-win/examples/resume_race.rs`: фильтр расширений включает `.jrn3`.

Stinger-Reviewer (два раунда): первый раунд подтвердил Major (отмена Resume
теряла Undo для скопированных до аварии файлов без `F` и U-пар) и Minor
(ошибка/отмена `create_dir` теряла U-пары). Исправлено: `prior_done` для
не-replace Copy, `keep_undo_on_stop` для отмены/ошибки и частичного сбоя,
сохранение U-пар только для реально существующего не-reparse каталога.
Повторный раунд подтвердил закрытие обеих находок; дополнительно закрыт
остаточный путь отмены в фазе подготовки (штатное завершение с сохранением
`prior_undo`/`prior_done`) и сужена проверка dst до обычного файла. Остаточные
риски (Low/Minor, зафиксированы): пользовательский файл/каталог, созданный на
месте dst/U-каталога между аварией и отменой Resume до перекопирования, может
быть присвоен Undo; `present_pairs` не проверяет идентичность файла; Replace
не восстанавливает перезаписанные файлы; Undo Move при уже существующем
источнике; `SourceMissing` с пустыми парами всё равно показывает «Undo is
partial».

Тесты SF-027-C: 15 `sf027c_*` в `fastcopy::tests` + `undo::tests::
present_pairs_drops_destinations_that_are_already_gone`; `fastcopy::tests`
74 passed / 0 failed / 2 ignored, `undo::tests` 6 passed / 0 failed / 1 ignored.
`cargo check --offline --locked -p rf-win --tests --examples -j 2` и
`-p rf-app -j 2` прошли (только предсуществующие warnings), `git diff --check`
чист.

Бенчмарк Release (`sf027b_journal_bench`, 200 000 заданий): журнал
17 400 223 байт (как SF-027-B), запись 157.9 ms, `interrupted()` 14.2 ms,
resume 277.2 ms, copy 2000×4KiB [290.6, 329.6, 353.7] ms (SF-027-B: 156.2 ms,
14.3 ms, 248.6 ms, [247.5, 243.7, 229.7] ms). Размер журнала не изменился;
добавленная проверка undo-покрытия при resume укладывается в шум/единицы-
десятки ms.

Release x64: `cargo build --offline --locked --release -p rf-app --bin
stingerfiles -j 2` (7 м 16 с), SHA-256 `target/release/stingerfiles.exe`:
`87c9caefe62a9fe307d7147cb448291984bf161dc74aad016de219d4e217a38b`
(59 546 112 байт).

### SF-027-C — GUI-приёмка, 2026-12-16

Изолированный профиль `%TEMP%\opencode\SF027-C-acceptance` (тот же EXE,
SHA-256 `87c9caef…a38b`; 128×256 KiB синтетических файлов, `SF027_SMOKE=1`,
`copy_speed_limit=2`, `transfer_progress=card`); пользовательский профиль и
`stinger-monitor.exe` не затрагивались.

- Copy, kill → Resume → Undo: kill при 16 файлах, `.jrn3` 5 283 байт, `.rfpart`
  0; Resume — dst 128/128 SHA-256, src 128, `.rfpart`/лишних файлов/журналов
  нет, `jobs` пуст; Undo — destination удалён/пуст, src 128/128 SHA-256, `jobs`
  пуст.
- Повторный kill во время Resume → Resume → Undo: первый kill при 16 (`.jrn3`
  5 281 байт), Resume убит при dst 32, журнал тот же; второй Resume — 128/128
  SHA-256, src 128, `.rfpart` 0, extra 0, журналов нет, `jobs` пуст; Undo —
  destination удалён, src 128/128 SHA-256.
- Move same-volume (rename): предсоздана пустая `target\source`, чтобы получить
  128 rename-заданий; kill при dst 4 / src 124 (`.jrn3` 5 119 байт); Resume —
  dst 128/128 SHA-256, источник удалён, журналов/`.rfpart` нет, `jobs` пуст;
  Undo — src 128/128 SHA-256, dst пуст (осталась только предсозданная пустая
  папка), `jobs` пуст.
- Move cross-volume C: → D: (уникальная временная папка на D:, удалена после):
  kill при dst 8 / src 128 (`.jrn3` 5 213 байт); Resume — dst 128/128 SHA-256,
  источник удалён, журналов/`.rfpart` нет, `jobs` пуст; Undo — src 128/128
  SHA-256, dst удалён, `jobs` пуст.
- Legacy `.jrn2`: аварийный `.jrn3` (5 283 байт) сконвертирован в `.jrn2`
  (5 268 байт: удалена запись `U`, `J C` заменены на `J c`, CRC пересчитаны);
  в промпте OCR подтвердил предупреждение «This job was saved by an older
  version: Undo will not be available after resuming.»; Resume — 128/128
  SHA-256, src 128, `.rfpart`/extra/журналов нет, `jobs` пуст; карточка —
  «… Undo is unavailable … Completed» (строка обрезана многоточием); попытка
  Undo через command palette состояние не изменила (dst 128, src 128).
- Конфликты при Resume (в `target\source` предсоздан `sample-1.bin` с другим
  SHA-256; вариант выбирался в GUI через OCR-координаты):
  - Replace: kill при 33 файлах (`.jrn3` 5 247 байт); Resume — 128/128 SHA-256,
    перезаписанный `sample-1.bin` совпадает с источником, журналов/`.rfpart`
    нет; Undo — dst файлов 0, исходный файл до Replace не восстановлен
    (известное ограничение), пустая папка осталась, src 128.
  - Skip: kill при 33 файлах (`.jrn3` 5 236 байт); Resume — всего 128 файлов:
    исходный `sample-1.bin` сохранил SHA-256, остальные 127/127 совпадают;
    Undo — остался только `sample-1.bin` с тем же SHA-256, 127 скопированных
    удалены, src 128.
  - KeepBoth: kill при 33 файлах (`.jrn3` 5 274 байт); Resume — 129 файлов:
    исходный `sample-1.bin` цел, `sample-1 (2).bin` совпадает с источником,
    остальные 127/127 совпадают; Undo — остался только исходный
    `sample-1.bin`, `sample-1 (2).bin` и остальные скопированные удалены,
    src 128.
Во всех сценариях после завершения `jobs` пуст, `.jrn3`/`.jrn2`/`.rfpart` и
лишних файлов нет. Не проверялись GUI-сценарии: отмена Resume после аварии
(покрыта unit-тестами), конфликт папок при Resume (покрыт unit-тестами
KeepBoth-папки), shell-остатки и ARM64.

### SF-027-C — установка, 2026-12-16

Перед установкой пользовательский Stinger Files (PID 25320) закрыт штатно через
search-pipe (`\x01quit`), DirectLook (PID 17172) завершился сам;
`stinger-monitor.exe` (PID 8804) не затронут. Создан внешний бэкап в
`%TEMP%\opencode\SF027-C-install-backup-20261216-025234` (`Install`,
`Roaming/Local-stingerfiles`, `Roaming/Local-rustyfiles`, `StartMenu`,
`SHA256.json`, `PRE_STATE.json`). Установка `scripts\install-stinger.ps1
-NoBuild` прошла успешно (версия 1.1.3; предыдущая копия в
`backups\20261216-030040-8609835`). Установленные `stingerfiles.exe`,
`directlook.exe`, `rustyfiles_dialog.dll`, `rustyfiles-shellguard.exe`
совпадают с `target\release` по SHA-256; `install-stinger.json` обновлён,
`pending-*` нет; ARP, ярлык и ассоциации не изменились. После запуска
установленной сборки работают `stingerfiles.exe` (PID 6108) и DirectLook
(PID 26892) из установленного каталога; `jobs` пуст, журналов/`.rfpart` нет.
В `settings.toml` изменились `starts` 95→96, сохранённая вкладка
`session_tabs` (`pars\suma` вместо прежней `копилка` — актуальная сессия
записана при штатном закрытии) и позиция окна; `folder_history.json` обновлён
штатно; `directlook.toml`, `desktop-layout.json`, `arrivals.json`,
`quicksearch*.json`, `tags.json`, `start-pins.json`, `layouts.json`
побайтно не изменились. Откат не потребовался.

Push и публикация не выполнялись.

## SF-027-C.1 — безопасные Resume/Undo по идентичности объектов, 2026-12-16

Hotfix поверх `d3162984` (SF-027-C). Причина: `.jrn3` хранил undo-пары по
путям, а Resume/Undo доверяли самому факту существования пути. Если после
аварии пользователь создал/заменил файл в месте назначения (или пересоздал
каталог), Resume мог присвоить этот объект операции, а Undo — удалить его,
рекурсивно удалить посторонние файлы в восстановленном каталоге или
перезаписать подменённый оригинал при replace/rename. Ограничение
Replace/Undo (перезаписанный оригинал не восстанавливается) не было
зафиксировано явно.

Реализация:
- `rf-win/src/fileid.rs` (новый): `FileId` (серийный номер тома + индекс файла
  NTFS/ReFS с handle), `Strength` (Strong только локальные NTFS/ReFS; сетевые
  пути по написанию, типу диска и UNC-корню тома всегда Weak); `letter_root`,
  `query_volume`, `volume_root`, `unc_root`; strong-ответы кэшируются по
  точке монтирования вместе с serial и сверяются с serial handle, weak не
  кэшируются; `proof_of_path`, `open_verified`, `open_verified_exclusive`,
  `open_exclusive` (DELETE + запрет delete-sharing, проверка личности на
  удерживаемом handle), `create_exclusive`, `open_for_write`, `delete_handle`,
  `rename_handle_keep`, `is_destination_occupied`.
- `rf-win/src/undofs.rs` (новый): Undo только через проверенные handle
  (`remove_verified`, `undo_copy`, `undo_move`, `remove_created`,
  `copy_back_verified` с удержанием проверенного handle на время `CopyFile2` в
  эксклюзивно созданный файл, `move_back_verified`, cross-volume move);
  `remove_tree` сохраняет постороннее содержимое (`ForeignContentKept`) и
  необъяснённые остатки.
- `rf-win/src/fastcopy.rs`: журнал `.jrn4` — идентичности `I` (источник
  rename), `O` (планируемый оригинал replace), `T` (созданные каталоги), `X`
  (файл назначения или `.rfpart`, созданный запуском до записи данных) и `F`
  с идентичностью destination (`index:vol:index:created`); `undo_capable`
  только v4; `interrupted()` сканирует `.jrn4`, дубликаты — по `rank()`. Для
  v4 `X` пишется с немедленным flush сразу после `create_exclusive`, а `F` —
  сразу на каждый завершённый файл (батчирование по 64/потоку осталось для
  v1–v3). Задачи несут `src_id`/`planned_dst_id`/`started_id`; rename/copy/replace проверяют личности
  источника и назначения на закреплённых handle (`open_replace_target`,
  `swap_in` переносит проверенный оригинал в `-old.rfpart`); любой сбой после
  открытия планового оригинала и любая неподтверждённая личность →
  `JobFail::Unverified`, shell не получает задачу; `remove_verified`/
  `remove_part`/`remove_old`/`clean_part` удаляют только по подтверждённой
  личности (по имени — только на weak ФС или для legacy-журналов); `resume`
  присваивает пары только проверенным объектам, продолжает или удаляет
  частичную копию/`.rfpart` только при совпадении её личности с `X`,
  остальные пропускает с `UndoLimit::UnverifiedDestination` и
  считает в `SkippedFiles`; legacy-журналы возобновляются без автоматического
  Undo (`UndoLimit::LegacyJournal`).
- `rf-win/src/fileops.rs`: `UndoItem` с `proof`/`replace`/`kind`, `TreeProof`/
  `TreeEntry` для каталогов, `UndoReport` с исключениями (`Unproven`,
  `IdentityMismatch`, `ForeignContentKept`, `ReplacedOriginal`,
  `DestinationOccupied`, `Unsupported`), `Tracker.undo_limited`.
- `rf-app/src/undo.rs`, `status_center.rs`, `shellless.rs`, `i18n_en.rs`:
  передачи proof через `UndoOp::Transferred`, `redo` не возвращает устаревшие
  идентичности, новые предупреждения Resume/Undo (английский в обоих местах).
- `set_journal_dir` в `cfg(test)` использует thread-local каталог журналов —
  параллельные тесты не блокируют журналы друг друга (флаки `fastcopy::tests`).
- `examples/resume_race.rs` принимает `.jrn4`.

Ограничение (явно): Replace + Undo не восстанавливает перезаписанный оригинал;
Undo удаляет новый объект и сообщает `ReplacedOriginal`; оставшийся
`-old.rfpart` удаляется при resume только по плановой личности (или по имени на
weak ФС).

Ревью `stinger-reviewer`: 4 раунда. Раунд 1 — критические находки по TOCTOU и
присвоению по пути (переписано на handle-проверки); раунд 2 — `copy_back_verified`
и `remove_tree`; раунд 3 — 7 замечаний (маппинг `Io` в `Unverified`, счётчики
`SkippedFiles`, `unc_root`/кэш только Strong, `remove_old` в ветках resume,
`remove_verified` при `None`, handle в `copy_back_verified`, `remove_tree`
145/foreign), все внесены; раунд 4 — 2 Low (ветка `None` в `remove_created`
теперь удаляет только на weak ФС; rename с `src_id == None` на strong ФС при
полученной идентичности → `Unverified`), внесены. Остаточные Low-риски:
кэшируются только strong-ответы; legacy-журнал считает любой shell-сбой
`unverified` в сообщении (данные целы); fresh replace без плановой личности
считается неподтверждённым; шар, смонтированный в локальную папку,
определяется через UNC-корень `GetVolumePathNameW` (на реальном шаре не
проверялось); `finish_with_shell` при одновременном отказе shell/`bad`
возвращает `PartlyDone` без счётчика `unverified`.

Delta по находке `stinger-tester` (систематическая регрессия): `F`-записи
батчились по 64 или по завершению потока, поэтому при kill после 16 из 128
файлов `F` не было вовсе — Resume считал 16 файлов неподтверждёнными
(`SkippedFiles`), журнал оставался навсегда, Undo был частичным; частичный
файл/`.rfpart` после kill тоже пропускался навсегда. Исправлено: запись `X`
сразу после `create_exclusive` (с flush), `F` сразу на каждый файл для v4,
продолжение/удаление частичной копии и `.rfpart` только при совпадении
личности с `X` (`clean_part`, ветки подготовки resume, проверка
`started_id` в `copy_or_resume`), тесты
`sf027c1_worker_records_finished_identity_before_the_run_ends`,
`sf027c1_resume_finishes_its_own_partial_copy`,
`sf027c1_resume_leaves_a_partial_copy_with_another_identity`,
`sf027c1_resume_handles_a_replace_temporary_by_identity`; обновлён
`resume_after_a_crash`.

Ревью раунда 5 (по delta): 1 High, 2 Medium, 4 Low — все внесены.
High: `remove_old` удалял вытесненный оригинал в ветках, где замена не
подтверждена (чужой dst; пропавший источник при крэше между swap) — теперь
оригинал удаляется только после доказанной замены, в ветках пропуска/пропажи
источника `old`/`tmp` не трогаются, задача считается пропущенной с
`UnverifiedDestination` и журнал сохраняется. Medium: (1) `clean_part` в
ветке `!src_there` удалял свой `tmp`, после чего устаревший `tmp_there` давал
ложный пропуск — очистка перенесена, `tmp_there` пересчитывается по факту;
(2) weak ФС (FAT/exFAT/SMB) блокировала все завершённые/частичные файлы и
rename в v4-resume — добавлен прежний path/name-fallback при
`strength == Weak` (для strong ФС F без id по-прежнему не подтверждение,
тест `sf027c1_resume_weak_fs_or_missing_id_excludes_undo` сохранён), в
`clean_part` возвращён weak-fallback, weak resume выставляет
`UnverifiedDestination`. Low: отмена replace-копии удаляет `tmp` через
`remove_verified(&tmp, id)` (не по пути); отмена resume большой replace-копии
удаляет свой `tmp` по id до возврата ошибки (журнал не остаётся с сиротой);
флейки теста `sf027c1_worker_records_finished_identity_before_the_run_ends`
устранены детерминированным тест-хуком после записи `F`; добавлены тесты
`sf027c1_resume_keeps_displaced_original_when_destination_is_foreign`,
`sf027c1_resume_keeps_original_and_temporary_when_source_vanished`,
`sf027c1_continue_partial_copy_checks_identity`,
`sf027c1_resume_continues_a_big_partial_copy` (ветка `j.resume`). Новые
остаточные риски зафиксированы в CUSTOMIZATIONS.md: потеря питания/сбой ОС
(flush без sync на каждую запись, sync ≤ раз в 250 мс), микроокно между
`create_exclusive` и `X` при повторном крэше, legacy `.jrn3` replace с
большим `.rfpart`, path-fallback на weak ФС. Тесты после раунда 5:
`fastcopy::tests` 103 passed / 0 failed / 2 ignored (×3 прогона),
`fileid::tests` 10/0/0, `undofs::tests` 12/0/0; бенч: plan 151.5–151.7 ms,
`interrupted()` 13.8–13.9 ms, resume 260.1–262.1 ms, copy 360.4–467.3 ms.

Ревью раунда 6 (подтвердило закрытие 7 пунктов раунда 5; 3 новые находки —
внесены). Medium: (1) `Op::Rename` при `!src_there && !dst_there && replace`
и существующем `-old.rfpart` молча терял вытесненный оригинал и закрывал
журнал — теперь `UnverifiedDestination` + `skipped_files`/`skipped_srcs`,
журнал сохраняется (тест `sf027c1_resume_keeps_original_when_rename_source_vanished`);
(2) отмена resume replace-задачи, оригинал которой уже вынесен в `old`, а
`dst` отсутствует, удаляла `tmp` и закрывала журнал — добавлены
`old_displaced`/`stranded_old`: отмена во время подготовки (`resume`), во
время создания папок и после воркеров (`run_jobs_prior`) засчитывает такую
задачу как оставленную (`SkippedFiles`, `UnverifiedDestination`, журнал
остаётся), а отмена копии/после копирования не удаляет `tmp` при вынесенном
оригинале (`copy_or_resume`, `run_job_inner`); тесты
`sf027c1_cancel_resume_keeps_displaced_original` (тест-хук `AFTER_PREP`),
`sf027c1_cancel_during_resume_keeps_displaced_original`,
`sf027c1_cancel_partial_replace_keeps_temporary_when_original_displaced`.
Low: (3) legacy v1–v3 replace: `planned_ids` пуст, `remove_old(..., None)` на
strong ФС не удаляет `-old.rfpart` по имени — осознанный отказ (данные не
теряются, скрытая копия остаётся; legacy-журнал и так без автоматического
Undo), зафиксировано в CUSTOMIZATIONS.md. Дополнительно `fileid::strength`
возвращает `Option<Strength>`, добавлен `is_weak` (только подтверждённый
Weak): транзиентный отказ опроса тома больше не включает name-based fallback
на strong ФС. Тесты после раунда 6: `fastcopy::tests` 107 passed / 0 failed /
2 ignored (×3 прогона), `fileid::tests` 10/0/0, `undofs::tests` 12/0/0;
`cargo check --offline --locked -p rf-win --tests --examples -j 2` и
`-p rf-app --tests -j 2` прошли, `git diff --check` чист; бенч (2 прогона):
plan 153.6–155.4 ms, `interrupted()` 13.9 ms, resume 257.0–258.1 ms,
copy 367.1–403.6 ms.

Ревью раунда 7 (по правкам раунда 6): подтвердило закрытие всех 3 находок
раунда 6; 6 Low/наблюдений — внесены. (1) Гонка «ошибка задачи → отмена»
давала двойной счёт `unverified`/`skipped` — добавлен список уже учтённых
индексов (`counted`), финальный скан его исключает. (2) `old_displaced`
больше не требует отсутствия `dst`: вынесенный оригинал в `-old.rfpart`
распознаётся и при занятом чужом `dst` (отмена/сбой не закрывают журнал).
(3) `discard()` не восстанавливает оригинал из `-old.rfpart` — зафиксировано
как явный Limit в CUSTOMIZATIONS.md (данные не теряются). (4) Добавлены тесты
ветки отмены до создания папок (`sf027c1_cancel_before_resume_folders_keeps_displaced_original`),
legacy `.jrn3` для исчезнувшего источника rename
(`sf027c1_legacy_resume_keeps_original_when_rename_source_vanished`) и
повторной отмены (2 раунда в `sf027c1_cancel_resume_keeps_displaced_original`);
свежая ветка `copy_or_resume` при отмене с вынесенным оригиналом проверена в
`sf027c1_cancel_partial_replace_keeps_temporary_when_original_displaced`.
(5) В ранних выходах `run_jobs_prior` (отмена/ошибка создания папок) теперь
пишутся `T`-записи созданных папок (`jr.dirs_batch`). (6) Та же защита
`old_displaced` применена в не-resume ветке `copy_or_resume`. Тесты после
раунда 7: `fastcopy::tests` 109 passed / 0 failed / 2 ignored (×3 прогона),
`fileid::tests` 10/0/0, `undofs::tests` 12/0/0; `cargo check` rf-win/rf-app
чисто, `git diff --check` чист; бенч (2 прогона): plan 156.0–168.3 ms,
`interrupted()` 13.8–14.9 ms, resume 257.6–261.9 ms, copy 356.9–397.7 ms.

Ревью раунда 8 (по дельте раунда 7): подтвердило корректность всех правок
(двойной счёт, расширенный `old_displaced`, не-resume ветка, ранние `dirs_batch`,
тесты); новых дефектов High/Medium нет. Добавлен тест
`sf027c1_cancel_resume_keeps_displaced_original_when_destination_is_foreign`
(вынесенный оригинал при занятом чужом `dst`), в остаточные риски
CUSTOMIZATIONS.md внесено теоретическое совпадение pid-тега без журнала. Тесты
после раунда 8: `fastcopy::tests` 110 passed / 0 failed / 2 ignored, `fileid`
10/0/0, `undofs` 12/0/0.

Финальная приёмка (2026-12-16): Release x64 `stingerfiles.exe` (59 540 480 байт,
SHA-256 `9115C9B086BBDC5ACAE83EF173CF1678008463DA64E4C5A21C4305ACA8A362D1`,
сборка 376.6 с) прошёл целевые тесты и изолированную GUI-приёмку на свежих
профилях (en, лимит 2 МБ/с): 1) Copy 128 файлов → kill → Resume 128/128
SHA-256 → Undo удалил всё, jobs/журнал пусты; 2) подмена destination после kill
— посторонний файл не тронут, пропуск с предупреждением «Undo is partial…»;
3) Replace на Resume — новый заменяет старый, Undo удаляет новый и сообщает
«replaced originals are not restored»; 4a/b) legacy `.jrn3`/`.jrn2` —
предупреждение, Resume 128/128 без автоматического Undo; 5) Cancel во время
Resume — процесс жив, источник цел, чужие файлы не тронуты; 6) обычный Replace
на NTFS + Undo — удалён новый, оригинал не восстановлен. Дефектов не выявлено;
окно буфера журнала (`BufWriter`: при kill у только что скопированного файла
может не быть `F`) безопасно обрабатывается Resume (перепроверка/перекопирование).

Измерения и тесты — в BENCHMARKS.md.

## SF-027-D+E — масштабируемость, память и отзывчивость операций (2026-12-16)

Цель: объединённый этап D (масштабируемость/RAM) + E (отзывчивость UI)
поверх `c7345a2e` (SF-027-C.1), без изменения безопасности Resume/Undo,
формата `.jrn*`, `FileId`, `UndoLimit` и `SkippedFiles`. Отдельного документа
с текстом SF-027-D/E в репозитории и `%TEMP%\opencode` нет; состав этапа
выведен из фактического кода и приоритетов пользователя.

Риск: HIGH (планирование/прогресс/сбор undo-записей и resume-подготовка на
больших наборах; UI-поток). Правки минимальные, семантика и порядок записей
журнала сохранены; независимое ревью и тесты выполнены.

Изменения:
- `fastcopy::collect_undo`: корни undo индексируются один раз
  (`HashMap<&Path, Vec<usize>>`), каждая запись обходит только своих предков;
  порядок вывода и правила доказательств прежние (prior_undo, корни в порядке
  `undo_dirs`: proven — дерево с записями `dir_ids`/завершённых job по индексу/
  `prior_done_ids`, unproven — только proven-файлы plain; затем tail job с
  `j.undo` по индексу с `replace`). При `roots_len == 0` проход по `dir_ids`
  пропускается (ревью, раунд 1). `done` сортируется по индексу после воркеров
  (`debug_assert!` в `collect_undo`), слияние вместо `HashMap` индексов.
- `run_jobs_prior`: воркеры копят `local_done` и доливают в `done` один раз;
  `counted` — `DoneSet` (bitset), пост-отменный stranded-скан через `DoneSet`
  для `done` (без двойного счёта, линейно).
- `Run::add`: `last_report`-мьютекс заменён на `report_epoch` +
  `last_report_ms: AtomicU64` (compare-exchange, порог 50 мс сохранён,
  первый отчёт по-прежнему сразу при эпохе −1 с).
- `finish_with_shell`: группировка `by_dir` через `HashMap<PathBuf, usize>`.
- `load_resume`/`resume`: заимствование последнего корня вместо клона на
  каждую `N`/`U`/`J`-запись; карты подготовки (`ids`, `src_ids`,
  `planned_ids`, `created_ids`, `finished`) освобождаются до `skipped` и
  запуска job.
- `rf-app::undo::undo_transferred`: пустой исходный список возвращается сразу;
  `present_items` (stat назначений) выполняется в фоновом воркере, а не на
  UI-потоке. Low-компромисс (ревью, раунд 1): если после фильтрации список
  пуст, статусная запись создаётся и сразу завершается без удалений; отмена
  проверяется после фильтрации.
- Добавлен ignored-бенчмарк `sf027de_scale_bench` (синтетика в памяти, один
  временный журнал на размер, без тысяч физических файлов) и тесты
  `sf027de_collect_undo_nested_roots_keep_order`,
  `sf027de_collect_undo_unproven_root_keeps_only_proven_files`.

Замеры Release (подробно — в BENCHMARKS.md), до → после:
- n=10 000: `collect_undo` 225.0 → 13.5 мс (+0.8 → +0.9 МБ), `Run::add`
  1.1 → 0.3 мс, `resume` 65.1 → 71.1 мс (+8.8 → +8.0 МБ).
- n=100 000: `collect_undo` 35 849.7 → 126.4 мс (+15.4 → +11.3 МБ),
  `Run::add` 13.8 → 2.5 мс, запись журнала 113.6 → 80.9 мс, `resume`
  210.2 → 159.8 мс (+73.1 → +73.6 МБ); `order_until` 48.4 → 48.1 мс,
  `interrupted()` 7.5 → 6.9 мс; размер журнала не изменился.
- Длительность этапа: baseline-прогон 146.9 с (включая сборку 109 с),
  прогон после правок 155.1 с (включая сборку 2 м 34 с; сам бенчмарк 0.75 с).

Ревью (раунд 1): High/Medium нет; 2 Low — (1) no-op Undo создаёт короткую
статусную запись и может показать уведомление при >10 с фильтрации
(задокументировано как принятый компромисс в CUSTOMIZATIONS.md), (2) обход
`dir_ids` при пустых `undo_dirs` — исправлено (`if roots_len > 0`).

Независимое тестирование (stinger-tester, финальное дерево): все команды
exit 0; `fastcopy::tests` 112/0/3, `fileid` 10/0/0, `undofs` 12/0/0,
`journal` 2/0/0, `fileops` 6/0/2, `undo` 7/0/1, `status_center` 26/0/2;
Release-бенчмарк (сборка тест-бинаря 3 м 02 с, тело 0.83 с): n=10k
collect_undo=11.7 мс (+0.6 МБ), n=100k collect_undo=120.5 мс (+11.0 МБ),
order=62.5 мс, run_add=3.6 мс, write=89.2 мс, interrupted=7.1 мс,
resume=185.3 мс (+74.4 МБ), `ok=true left=false`; размеры журнала
байт-в-байт совпадают с baseline; Cargo.toml/Cargo.lock не менялись,
`git diff --check` чист.

Ограничения: `order_until` по-прежнему делает `retain_mut` на папку (48 мс на
100k); `load_resume` держит 4 карты идентичностей на этапе подготовки (пик
памяти ~+73 МБ на 100k; сброс карт освобождает их только до копирования);
`redo` для `Transferred` вызывает `transfer_ex` на папку; `Ev::Ask` в
`status_center.rs` и мьютекс `clock` в `Run::add` при лимите скорости не
менялись; отмена внутри цикла `present_items` не проверяется.

Push/установка/`stinger-monitor.exe` не затрагивались.

Release (2026-12-16): `cargo build --offline --locked --release -p rf-app --bin stingerfiles
-j 2` — exit 0, 412.5 с; `target\release\stingerfiles.exe` 59 674 112 байт, SHA-256
`6A7A71B07D658DDDEFA17E6AF5293929C70C429EDFCF557C6EAF7FCAE087E10B`. Локальный коммит,
без push, установки и изменений `stinger-monitor.exe`.

## SF-027-D+E — приёмка и установка (2026-12-16)

Приёмка Release-сборки `2b9c509f` (`stingerfiles.exe` SHA-256
`6A7A71B07D658DDDEFA17E6AF5293929C70C429EDFCF557C6EAF7FCAE087E10B`, 59 674 112 байт)
выполнена на изолированных синтетических профилях (`SFDE-*` в
`%TEMP%\opencode\SF027-DE-acceptance`, `RUSTYFILES_MULTI_INSTANCE=1`,
`RUSTYFILES_NO_INDEX=1`, отдельные профиль и `scratch`, язык `en`, лимит копии 2,
карточка прогресса, `fast_file_ops = true`).

- Copy → kill на 96 из 128 файлов → Resume → Undo (`SFDE-13089-4958`, `s1_phase1.log`,
  `s1_phase2.log`): после kill `.jrn4` 16 240 B, `.rfpart` нет; после перезапуска показан
  промпт Resume; Resume 128/128 SHA-256 идентичны, `.rfpart`/лишних файлов/журналов/jobs нет;
  Undo за 1.52 с: назначение удалено, источник 128/128 SHA-256 идентичен исходному.
  Status Center во время копии показывал «Copying: … 3.47 MB/s».
- Move + Undo (`SFDE-13618-9495`, `move.log`): перенесено 128/128 идентичных, источник удалён,
  журналов/jobs/`.rfpart` нет; Undo: 128/128 восстановлены в источнике, назначение удалено.
- Cancel (`SFDE-13684-27855`, `cancel.log`): отмена на 32 файлах (кнопка Cancel не распознана
  OCR, клик по координатам 1597,1016), карточка «Copying: … Cancelled», 32 скопированных
  идентичны источнику, источник 128 цел, `.rfpart`/лишних файлов/журналов/jobs нет, приложение
  живо.
- Отзывчивость GUI (`WM_NULL` + `SendMessageTimeoutW`, мс, avg/p95/max): Copy n=144 missed=0
  0.53/0.81/1.29; Resume n=147 0.19/0.96/2.79; Undo после Resume n=74 0.17/0.61/2.76; Move
  n=50 0.06/0.10/0.21; Undo после Move avg 0.07 max 0.23; после Cancel n=50 avg 0.07 max 0.33.
- Бенчмарк 1 млн записей (Release, `SF027DE_SIZES=1000000`, `--ignored --nocapture`, лог
  `%TEMP%\opencode\sf027de-1m.log`, тело 6.6 с): `order=492.4 ms`, `collect_undo=1288.6 ms`
  (+114.5 MB), `roots=10000 items=10000`, `run_add_4threads=17.3 ms`, `journal=65000225 B
  write=813.1 ms interrupted=72.4 ms resume=1149.2 ms` (+687.8 MB), `ok=true left=false`.

Ограничения приёмки: кнопка Cancel на карточке копии не распознавалась OCR (клик по
координатам); отмена внутри цикла `present_items` не проверялась; ARM64 не проверялся.

Установка: активных операций пользователя не было; пользовательский Stinger Files
(PID 14028) закрыт штатно через `\x01quit` в search-pipe, DirectLook (PID 9420) завершился
сам; `stinger-monitor.exe` (PID 8408) не затронут. Внешний бэкап до установки:
`%TEMP%\opencode\SF027-DE-install-backup-20261216-180859` (`Install`,
`Roaming\rustyfiles`, `Local\rustyfiles-config`, `StartMenu`, `SHA256.json`,
`PRE_STATE.json`; 32 файла, 219.1 MB, `bad: 0`). Установка
`powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\scripts\install-stinger.ps1
-NoBuild` — exit 0 за 21 с; предыдущая копия (SF-027-C.1 `9115C9B0…`) в
`backups\20261216-181020-8453820` (`SHA256.json` есть). После установки: установленные
`stingerfiles.exe`, `directlook.exe`, `rustyfiles_dialog.dll`, `rustyfiles-shellguard.exe`
совпадают с `target\release` по SHA-256; `install-stinger.json` обновлён (`6A7A71B0…`,
`installed` 2026-12-16T18:10:23), `pending-*` нет; ARP (`Stinger.Files` 1.1.3) и ярлык
Start Menu не изменились. Запуск установленной сборки: `stingerfiles.exe` (PID 8624, окно
«Mega Stinger - Stinger Files», Responding) и DirectLook (PID 3540, `--background`);
SHA-256 профильных файлов совпали с `PRE_STATE.json` (изменений нет), новых `.jrn*`/`.rfpart`
нет, в `jobs` только старый `3192-1796577135698-0.jrn-new`. Откат:
`scripts\install-stinger.ps1 -Rollback` (слот `20261216-181020-8453820`). Push не выполнялся.

## SF-028 — контекстное меню для больших выделений и диалог распаковки (2026-12-16)

Цель: устранить пропажу WinRAR из контекстного меню при выделении большого числа архивов
(до 7000), дать собственный Fluent-диалог массовой распаковки (назначение, параметры,
«каждый архив в свою папку»), убрать дублирующий пункт «Открыть» и не блокировать UI.
Риск: HIGH (UI + контекстное меню + распаковка архивов).

Причина (измерено временным probe `rf-win`, удалён): shell строит меню для 7000 архивов
≈14–15 с (`QueryContextMenu` ≈2 мс на элемент), WinRAR в нём есть (`label="WinRAR"`,
пустой verb, 9 children). `SHELL_WAIT = 6 с` в `ctx_menu.rs` сдавался раньше, ответ
становился `Pending::Failed`, и закреплённые строки WinRAR исчезали; `SHELL_JOB_LIMIT = 5 с`
в `rf-win/src/sta.rs` помечал поток зависшим, пока меню ещё строилось.

Изменения:
- SF-028-A: `rf-win/src/sta.rs` — у каждого `Job` свой `limit`, `Running { count, started,
  limit }`, `hung(now)` по лимиту работающего задания, новый `run_for(limit, f)`;
  `run_session`/`run_drag`/`run_preview` сохраняют `SHELL_JOB_LIMIT`. `rf-app/src/ctx_menu.rs`
  — `shell_wait_for(n) = SHELL_WAIT + min(4 мс * n, 39 с)` (7000 → 34 с, потолок 45 с),
  `start_menu_job` использует `run_for(shell_wait_for(count)*2 + 5 с)`, `show_context_menu`
  ждёт `rx`/`rx_later` с `shell_wait_for(items.len().max(1))`, при таймауте не пишет пустые
  pinned-метаданные, `prepare_menu_for` пропускает выделения > `PREPARE_MAX_ITEMS = 256`.
  Тесты: `sta::tests::a_long_expected_job_keeps_its_thread`,
  `a_menu_command_stays_on_its_building_thread_after_a_replacement` (лимит 50 мс),
  `ctx_menu::extract_tests::a_large_selection_gets_a_longer_shell_wait`.
- SF-028-B: `ctx_menu.rs` — последний пункт `extract_menu` теперь `Çıkar…` / "Extract…" и
  открывает `extract_dialog`: поле назначения (предзаполнено папкой первого архива), Browse
  (`#dlg-browse`), выбор режима (`Own folder` по умолчанию → `ExtractTo::NamedInto`,
  `Directly` → `Into`, `Smart` → `SmartInto`), чекбокс «Open the folder after extracting»
  (по умолчанию из настроек), сообщение «Existing files are kept», кнопки Extract/Cancel;
  `extract_dest` проверяет пустое значение, относительный путь и запрещённые символы, а также
  файл вместо папки. `prompt.rs` — `Browse`, `show_extract`, `DialogView::browse` (пикер
  папки на STA-потоке через oneshot). `status_center.rs` — `ExtractTo::NamedInto`,
  `extract_to_with(..., open_after)`, `ask_then_extract` сохраняет последовательный опрос
  паролей в главном окне, `NamedInto` считает `rf_archive::named_dir` на воркере и открывает
  папку только при успехе и `open_after`; старый `extract_pick` удалён. Безопасность
  сохранена: `sanitize`, `extraction_target`, проверка linked dirs (SF-024-C), пароли,
  `max_bytes`, `create_new`+`unique_path`, отмена (`Cancelled` → `Ok(false)`).
  `ops.rs` — классическое меню (`MENU_EXTRACT_PICK`) открывает тот же диалог, обработчик
  переведён на `spawn_in`/`update_in`. `i18n_en.rs` — 8 новых ключей.
- SF-028-C: `settings.rs` — `MenuPrefs::default().open = false` (переключатель в Settings
  сохранён), тест `menu_prefs_defaults`.

Ревью (stinger-reviewer, read-only по 7 файлам): блокирующих и major-замечаний нет; minor —
(1) длинный `run_for` (до ~73 с для 7000) держит STA-поток и ставит последующие `sta::call`
в очередь (принятое ограничение, задокументировано в CUSTOMIZATIONS.md), (2) заголовок
задачи `NamedInto` показывает выбранную папку, а не итоговую подпапку (косметика),
(3) одинаковые имена архивов в одном каталоге могут сойтись в одной `named_dir` (файлы
защищены `unique_path`/`create_new`, унаследовано от `Named`), (4) тест переименован в
`menu_prefs_defaults`, (5) `extract_dest` принимает UNC без share и `..` (крайние случаи).
Вердикт: коммит безопасен.

Тесты (offline, locked): `cargo test -p rf-app -p rf-win -p rf-core -p rf-archive -j 2`
(лог `%TEMP%\opencode\SF028-tests.log`): rf-app 1357 passed / 0 failed / 18 ignored;
rf-archive 99 passed / 3 ignored; rf-core 481 passed; rf-win 2598 passed / 3 failed /
44 ignored — три известных environmental-падения (`default_fm::tests::
enable_disable_in_scratch_key`, `dock::island::tests::a_popup_made_from_a_framed_window_has_no
_frame_left`, `look::pdf::tests::renders_a_page`, зафиксированы как падающие и на чистом
`main`); после переименования теста `cargo test -p rf-app menu_prefs` — 2 passed.
`git diff --check` чист; Cargo.toml/Cargo.lock/locales не менялись.

Release (2026-12-16): `cargo build --offline --locked --release -p rf-app --bin stingerfiles
-j 2` — exit 0, 451 с (7 м 31 с); `target\release\stingerfiles.exe` 60 250 624 байт,
SHA-256 `125A7CC60038CB299643C55C2ADA2CBCBCE8BFEBC22D5C79884491A0EE0F0747`.

Приёмка на изолированных синтетических профилях (`%TEMP%\opencode\SF028-acceptance`,
`SF028-*`, язык `en`, `RUSTYFILES_MULTI_INSTANCE=1`, `RUSTYFILES_NO_INDEX=1`,
логи `extract.log`, `menu7000.log`):
- Диалог распаковки из собственного Fluent-меню (3 zip; в меню есть WinRAR, Text Utils Pack,
  Open with Sublime Text; отдельной строки `Open` нет): диалог содержит `Extract archive`,
  `3 items`, `Existing files are kept`, `Extraction mode` (`Own folder`/`Directly`/`Smart`),
  `Browse`, `Open the folder after extracting`, `Extract`, `Cancel`. Валидация: пусто →
  «Specify the destination»; `relative\folder` → «The destination folder must be a full path,
  e.g. D:\Pictures»; путь к файлу → «The destination is not a folder: a file has the same
  name». Распаковка в выбранный `target`: созданы `one (2)\alpha.txt` = `one`,
  `two\beta.txt` = `two`, `three\sub\gamma.txt` = `three`; заранее созданный
  `one\alpha.txt` = `keep` не тронут. UI latency во время распаковки: n=49, missed=0,
  avg 0.19 мс, p95 0.61 мс, max 1.16 мс.
- Контекстное меню на 7000 выделенных zip (`big`): меню открылось за 0.417 с (свои строки
  сразу), WinRAR появился через 18.75 с (в пределах `shell_wait_for(7000)=34 с`), отдельной
  строки `Open` нет; отзывчивость UI за ожидание: 21 блок замера, missed=0, hung=false,
  avg 0.09 мс, max 4.67 мс; простой UI до меню: avg 0.08 мс, max 0.27 мс.

Ограничения приёмки: проверялись Fluent-меню и собственный диалог; классическое меню
(Shift/настройка) с `extract_dialog` проверено только кодом/ревью; ARM64 и установка не
проверялись. Push не выполнялся; `stinger-monitor.exe` и установленный пользовательский
экземпляр не затрагивались.

## SF-028-D — русский диалог распаковки, классическое меню и контролируемая установка (2026-12-17)

Причина: список исходных текстов локалей отставал с SF-025-B, 8 строк SF-028 (диалог
распаковки и строка меню) отсутствовали в `_source.json` и `ru-RU.json`, поэтому в русском
интерфейсе показывались по-английски. Исправление: `scripts/i18n_source.py` (2647 → 2667
ключей, 20 новых текстов, 0 gone/reworded/rekeyed), `scripts/i18n_merge.py ru-RU ru_part.json`
(20 переводов принято, 0 отклонено, 0 предупреждений, 0 недостающих), `i18n_check.py ru-RU` ok,
`i18n_source.py --check` чист (46 локалей без новых текстов). Локальный коммит `7ac8890b`
(«Russian texts for the new extract dialog»): `_source.json`, `ru-RU.json`, `CUSTOMIZATIONS.md`
(SF-028-D), `CHANGELOG_STINGER.md`. Release пересобран один раз после смены локалей:
`cargo build --offline --locked --release -p rf-app --bin stingerfiles -j 2` — exit 0 за
6 м 10 с (лог `%TEMP%\opencode\SF028-rebuild.log`), `target\release\stingerfiles.exe`
60 254 720 байт, SHA-256 `4B798F368D8FF4BF8C632DF1FEB1474AC24421C586BE9C39BA8BF74BEAC7E5D9`;
`rustyfiles_dialog.dll` `839A63A630A97FFD072EEBB5DEA74365F5FCCF8C0A7134E0949B5148F2928D3F`
(1.1.3); `directlook.exe` `CDB92841…` и `rustyfiles-shellguard.exe` `CF90852E…` без изменений.

Приёмка в GUI на изолированных профилях (`%TEMP%\opencode\SF028-acceptance`, установленный
бинарь; логи `ru_before.log`, `ru_after.log`, `classic_before.log`, `classic_after.log`,
`profile.log`):
- Русский диалог (`language = "ru-RU"`): до фикса 8 строк SF-028 падали на английский
  («Extract archive», «Extraction mode», «Own folder», «Directly», «Smart», «Existing files
  are kept», полный путь, «Extract…»); после фикса — «Извлечь архив», «3 элементов •
  Существующие файлы сохраняются», «Режим извлечения», «В свою папку», «Напрямую», «Умно»,
  «Обзор», «Открыть папку после извлечения», «Извлечь», «Отмена»; ошибки — «Укажите место
  назначения», «Папка назначения должна быть полным путём, например D:\Pictures», «Место
  назначения не является папкой: файл с таким именем уже существует»; распаковка в `target`
  создала `one\alpha.txt`, `two\beta.txt`, `three\sub\gamma.txt`; подменю Fluent — «Извлечь
  сюда», «Умное извлечение», «Извлечь каждый в отдельную папку», «Извлечь…».
- Классическое нативное меню (`#32768`, `always_classic = true`, `ru-RU`): открывается; на 3
  zip — «Извлечь сюда», «Умное извлечение», «Извлечь каждый в отдельную папку», «Извлечь в…»
  (далее системные/сторонние строки); на 1 zip — «Извлечь в папку: one\»; клик по «Извлечь в…»
  открывает русский `extract_dialog`, Escape закрывает без падения.
- Копия рабочего профиля (установленный бинарь, `multi-instance`, `directlook_enabled=false`,
  `run_in_background=false`; `language = "system"`, `[menu] open = false`,
  `always_classic = false`, WinRAR/Text Utils Pack/Sublime закреплены): Fluent-меню показывает
  «Извлечь», «Открыть с помощью», «Копировать путь», «Сжать», «Метки», «Массовое
  переименование...», Text Utils Pack, «Open with Sublime Text», WinRAR, «Показать больше
  вариантов»; отдельной строки «Открыть» нет.

Установка (2026-12-17): внешний pre-install бэкап
`%TEMP%\opencode\SF028-install-backup-20261217-001505` (22 файла, `SHA256.json`,
`PRE_STATE.json`); пользовательский экземпляр закрыт штатно (`\x01quit` в search-pipe),
остался только `stinger-monitor.exe` PID 8408; `install-stinger.ps1 -NoBuild` — exit 0, слот
отката `backups\20261217-001516-3054880` (все 8 хэшей проверены; прежние `stingerfiles.exe`
`6A7A71B0…` и `rustyfiles_dialog.dll` `2D19C0F5…`); установленные 4/4 файла совпадают с
`target\release`; `install-stinger.json` installed `2026-12-17T00:15:18+07:00`, `pending-*`
нет; ARP `Stinger.Files` 1.1.3 и ярлык Start Menu проверены. Рабочий профиль
`%APPDATA%\stingerfiles` не сбрасывался: точечно `open = true` → `open = false` в `[menu]`;
после автозапуска приложения на новом бинаре изменились только `starts` (100 → 101),
`session_tabs` и `session_panes = []`.

Ограничения: ярлык рабочего стола не проверялся; ARM64 не собирался; запущенный экземпляр
пользователя (PID 18860, `directlook.exe` PID 3168) не закрывался и не перезапускался; push
не выполнялся.

## SF-029-A — одноимённые Replace сохраняют оба файла, папка в себя отклоняется (2026-12-17)

**Цель.** Перенести в форк две правки upstream — `7e78492e` (issue 2190) и `0fb4c22c`
(issue 3283) — не ломая гарантий SF-024–SF-028 (Resume, журнал, отмена, Undo по
идентичности объектов, строгий `sanitize`). Upstream `9989c14e` не переносился.

**Риск/ревизия.** Medium-High, затрагивается планирование конфликтов и отказ до записи;
база upstream v1.1.3, HEAD `d3e47182`, ветка `stinger/main`. Всё локально: без push,
установки, rebase, правок upstream-обновлятора и `rf-archive`.

**Причина 1 (2190).** `fastcopy` планирует конфликт на каждый источник, поэтому
`a\rapor.txt` и `b\rapor.txt` поверх существующего `hedef\rapor.txt` давали два конфликта
с одним и тем же `dst`. Два ответа «Replace» планировали две записи в один путь: вторая
затирала первую, а Move затем удалял оба источника — оставался один файл, без
предупреждения.

**Исправление 1.** `crates/rf-win/src/fastcopy.rs`, `Plan::resolve`: после
`c.effective(r)` ответ `Replace`, чей `dst` уже в `self.taken`, превращается в `KeepBoth`,
а ветка `Replace` вставляет `key(&job.dst)` в `taken`. Первый Replace по-прежнему занимает
существующее имя, второй источник сохраняется рядом как `rapor (2).txt` (именование
KeepBoth из SF-027-B/C). KeepNewer/KeepOlder, сводящиеся к Replace, участвуют; слияние
папок наследует ту же защиту; журнал и undo-пары пишутся после `resolve`, то есть уже с
итоговыми путями; сама бронь `taken` не сохраняется в журнал (Resume проигрывает явные
пути).

**Причина 2 (3283).** Единственной защитой был `Plan::top` с `inside(dest_dir, src)` —
сравнение уже записанных имён. Путь с `..`, junction/`subst`/mapped drive, ведущий обратно
в источник, или 8.3-имя проходили дальше, и копирование обходило только что записанное
(бесконечный цикл вложенных папок). Кроме того, Move в интерфейсе вызывал
`prepare_move_replay(&dest)` раньше движков и мог создать папку назначения до отказа.

**Исправление 2.** `crates/rf-win/src/fileops.rs`: `IntoOwnFolder { folder }` (Display +
Error), `plain_key` (разделители, `\\?\`/`\\?\UNC\`, хвостовой `\`, регистр),
`name_inside` (префикс обязан кончаться на `\`: `C:\ab` не внутри `C:\a`), `resolved`
(самый длинный существующий предок через `fs::canonicalize`, остаток дописывается; снимает
`..`, junction, `subst`, mapped share, 8.3), `real_dir` (настоящая папка без reparse,
разрешённая) и `refuse_into_own_folder(sources, dest_dir)` — сначала по имени, затем по
реальному пути; реальный путь назначения вычисляется один раз на всё выделение
(`canonicalize` на сетевой шаре — это round trip). `fastcopy::is_reparse` стал
`pub(crate)` для `real_dir`; junction/ссылка в источнике намеренно не разворачивается
(идёт в shell-движок, как раньше).
Отказ стоит на входах обоих движков до создания назначения и чтения байтов:
`fastcopy::transfer` (сразу после проверки отмены; `Plan::top` по-прежнему отдаёт shell
имена и деревья со ссылками shell-движку, который отказывает сам), `fileops::transfer` и
`fileops::transfer_tracked` (до shell-движка, поэтому ничего не попадает в журнал).
`crates/rf-app/src/status_center.rs`, `transfer_inner`: внутри существующего блока
`!record && Move && !sources.is_empty() && !cancel` вызов `refuse_into_own_folder` теперь
идёт до `prepare_move_replay`, поэтому Move в подпапку больше не создаёт назначение
первым. Copy и записываемые Move полагаются на проверку движка (его первый шаг — тот же
отказ); replay SF-024-D по-прежнему воссоздаёт папку источника, удалённую слиянием.

**Тексты.** `crates/rf-app/src/shellless.rs`, `op_failure_text`: у `IntoOwnFolder` своя
фраза с именем папки (`file_name()`, для корня — полный путь); в
`crates/rf-app/src/i18n_en.rs` и `crates/rf-app/locales/_source.json` добавлен турецкий
ключ с английской парой, в `ru-RU.json` — русский текст (id `689e05ed`, через
`scripts/i18n_merge.py ru-RU`). `scripts/i18n_check.py ru-RU` — ok; `scripts/
i18n_source.py --check` — чисто (2 668 текстов).

**Изменённые файлы (7).** `crates/rf-win/src/fastcopy.rs`, `crates/rf-win/src/fileops.rs`,
`crates/rf-app/src/status_center.rs`, `crates/rf-app/src/shellless.rs`,
`crates/rf-app/src/i18n_en.rs`, `crates/rf-app/locales/_source.json`,
`crates/rf-app/locales/ru-RU.json`. `rf-archive`, `Cargo.toml`, `Cargo.lock`, workflows и
обновлятор не трогались.

**Новые тесты.** `fastcopy::tests::two_sources_of_one_name_are_not_planned_onto_one_destination`
(два разных `dst` при двух Replace), `a_move_replacing_two_sources_of_one_name_keeps_both`
(оба источника перемещены, `rapor.txt` = первый, `rapor (2).txt` = второй),
`a_copy_replacing_two_sources_of_one_name_keeps_both` (источники целы, оба назначения
записаны по разу). `fileops::tests::a_folder_inside_itself_is_known_by_name` (регистр,
хвостовые `\`, прямые слэши, `\\?\`/`\\?\UNC\`, сосед `C:\ab` против `C:\a`, другой
диск) и `a_folder_into_itself_is_refused_before_anything_is_made` (`..`, ещё не созданное
назначение, junction через `mklink /J` и путь под ним, родитель разрешён, файл в свою же
папку разрешён, Copy через `transfer_tracked` и `fastcopy::transfer`, Move через
`fastcopy::transfer`; назначение и папка источника не изменились).
`shellless::tests::the_file_engine_errors_have_their_own_sentences` дополнен проверкой
`IntoOwnFolder` (имя папки, нет `{name}`, «Ничего не изменено»).

**Прогоны (2026-12-17, offline, locked; логи в `%TEMP%\opencode\SF029A-*.log`).**
Целевые: `cargo test -p rf-win --lib fastcopy::tests` — 115 passed / 3 ignored;
`fileops::tests` — 8 passed / 2 ignored; `sf027c1_*` — 36 passed; `keep_both*` — 4 passed;
`volumes_and_self_nesting` и `cancelled_replace*` — passed; `cargo test -p rf-app --lib
shellless::tests` — 4 passed. `cargo check -p rf-win -p rf-app` — exit 0 (только ранее
существовавшие предупреждения). Полная регрессия `cargo test -p rf-app -p rf-win -p
rf-core`: rf-app 1357 passed / 0 failed / 18 ignored; rf-core 481 passed / 0 failed; rf-win
2603 passed / 3 failed / 44 ignored. Три падения rf-win
(`default_fm::tests::enable_disable_in_scratch_key`,
`dock::island::tests::a_popup_made_from_a_framed_window_has_no_frame_left`,
`look::pdf::tests::renders_a_page`) воспроизведены на чистом detached worktree HEAD
`d3e47182` — они средовые (масштаб DPI/PDF) и к этой правке не относятся. Временный worktree
`%TEMP%\opencode\sf029a-clean` удалён.

**Ревью.** Независимый статический обзор (stinger-reviewer, только `git diff`): блокеров
нет. Should-fix #2 (повторный `canonicalize` на каждый источник) исправлен:
`refuse_into_own_folder` вычисляет реальный путь назначения один раз и только для настоящих
папок, `status_center` не проверяет там, где следом идёт та же проверка движка,
`lands_inside`/`real_dir` используют ту же ленивую схему. Should-fix #1 (якоря `SF-*` и
changelog) закрыт этим разделом, `CUSTOMIZATIONS.md` и `CHANGELOG_STINGER.md`.
Известные ограничения (не регрессии): mapped drive и его UNC-шара в разном написании не
сопоставляются через `canonicalize` (пропуск отказа, не ложный отказ; у существующего
`same_file` тот же предел); junction в источнике не разворачивается намеренно; папка-
источник на UNC/сетевом диске стоит одного `canonicalize` на worker-потоке.

**Release (2026-12-17, один раз, offline, locked).** `cargo build --offline --locked
--release -p rf-app --bin stingerfiles -j 2` — exit 0 за 7 м 34 с (только ранее
существовавшие предупреждения), лог `%TEMP%\opencode\SF029A-release.log`.
`target\release\stingerfiles.exe` — 59 360 768 байт, SHA-256
`42214C34246CB246646E83789DD054EEF935299486084CA27886018D9CCE05A9`. Новые турецкий,
английский и русский тексты найдены в бинаре, то есть правка в нём. Размер меньше, чем у
сборки SF-028-D (60 254 720 байт), хотя исходники изменились только добавлениями; причину
не исследовал (thin LTO с параллельной кодогенерацией не бит-воспроизводим). Установка не
выполнялась, рабочий экземпляр и `stinger-monitor.exe` не трогались.

**Не проверено.** GUI на реальном окне (только модульные тесты и компиляция); ARM64 не
собирался. Локальный коммит без push; SF-029-B не начат.

## SF-029-B — ускорение запуска: настройки один раз, лишние папки параллельно, недавние позже, trim в трее, delay-load (2026-12-17)

**Цель.** Перенести в форк upstream-коммиты `1f682b7a`, `9d79e70e`, `c0f8353c`, `1b1df2ca`,
`22cfea3d`, `3f5e75aa` (база v1.1.3, HEAD до правки `638bb8da`), не меняя совместимость
пользовательских настроек, вкладок, dock-компонентов и системных интеграций; измерить запуск,
разбор настроек, RAM и CPU до и после в одинаковых условиях.

**Причины (по одному на коммит).** (1) `parse_lenient` десериализовал весь `Settings` (374
ключа) заново на каждый ключ файла, а `load_readonly` строил таблицу, которую вызывающий
выбрасывал. (2) Каждая дополнительная папка командной строки проверялась последовательно со
своим лимитом 2 с: недоступная шара задерживала окно на 2 с, две — на 4 с. (3) Недавние элементы
(по одному COM-разрешению ярлыка на элемент) читались при старте, хотя их показывают только Home
и jump list, и каждое новое окно снова открывало до 90 ярлыков. (4) Процесс в трее держал рабочий
набор последнего окна до нехватки памяти в Windows. (5) Каждый процесс до `main` поднимал все
связанные библиотеки, включая второй запуск, который только передаёт папку и завершается.

**Что сделано (адаптация под форк).**
- `settings.rs`: быстрый путь `parse_lenient` — таблица по умолчанию + значения файла, одна
  десериализация; при ошибке — прежний поключевой цикл. Правило «часть dock не названа — выключить»
  и `parts_unnamed_in_old_file` сохранены. `load_readonly` → `load_followed_with(false)` без
  построения таблицы. Часть upstream про `installer::startup` намеренно не переносилась: в форке
  нет поля `dismissed_update`, `startup()` вообще не читает настройки, обновлятор выключен
  (`installer::STINGER_FORK`, SF-003/SF-004).
- `lib.rs`: `FolderChecks` запускает проверки дополнительных папок параллельно с одним дедлайном
  2 с и отдаёт их в заданном порядке; окно открывается, пока проверки идут. В forwarded-ветке
  первая папка уходит сразу, остальные — по мере готовности; в primary — из рабочего потока.
- `places.rs` + `folder_view.rs`: `first_recent` читает недавние через 3 с после старта или сразу
  при открытии Home (`ensure_recent`); `cloud_done`/`extras_loaded` и счётчик поколения
  `refresh_seq` не дают более старому refresh перезаписать новые cloud-записи. Разрешённые цели
  `.lnk` кэшируются по mtime самого ярлыка (`LINK_TARGETS`, `cached_target`). В форке нет
  `recent_removed`/`recent_without` — список читается через `load_recent` как есть, правило
  `recent_probe_allowed` не менялось.
- `last_window.rs`: через 20 с после закрытия последнего окна, если окно снова не открыли, рабочий
  набор отдаётся фоновым потоком (та же задержка, что у DirectLook).
- `build.rs`: `/DELAYLOAD` для библиотек, которые нужны самому окну, только для бина `stingerfiles`
  (у upstream бин `rustyfiles`) и только для MSVC. dumpbin: 42 связанные библиотеки отложены, до
  правки — 0.

**Файлы (6).** `crates/rf-app/src/settings.rs`, `crates/rf-app/src/lib.rs`,
`crates/rf-app/src/places.rs`, `crates/rf-app/src/folder_view.rs`,
`crates/rf-app/src/last_window.rs`, `crates/rf-app/build.rs`. Новых зависимостей, изменений
`Cargo.lock`, `cargo fmt` и workflows нет.

**Тесты (2026-12-17, offline, locked).** `cargo check -p rf-app --lib --tests` — exit 0.
`settings::dock_tests::whole_file_fast_path_agrees_with_the_key_by_key_loop` (быстрый путь равен
round trip; один плохой ключ падает только сам; `dock_enabled = true` без имён частей выключает
части и сохраняет reserve), `folder_checks_tests::
folders_come_in_order_and_shares_that_do_not_answer_cost_the_limit_once` (три неотвечающих пути
стоят одного лимита), `places::link_cache_tests::a_link_is_read_once_until_it_is_written_again`
(повтор по mtime, перезапись ярлыка, ярлык без цели), `last_window::tests` — passed. Полная
регрессия, как и для SF-029-A, отложена до конца SF-029.

**Замеры (2026-12-17, та же машина, отдельный профиль на прогон, `RUSTYFILES_MULTI_INSTANCE=1`,
`RUSTYFILES_NO_INDEX=1`, `RUSTYFILES_TRACE_START=1`; «до» — Release SF-029-A, «после» — финальный
Release этой правки; по 5 валидных прогонов, медиана, время окна по trace).**
- Одна папка: 469 → 457 мс (диапазоны перекрываются: 430–937 до, включая один выброс 937,
  421–477 после); рабочий набор 83 → 81 МБ. Для одной папки изменение в пределах шума.
- `one \\192.0.2.1\share two`: 2475 → 465 мс (2448–2480 до, 447–478 после); окно открывается, не
  дожидаясь шары, недоступная папка пропускается, вкладки в порядке (в проверке активна `two`).
- Передача запуска (второй экземпляр отдаёт папку и завершается): 4075 → 4072 мс, медиана CPU
  62 → 62 мс — без изменений. В форке forwarded-ветку доминирует собственное 4-секундное ожидание
  `shell_window::wait_for_select` («Показать в папке»); с `RUSTYFILES_INSTANCE=1` (без этого
  ожидания) 29 → 28,5 мс, CPU 0–16 мс в обоих случаях, то есть выигрыш delay-load (у upstream 12 мс,
  216 → 142 Mcycles) ниже шага таймера 15,6 мс и здесь не показан.
- Трей: после закрытия последнего окна рабочий набор 84 → 5 МБ через 26 с; бинарник «до» остаётся
  на 86 МБ. Тестовый экземпляр завершён штатным выходом из цикла сообщений, без kill, хвостов нет.
- `--state` (служебный путь) завершается за 210 мс на бинарнике с delay-load; GUI-смоук: окно
  открывается и закрывается штатно.

**Release.** `cargo build --offline --locked --release -p rf-app --bin stingerfiles -j 2` (один раз
для принятого кандидата, exit 0, только ранее существовавшие предупреждения),
`target\release\stingerfiles.exe` 59 291 648 байт, SHA-256
`CE447107CBE782BC356FAD9E9235EF8FB5ACEA59FCDE004BEAB4149D04D9A807`. Установка не выполнялась,
рабочий экземпляр пользователя и `stinger-monitor.exe` не трогались, push не делался.

**Ревью.** Независимый статический обзор диффа шести файлов: блокеров нет. Should-fix 1 (устаревший
refresh мог перезаписать новые cloud-записи/`extras_loaded`) исправлен счётчиком `refresh_seq`;
should-fix 2 (этот раздел и changelog) закрыт. Известные ограничения приняты: mtime `.lnk` имеет
гранулярность файловой системы (ярлык, переписанный с тем же mtime, сохранит старый кэш); на каждую
дополнительную папку командной строки — отдельный detached-поток; `retain` выбрасывает кэш за
пределами топ-90 (только повторное чтение); служебные пути delay-load кроме `--state`/forwarded и
ARM64 не собирались и не проверялись.

**Не проверено.** ARM64; Windows 10 (машина на Windows 11); все служебные пути delay-load
(`--pick`, `--shell`, dock); выигрыш CPU при передаче запуска (ниже шага таймера).

**Следующий шаг.** SF-029-C не начат; полная регрессия и push — в конце SF-029.

## SF-029-C — состояния меню Windows 11, отдельные STA для меню и для буфера обмена (2026-12-17)

**Цель.** Перенести в форк upstream-коммиты `69820066`, `aa60ac63`, `603c32d0`, `1e9cd4da`, `6d1d9d98`
(база v1.1.3, HEAD до правки `d6221611`), не нарушив SF-013 (сессии меню живут на своём потоке),
SF-025/SF-028 (меню для больших выделений, закреплённые строки WinRAR) и SF-003/SF-004; измерить
поведение меню и буфера обмена до и после в одинаковых условиях.

**Причины.** (1) Меню shell запрашивалось с `CMF_ASYNCVERBSTATE` всегда и читалось без
`WM_INITMENUPOPUP` для верхнего меню: команды с отложенным состоянием («Edit with Notepad++», New+,
WPS) попадали в серое, init-сообщение получали только подменю, поэтому в Stinger Files они оставались
серыми, тогда как в Explorer работали (issues 1713, 1793, 2599); на Windows 10 флаг вообще включал
асинхронность там, где нового меню нет. (2) Одно ожидание 150 мс после чтения могло пропустить
состояние, пришедшее позже. (3) Построение меню (сессии, «Open with», команды упакованных
приложений) стояло в общей очереди shell-STA за другими вызовами: «Open with» мог висеть на
«Loading...» до минуты, а один никогда не возвращающийся обработчик (сервер «Ask M365 Copilot»,
issue 2713) держал все следующие меню в «Loading...» до конца сессии — отмена вызов не освобождала
поток. (4) Копирование, вырезание и вставка шли на том же общем shell-потоке: длинный запрос меню
или зависший вызов оставляли Ctrl+C/X/V мёртвыми до конца сессии, без записи в лог (issue 2712).
(5) Ключом команды для скрытия и закрепления была нормализованная подпись, поэтому команда, несущая
в подписи имя файла или папки («Compress to "Song.zip"», «Extract to strata-engine-0.1.58-win...»),
была разной для каждого файла: скрытие для одного файла не действовало для другого, а список
увиденных команд рос с каждым файлом.

**Что сделано (адаптация под форк).**
- `crates/rf-win/src/osver.rs`: `WIN11_BUILD = 22000`, `is_win11()` — сборка ≥ 22000; при
  нечитаемой сборке false (консервативно: асинхронные флаги получает только Windows 11, как у
  upstream).
- `crates/rf-win/src/ctxmenu.rs`: `query_flags(can_rename, extended, is_win11)` —
  `CMF_ASYNCVERBSTATE` только на Windows 11; `init_submenu(cm3, cm2, hmenu, 0)` перед первым
  `read_menu` (верхнее меню «открывается», как у Explorer с `TrackPopupMenu`); ожидание после
  чтения — опрос `read_menu` + `apply_states` шагами 25 мс до 600 мс только на Windows 11, до
  исчезновения необъяснимых серых строк (было одно ожидание 150 мс); классический путь `run_menu`
  тоже через `query_flags`. `pump_messages_for` вынимает из прокачиваемых сообщений `sta::WM_RUN` /
  `sta::WM_STOP` и отправляет их после, чтобы задание shell-потока не стартовало повторно внутри
  `QueryContextMenu`/`read_menu` (правка по ревью; само меню живёт на menu-STA, поэтому откладываются
  только задания других потоков).
- `crates/rf-win/src/sta.rs`: отдельный clipboard-STA (`CLIPBOARD_THREAD`, `rf-clipboard-sta`, в
  фиксированном списке `drain`) с `run_clipboard`; menu-потоки (`MENU_THREADS`, `rf-menu-sta`) с
  `run_menu` и `run_menu_for(limit, …)`. `menu_thread()` берёт самый новый menu-поток, если он не
  занят дольше лимита своего задания (не меньше `MENU_STUCK_AFTER` = 3 с); иначе — ранее
  оставленный и освободившийся либо новый, не больше `MAX_SHELL_THREADS` = 6 (дальше переиспользуется
  самый новый, задание ждёт, как в пуле shell). `ShellThread::busy()` отдаёт (start, limit),
  `is_stuck` проверяет. `run_session` ищет сессию сначала в пуле shell (без изменений), затем в
  `MENU_THREADS`; `WM_RUN`/`WM_STOP` стали `pub(crate)`. `run`/`run_for`/`run_with_limit` и пулы
  shell, drag и preview не менялись.
- `crates/rf-app/src/shell_exts.rs`: `variable_names(items, dir)` — имя файла и стем каждого
  элемента и имя папки (для нескольких элементов), не короче 2 символов, длинные первыми, без
  повторов; `command_key(title, names)` вычитает эти имена (и первые 6+ символов имени, обрезанного
  через `...`/`…`) до `plain_title`, поэтому команда одна и та же независимо от файла в подписи. Все
  функции принимают `names: &[String]`; `key_of` — теперь `#[cfg(test)]`-обёртка над
  names-осведомлённым поиском.
- `crates/rf-app/src/ctx_menu.rs`, `crates/rf-app/src/shell/desktop/menus.rs`: `names` считается
  один раз на меню (`show_context_menu`, `BarMenu::New`, `load_shell_more`) и передаётся в
  `with_packaged`, `note_seen`, фильтр скрытия и `split_shell_items`/`pinned_and_rest`/`rest_prefs`,
  поэтому скрытие и seen-состояние используют `command_key`.
- Вызовы в приложении: запись и чтение буфера обмена → `run_clipboard` (`archive_view.rs`, `ops.rs`,
  `shell_view.rs`, `workspace.rs`, `shell/desktop/actions.rs`, `shell/desktop/operations.rs`);
  построение и вызов меню → `run_menu` (`folder_view.rs`, `ops.rs`, `shell_view.rs`, `ctx_menu.rs`,
  `workspace.rs`, `shell/desktop/menus.rs`); команды по существующей сессии меню → `run_session`
  (`ctx_menu.rs:2398`, `shell/desktop/menus.rs:412`, SF-013); меню для больших выделений по SF-028
  остаётся на `run_menu_for(limit, …)`.
- Не переносилось: кусок upstream `6d1d9d98` в `cut_marks.rs` (`cancel()` с чтением буфера) — в
  форке у `cut_marks.rs` такой функции нет, чтения буфера идут через `run_clipboard`.

**Файлы (13).** `crates/rf-win/src/sta.rs`, `crates/rf-win/src/ctxmenu.rs`,
`crates/rf-win/src/osver.rs`, `crates/rf-app/src/shell_exts.rs`, `crates/rf-app/src/ctx_menu.rs`,
`crates/rf-app/src/ops.rs`, `crates/rf-app/src/shell_view.rs`, `crates/rf-app/src/archive_view.rs`,
`crates/rf-app/src/workspace.rs`, `crates/rf-app/src/folder_view.rs`,
`crates/rf-app/src/shell/desktop/menus.rs`, `crates/rf-app/src/shell/desktop/actions.rs`,
`crates/rf-app/src/shell/desktop/operations.rs`. Новых зависимостей, изменений `Cargo.lock`,
`cargo fmt` и workflows нет; обновлятор не трогался.

**Тесты (2026-12-17, offline, locked).** `cargo check -p rf-app --lib --tests` — exit 0 (только
ранее существовавшие предупреждения). `cargo test -p rf-win --lib -- sta::tests --test-threads=1`:
11 passed — `a_clipboard_job_does_not_wait_for_the_work_of_the_shell_thread`,
`a_menu_job_that_never_returns_does_not_hold_the_next_menus`,
`a_call_gives_its_answer_and_a_call_from_inside_a_call_does_not_wait_for_itself`,
`a_drag_does_not_wait_for_the_work_of_the_shell_thread`,
`a_preview_job_does_not_wait_for_the_shell_thread`,
`a_call_that_takes_too_long_gives_none_and_the_thread_lives_on`,
`a_hung_shell_job_does_not_hold_the_next_one`, `a_long_expected_job_keeps_its_thread`,
`repeated_hangs_stay_within_the_pool_and_recovered_threads_are_reused`,
`a_recovered_thread_takes_the_next_hang`,
`a_menu_command_stays_on_its_building_thread_after_a_replacement` (тест `repeated_hangs…` падает,
если идёт первым в параллельном пакете: `pool_size()` до него равен 0, а пул статический; с
`--test-threads=1` проходит). `cargo test -p rf-win --lib -- ctxmenu osver`: 12 passed, 1 ignored
(`dump_shell_menu`, ручной) — `query_flags_uses_async_verb_state_only_on_win11` (у
`query_flags(…, true)` есть `CMF_ASYNCVERBSTATE`, у `query_flags(…, false)` нет; флаги rename и
extended сохранены), `state_wait_only_for_unexplained_grey_rows`,
`fresh_states_are_applied_by_id`, `labels`, `windows_11_starts_at_build_22000`,
`this_pc_tells_its_build`, `materials_start_with_windows_11_22h2` и др.
`cargo test -p rf-app --lib -- shell_exts ctx_menu`: 34 passed, 2 ignored — включая
`a_command_is_the_same_whatever_file_it_names` и
`a_hidden_command_stays_hidden_whatever_file_it_names`. Полная регрессия отложена до конца SF-029.

**Замеры (2026-12-17, Windows 11 сборка 26200, отдельный свежий профиль на прогон,
`RUSTYFILES_MULTI_INSTANCE=1`, одно тестовое окно за раз, штатное закрытие, рабочий экземпляр
пользователя не трогался; «до» — Release SF-029-B `CE447107…`, «после» — финальный Release этой
правки `79E8C23D…`; таблицы и условия — в `BENCHMARKS.md`).**
- Контекстное меню на 10 / 1 000 / 7 000 файлов (по 3 валидных прогона, медиана): попап
  0,142 → 0,143 с, 0,142 → 0,143 с, 0,496 → 0,514 с; строка WinRAR читается через 0,68 → 0,69 с,
  3,78 → 3,82 с, 22,17 → 22,20 с; средняя задержка UI 0,15–0,30 мс, в одном прогоне «после» —
  единственный сэмпл 61,56 мс в момент слияния ответа на 7 000 элементов. В пределах шума; опрос
  состояния Windows 11 измеримой задержки не добавляет.
- Буфер обмена, пока на menu-STA ещё идёт запрос меню на 7 000 файлов (по 5 валидных прогонов,
  медиана): Ctrl+C трёх файлов 16 544 → 244 мс (до правки копия стояла за shell-запросом; диапазон
  16 532–16 626 → 244–245); Ctrl+V 244 → 244 мс.
- Закреплённые строки на свежем профиле (оба бинарника): меню zip, txt и второго zip показывают
  WinRAR, Text Utils Pack, Open with Sublime Text; классическое меню открывается с этими строками
  включёнными (минимальная яркость 44). WinRAR, Sublime Text и 7-Zip установлены (список версий),
  Text Utils Pack виден только по подписи в меню.

**Release.** `cargo build --offline --locked --release -p rf-app --bin stingerfiles -j 2` (один раз
для принятого кандидата, exit 0, только ранее существовавшие предупреждения; собран после правок по
ревью), `target\release\stingerfiles.exe` 59 313 152 байта, SHA-256
`79E8C23DF640CF69C7036FCFEB47D4A26A815DEBD0967A47A66C775DADC6D74F`. Установка не выполнялась,
рабочий экземпляр пользователя (PID 18860, `directlook.exe` PID 3168) и `stinger-monitor.exe` не
трогались, push не делался.

**Ревью.** Независимый статический read-only обзор диффа 13 файлов (сабагент упёрся в лимит шагов, но
отчёт непустой; upstream-диффы он не читал и тесты не запускал): блокеров нет. Исправлено после
ревью: `ShellThread::busy()` читается в `menu_thread()` один раз; `pump_messages_for` откладывает
`sta::WM_RUN`/`sta::WM_STOP`, чтобы задание shell-потока не стартовало повторно во время построения
меню; этот раздел, changelog, progress и benchmarks. Принятые ограничения: постоянно серая
не-простая строка держит опрос Windows 11 до потолка 600 мс (поведение upstream); `is_win11` false
при нечитаемой сборке (upstream); `command_key` меняет ключи настроек только у команд без verb, в
чью подпись входит имя файла, поэтому старые записи скрытия/закрепления по подписи для таких команд
больше не совпадут (сама показываемая подпись та же); сравнение имён регистрозависимое (алгоритм
upstream); `apply_states` сопоставляет дочерние подменю по подписи (upstream); вырезание в Корзине
(`recycle_view.rs:200`) и вставка из Корзины (`ops.rs:663`, `invoke_verb`) по-прежнему идут через
общий пул shell, как и вызовы verb без сессии меню и прочие не-меню `sta::run` (обнаружение
расширений, свойства, настройки, быстрые команды, закладки, ferry, addons, иконка приложения): они
больше не ждут меню или буфер обмена, но стоят друг за другом.

**Не проверено.** Windows 10 (машина на Windows 11; ветка флага Windows 10 покрыта только
`query_flags_…(…, false)`); сборка ARM64; полная регрессия (отложена до конца SF-029); случай
зависшего обработчика «Ask M365 Copilot» (не воспроизводился, покрыт юнит-тестом); идентичность
Text Utils Pack (проверена только по подписи в меню).

**Следующий шаг.** SF-029-D не начат; полная регрессия и push — в конце SF-029.

## SF-029-D — позиция журнала в отдельном `.rfpos`, тихий диск без журнала не перезаписывается (2026-12-17)

**Цель.** Перенести в форк upstream-коммиты `8b28f9ef`, `a64eda72`, `bfefea42` (база v1.1.3, HEAD
до правки `603f12db`), сохранив совместимость `.rfidx` v2, корректность поиска, догон по журналу
изменений (USN Journal), восстановление после сбоя и правила форка SF-003/SF-004; измерить частоту
записей, объём записи на диск, CPU и RAM до и после в одинаковых условиях на синтетическом дереве.

**Причины.** (1) Каждую минуту индексатор писал позицию журнала изменений внутрь самого файла
индекса (16 байт на месте): дата файла менялась ежеминутно, даже когда на диске ничего не менялось,
что и читалось как «6 МБ в минуту» (issue 2145). (2) На диске без журнала изменений (FAT/exFAT,
сетевая папка) то же минутное сохранение переписывало индекс целиком, хотя индекс не изменился.

**Что сделано (адаптация под форк).**
- `crates/rf-win/src/nameindex.rs`: позиция между полными сохранениями — в отдельном 64-байтном
  файле рядом с индексом (`Index::position_file(path)` = `path.with_extension("rfpos")`, магия
  `RFPOS\0\0\x01`): три счётчика, id журнала и следующая запись, хеш содержимого (FNV-1a по
  `parent`, `name_id`, `flags` — массивам, которые читает поиск) и контрольная сумма первых 56
  байт. `save_position()` читает только заголовок файла индекса (счётчики и id журнала), пишет
  позицию в `.rfpos.tmp` и переименовывает поверх; индекс без журнала возвращает `Ok(true)` ничего
  не записав (тихий FAT/exFAT/сетевой индекс больше не переписывается), а несовпадение формы или id
  журнала — `Ok(false)`, и `indexer::save` пишет индекс целиком. `save()` удаляет `.rfpos` до
  переименования нового индекса, чтобы они никогда не расходились. `load()` применяет `.rfpos`
  только если файл цел (длина, магия, контрольная сумма), совпадает со счётчиками, id журнала и
  хешем содержимого индекса и не старше файла индекса; иначе остаётся позиция внутри индекса. Хеш
  содержимого — исправление по ревью: удаление или переименование не меняют три счётчика, и без
  хеша `.rfpos`, записанный после неудавшегося полного сохранения или при закрытии, гоняющемся с
  обновлением, заявил бы позицию журнала, которой файл индекса не содержит, и изменение осталось бы
  незамеченным, пока журнал не потеряет запись. Файл индекса при сохранении позиции только
  читается, никогда не пишется.
- `crates/rf-win/src/indexer.rs`: `POSITION_EVERY = 5 мин` (upstream `a64eda72`) заменяет минутный
  такт сохранения позиции неизменного индекса в `follow()` и `follow_journal()`. Интервал полного
  сохранения намеренно оставлен 600 с (значение форка; upstream `a64eda72` поднимает своё до 30
  мин), чтобы индекс, которому журнал не может сказать, всё так же записывался за 10 минут. В
  `Slot` добавлен `saving: Mutex<()>`, берущийся в начале `save()`: сохранение при закрытии и
  сохранение из потока слежения больше не пишут общие временные файлы и `.rfpos` одновременно
  (исправление по ревью). При ошибке полного `ix.save` флаг `changed_since_save` снова ставится в
  true, чтобы следующее сохранение повторило запись целиком, а не только двинуло позицию
  (исправление по ревью).
**Файлы (2).** `crates/rf-win/src/nameindex.rs`, `crates/rf-win/src/indexer.rs`. Новых зависимостей
нет, `Cargo.lock` не менялся, `cargo fmt` не запускался, workflow не трогались.

**Тесты (2026-12-17, offline, locked).** `cargo check -p rf-win --lib --tests` — exit 0 (только
прежние предупреждения). `cargo test -p rf-win --lib -- nameindex::tests --test-threads=1`: 20
passed, 1 ignored (`index_memory`) — новые: `an_unchanged_index_with_no_journal_is_not_written_again`
(индекс без журнала той же формы даёт `Ok(true)` и ничего не пишет; новая запись — `Ok(false)`),
`position_saves_leave_the_index_file_untouched` (байты и время изменения файла индекса не меняются
после пяти сохранений позиции; `load` берёт позицию из `.rfpos`), `a_bad_position_file_is_ignored`
(обрезанный, с перевёрнутым байтом, с чужим id журнала, с чужими счётчиками или содержимым, старше
файла индекса — остаётся встроенная позиция; правильный принимается),
`a_whole_save_replaces_the_position_file` (после полного сохранения `.rfpos` исчезает; смена формы
отклоняется), `a_position_file_of_a_changed_index_with_the_same_counts_is_ignored` (флаг removed у
записи меняет хеш при равных счётчиках: позиция записывается, но отклоняется при загрузке, пока
индекс не сохранён целиком); `catches_up_from_the_change_journal` теперь удаляет `.rfpos`, созданный
его сохранением позиции. `cargo test -p rf-win --lib -- indexer::tests --test-threads=1`: 5 passed
(включая `a_start_that_catches_up_from_the_journal_saves_and_searches`). Полная регрессия отложена
до конца SF-029.

**Измерения (2026-12-17, Windows 11 build 26200, один свежий изолированный профиль на запуск,
`RUSTYFILES_MULTI_INSTANCE=1`, `RUSTYFILES_INDEX=1`, `RUSTYFILES_INDEX_ROOTS` — синтетическое дерево
из 200 папок × 250 файлов (50 000 файлов, 50 201 запись), `RUSTYFILES_NO_DOCK=1`, один и тот же
базовый индекс (1 255 951 байт, без `.rfpos`) копировался в каждый профиль, по 420 с простоя, один
экземпляр за раз, закрытие штатное через `WM_CLOSE`; «до» = Release SF-029-C `79E8C23D…D74F`,
«после» = измеренный Release этой правки `38DAEB8E…923F4` (финальная сборка `AB036529…32C0`
отличается от него только 24 байтами метаданных PE — timestamp/checksum заголовка и debug-каталог —
код байт в байт тот же); стенд, фикстура и JSON-логи в
`%TEMP%\opencode\SF029D\`, в репозиторий не входят; таблица в `BENCHMARKS.md`).**
- Изменения файла индекса после стартового сохранения (первые 7 минут): 6 раз до (на 65, 125, 185,
  245, 305, 365 с, каждую минуту, 16 байт на месте) → 0 раз после. После: файл индекса не тронут
  после начального полного сохранения на 5-й секунде; 64-байтный `.rfpos` появляется на 305-й
  секунде и переписывается один раз при закрытии.
- Запись на том за 420 с (psutil, весь процесс, включая одинаковое стартовое сохранение 1 255 951
  байт в обоих прогонах): 1 258 557 байт / 28 вызовов записи до → 1 258 719 байт / 26 вызовов после.
  Значения близки, потому что их определяет стартовое сохранение; разница — это то, что минутный
  такт делал с файлом индекса (6 × 16 байт на месте, меняя его дату) против двух записей по 64
  байта в отдельный файл.
- CPU (user + system, весь процесс, по одному прогону): 3.984 с до → 1.844 с после. RAM на конец
  прогона: RSS 94 539 776 → 91 840 512 байт (90,2 → 87,6 МиБ), private 88 674 304 → 87 814 144
  (84,6 → 83,7 МиБ). В обоих прогонах: индекс загружен (50 201 запись), догон по журналу изменений
  с 0 перечисленных папок, обхода нет, потери журнала нет, exit 0, лишних процессов нет; рабочий
  экземпляр пользователя (PID 18860) не затронут.
- Функциональные проверки (бинарник «после»): профиль из измеренного прогона (индекс + `.rfpos`) и
  один файл, удалённый из дерева при закрытом приложении → старт загрузил 50 201 запись, перечислил
  одну изменившуюся папку по журналу (0.00 с), полное сохранение на 5-й секунде удалило старый
  `.rfpos`, закрытие записало новый `.rfpos`; следующий старт загрузил 50 200 записей и 0
  перечисленных папок. Бинарник SF-029-C на том же профиле (индекс + `.rfpos`) загрузил 50 200
  записей, догнал 0 папок, `.rfpos` проигнорировал, обхода нет; базовый индекс без `.rfpos`
  загружается новым бинарником (измеренный прогон).

**Ревью.** Два раунда независимого статического ревью только на чтение (отчёты непустые; у
ревьюера не было shell, поэтому он не запускал тесты, `git diff --check` и не читал upstream-патчи).
Первый раунд: блокеров нет; should-fix 1 — тождество `.rfpos` держалось только на счётчиках и id
журнала, поэтому изменение с сохранением счётчиков могло быть замаскировано более новой позицией
после неудавшегося полного сохранения или закрытия, гоняющегося с `catch_up_locked`; исправлено
хешем содержимого, 64-байтным форматом и тестом; should-fix 2 — одновременные сохранения одного
слота делили временные пути и `.rfpos`; исправлено `Slot::saving`. Повторный раунд подтвердил оба
исправления и отсутствие новых дефектов, указал на устаревший комментарий `pos_checksum` «первые
48 байт» (теперь 56). Принятые ограничения: сбой между записью временного файла и переименованием
оставляет `*.rfpos.tmp` или `*.tmp` в каталоге настроек (никогда не читаются; безвредно); ручное
удаление `.rfidx` оставляет его `.rfpos` (игнорируется, так как `load` не читает позицию для
отсутствующего индекса); id журнала 0 трактуется как «любой» в `save_position`/`read_position`
(недостижимо при текущем `save`); проверка «не старше индекса» сравнивает время изменения с
гранулярностью тома (совпадение пропускает позицию, у которой совпадают хеш содержимого и
счётчики); хеш считает 9 байт на запись при каждом сохранении позиции и каждой загрузке с `.rfpos`
(на фикстуре 50 000 файлов незаметно; оценка ~0,1–0,3 с на 6,5 млн записей, здесь не измерялась);
`stop()` по-прежнему сохраняет, держа блокировку сервиса (прежняя форма, ограничено одной записью
индекса).

**Release.** `cargo build --offline --locked --release -p rf-app --bin stingerfiles -j 2` (exit 0,
только прежние предупреждения; собрано после обоих исправлений по ревью; после правки комментария по
ревью собрано ещё раз — отличаются 24 байта метаданных PE, код байт в байт тот же),
`target\release\stingerfiles.exe` 59 609 600 байт, SHA-256
`AB0365297CCBF0CAA15165D0B63D2CBEE1A897D0A054F1B51B847165E3DD32C0` (измеренный бинарник —
`38DAEB8EB6ECC2C59755C900B2AF00874E801E8FD9BFC74C5DF372E6A3E923F4`, тот же размер, код совпадает).
Не установлен; push не делался.

**Не проверено.** Windows 10 (машина на Windows 11); сборка ARM64; настоящий сбой между записью
временного файла и переименованием (покрыто юнит-тестами на порванный/отсутствующий файл, но не
воспроизведено убийством процесса); неудавшееся полное сохранение на полном диске (проверено
чтением кода и флагом повтора, не инжектировалось); стоимость хеша содержимого на миллионах
записей (измерена только фикстура 50 000 файлов); другие файловые системы (путь «без журнала — не
переписывать» покрыт только юнит-тестом); полная регрессия (отложена до конца SF-029).

**Следующий шаг.** SF-029-E не начат; полная регрессия и push — в конце SF-029.

## SF-029-E — параллельный AES ZIP, запись solid 7z, параллельный Deflate, одно открытие архива; листинг `./` (2026-12-17)

**Цель.** Перенести в форк upstream-коммиты `f1ee136b`, `1e1a1f22`, `d29e62f5`, `d966f519`,
`9e08b08e` (база v1.1.3, HEAD до правки `1fb4f07b`), сохранив проверки junction SF-024-C,
писатели частей/лимитов SF-025, экспорт SF-028 и правила форка SF-003/SF-004; измерить скорость,
CPU и RAM до и после на одинаковых наборах, проверить извлечённое по SHA-256.

**Причины.** Пять независимых однопоточных затрат: (1) листинг открывал архив больше одного раза
(каждое открытие читает весь каталог, в `needs_password` для 7z — до трёх раз); (2) ZIP,
созданный `tar -a -c -f x.zip .`, хранит имена с `./…` и показывался одной папкой `.`; (3)
шифруемый ZIP выполнял вывод ключа WinZip AES и Deflate по одному файлу в `zip`-крейте; (4) solid
7z декодируется одним потоком, но извлечение затем само создавало, писало, ставило дату и
закрывало каждый мелкий член по очереди; (5) TAR.GZ и большой ZIP-файл сжимались одним потоком,
пока остальные ядра простаивали.

**Что сделано (адаптация под форк).**
- `crates/rf-archive/src/lib.rs`: `list_with` = `list_stored(...).map(without_dot_root)`;
  `without_dot_root` убирает повторные ведущие `./` и `.\`, пустое имя и голую `.` (upstream
  `1e1a1f22`) — для ZIP и 7z так же, как для tar (в tar это уже делалось). `list_stored`
  открывает ZIP через `rarchive::Archive::open(path).ok()` один раз, 7z — через
  `own_archive(path, opts)?` один раз; `needs_password` открывает ZIP один раз и 7z один раз
  (`rarchive::Error::NeedPassword` → true, `Ok(a) if a.can_extract()` → `a.needs_password()`,
  иначе прежний fallback `open_7z_archive`) (upstream `f1ee136b`). Исправление по ревью
  завершает то же правило для `check_password`: ZIP/7z теперь тоже открываются один раз
  (upstream оставил двойное открытие).
- `crates/rf-archive/src/zipwrite.rs`: `zip_options(item, level)` — прежнее тело `zip_put`, чтобы
  параллельный запечатыватель и последовательный писатель делали одинаковые заголовки;
  `write_zip` выбирает прежний `zipwrite::write` без пароля и новый `zipwrite::write_aes` с
  паролем (`d29e62f5`). `Pool<'a, T>` теперь обобщён по `work: &dyn Fn(&Item) -> Result<T> +
  Sync`, поэтому `write`/`write_split` передают ему `pack`, а `write_aes` — `seal`. `seal` пишет
  один мелкий файл как одночленный AES-256 ZIP в памяти (своя соль у каждого файла), читая не
  больше `item.size + 1` байт и вызывая `check_source` (выросший после обхода файл не обойдёт
  резерв пула); поток-писатель вливает каждый запечатанный архив по порядку через
  `merge_archive(zip::ZipArchive::new(Cursor::new(one)))`, освобождает резерв, добавляет в
  `ctx.done` и сообщает прогресс. Каталоги и файлы больше `IN_MEMORY` идут прежним
  последовательным `zip_put` (каталоги не шифруются); `pool.shutdown()` выполняется при успехе,
  ошибке и отмене; `zw.finish()?.flush()` завершает файл. `write_zip_encrypted_split` форка и
  `edit.rs::rewrite_zip` остаются на последовательном `zip_put` (upstream `d29e62f5` менял только
  `write_zip`), который теперь использует `zip_options`. Исправления по ревью: `write_aes`
  выставляет `ctx.current` для каждого элемента и сообщает прогресс для каталогов/непуловых
  элементов, как `write`; резерв пула включает фиксированную долю на ждущую запись
  (`size × 2 + size/512 + 4096`), чтобы миллион пустых файлов не заполнил `done` сверх `BUDGET`.
- `crates/rf-archive/src/own.rs`: в `DiskSink` добавлены `pool: Option<&parwrite::ParWriter>` и
  `small: Option<SmallFile>` (`wanted`, `mtime`, объявленный `size`, `data`). В `begin` после
  проверки `extraction_target` SF-024-C (junction и существующий не-каталог по-прежнему
  отклоняются) и после ветки каталога не-ссылка не больше `parwrite::SMALL` (4 МиБ) ставится в
  очередь вместо записи: запоминается `current`, буфер резервируется, `data` собирает его,
  считая прогресс и `max_bytes`; защита по ревью останавливает извлечение с `too_big`, если
  декодер когда-либо отдаст больше объявленного размера. `end` отправляет буфер в пул. `extract`
  сначала проверяет все имена, считает мелкие не-ссылки среди выбранных (исправление по ревью:
  ссылки пропускаются в `begin` и больше не создают пул) и создаёт
  `ParWriter::new(parwrite::threads().min(small))` только при `a.is_solid() && small > 1`;
  декодер работает на `a.extract_parallel(rarchive::threads(), …)`, при ошибке декодера
  вызывается `pool.abandon()`, `pool.finish()` добавляет статистику либо запоминает ошибку и
  превращает результат в ошибку (upstream `d966f519`). `Drop` прямого члена по-прежнему удаляет
  недописанный файл.
- `crates/rf-archive/src/pardeflate.rs` (новый, upstream `9e08b08e`): `ParDeflate` режет вход на
  блоки 64 КиБ в тестах и 1 МиБ иначе, подаёт каждому предыдущие 32 КиБ словаря, завершает
  sync-flush (последний — `Finish`), сжимает блоки на пуле потоков (`ahead = 2 × threads`),
  пишет их по порядку и дожидается рабочих в `Drop`; `ParGz` пишет тот же заголовок gzip, что
  `flate2`, и трейлер CRC-32/ISIZE. `write_tar_gz` использует
  `ParGz::new(BufWriter::with_capacity(CHUNK, file), level.min(9))?`, а `stream_big` (ZIP-файл
  больше `IN_MEMORY`, без пароля) при level > 0 пишет через `ParDeflate`. В код добавлен
  комментарий о принятой особенности: zlib-rs, переиспользуя `Compress` с `reset()`, может
  закодировать некоторые блоки чуть иначе в зависимости от того, что поток сжимал раньше,
  поэтому байты и размер архива различаются на единицы байт между запусками; распакованные байты
  и CRC совпадают (измерено, см. `BENCHMARKS.md`).

**Файлы (4).** `crates/rf-archive/src/lib.rs`, `crates/rf-archive/src/own.rs`,
`crates/rf-archive/src/zipwrite.rs`, `crates/rf-archive/src/pardeflate.rs` (новый). Временный
пример-стенд `crates/rf-archive/examples/bench_e.rs` удалён до коммита. Новых зависимостей нет
(`flate2` уже использовался), `Cargo.lock` не менялся, `cargo fmt` не запускался, workflow не
трогались.

**Тесты (2026-12-17, offline, locked).** `cargo check -p rf-archive --lib --tests` — exit 0
(только прежнее предупреждение `natord`). `cargo test -p rf-archive --lib --offline --locked --
--test-threads=1`: 110 passed, 0 failed, 4 ignored. Новые: `zipwrite::tests::
aes_is_what_the_zip_crate_writes_alone` (те же элементы и пароль через `write_aes` и
последовательный `zip_put` на уровнях 0/5/9 — 205 шифруемых записей, включая большой потоковый
файл между мелкими — совпадают байт в байт после обнуления областей данных; соли уникальны;
последовательный путь не переиспользуется), `aes_reads_back_with_both_readers`,
`aes_cancel_stops_cleanly`, `aes_zip64_past_4_gib` (ignored; запущен в release: ok за 11.52 с, и
повторно на финальном коде за 12.39 с); `tests::a_solid_7z_gives_every_file_its_content_date_and_a_free_name` (301 файл, член
5 МБ пишется напрямую, 300 мелких — через пул: содержимое, размеры, даты, два свободных имени,
существующие файлы не тронуты), `a_limit_a_failed_write_and_a_cancel_stop_a_solid_7z` (лимит;
каталог, заблокированный файлом на пути второго члена; отмена до первого члена — файлов нет),
блок solid-7z, добавленный в `extraction_rejects_existing_linked_directories` (junction внутри
каталога назначения по-прежнему останавливает извлечение, соседний каталог не тронут),
`a_zip_whose_names_begin_with_dot_slash_lists_its_items_not_a_dot_folder` (листинг и извлечение
через `Options::only`), `sevenz_content_only_encrypted` (плюс проверки по ревью: `check_password`
отказывает без пароля и принимает верный); юнит-тесты `pardeflate`: один inflater читает
параллельные блоки как один поток, блоки почти не проигрывают одному кодировщику, gzip читается
обратно со своей контрольной суммой, брошенный на половине писатель останавливает свои потоки.
Тесты AES адаптированы к сигнатуре форка `write_aes(items, File, …)`. Полная регрессия отложена
до конца SF-029.

**Измерения (2026-12-17, Windows 11 build 26200, Ryzen 9 9900X3D 12C/24T, временный пример
`bench_e` (в репозиторий не входит), одинаковые входные и выходные каталоги в
`%TEMP%\opencode\SF029E\bench`; «до» = пример, собранный из `git archive 1fb4f07b` в отдельном
target-каталоге, «после» = пример из финального рабочего дерева; таблица в `BENCHMARKS.md`).**
Наборы: AES-256 ZIP из 10 000 текстовых файлов (по 6 000 Б, 60 000 000 Б, уровень 5, пароль
`bench sifre`) — сжатие и извлечение; solid 7z из 5 000 файлов (по 4 000 Б, 20 000 000 Б, уровень
1) — извлечение; один текстовый файл 96 МиБ в TAR.GZ (уровень 5); один случайный файл 96 МиБ в
потоковый ZIP (уровень 5).
- Сжатие шифруемого ZIP 6.90–6.93 с до → 0.91–0.92 с после (7,4×); его извлечение 1.88–2.22 с →
1.46–2.14 с (в занятом прогоне 3.49 с). TAR.GZ 0.86–1.00 с → 0.080–0.122 с (в двух из четырёх
прогонов 0.080–0.081 с, 10×); большой потоковый ZIP 1.68–2.08 с → 0.13–0.15 с (13–15×); извлечение solid 7z 2.98–3.82 с
→ 1.16–1.24 с (2,5–3×; в одном из четырёх прогонов 2.65 с при занятой машине). Весь измеряемый
прогон 18.06 / 19.32 с до → 8.09 / 9.46 с после; CPU 24.50–24.72 с → 26.00–27.77 с (больше CPU
за существенно меньшее время); пик рабочего набора 200.0–200.1 МБ → 218.5 МБ (прогон 4; на
сборке до исправлений по ревью 221.5–222 МБ).
- Каждое извлечённое дерево проверено SHA-256 против источника и против прогона «до»: AES
  10 000 файлов / 60 000 000 Б `a88de683…a54dc`, solid 5 000 / 20 000 000 Б `2be5562d…e385`,
  содержимое TAR.GZ `4db0d0c8…08720`, содержимое большого ZIP `efb59d45…f9097c` — всё MATCH.
  Хеши самих архивов различаются (соли AES случайны; байты Deflate в TAR.GZ отличаются на
  единицы байт, `big.zip` — на 888 байт от прежнего однопоточного писателя), содержимое и CRC
  совпадают. Размер TAR.GZ 26 906 897 до → 26 889 930–26 889 941 после (три финальных прогона
  26 889 930, один 26 889 941; сборка до исправлений 26 889 936/937); `big.zip` 100 694 171 →
  100 695 059.

**Ревью.** Один раунд независимого статического ревью только на чтение (отчёт непустой; у
ревьюера не было shell, поэтому он не запускал тесты и не читал upstream-патчи; его находки с
файлами и строками проверены здесь). Находки и решения: (1) major, гипотеза — `SmallFile.data`
мог вырасти сверх объявленного размера в специально сделанном solid 7z; проверено по исходникам
`rarchive` 0.1.0: `begin_file` фиксирует `file_end = start + size`, `finish_file` отбрасывает
излишек, а stored-путь читает ровно `size`, поэтому это недостижимо; защитная проверка в `data()`
теперь падает вместо доверия к этому; (2) minor — вывод `ParDeflate` не байт-стабилен между
запусками; принято (reset/reuse `Compress` в zlib-rs даёт альтернативные корректные кодировки;
проба: fresh и reuse различаются в блоках 28, 70 и 91 из 96, каждый режим детерминирован,
распакованные байты и CRC идентичны) и описано в коде, не менялось; (3) `write_aes` не
выставлял `ctx.current`/`emit` для каталогов; исправлено; (4) `check_password` по-прежнему
открывал архив дважды; исправлено; (5) ссылки считались кандидатами пула; исправлено; (6)
`list_stored` открывает ZIP без пароля/фильтра `can_extract`; оставлено намеренно (split-наборы и
собственный читатель форка; комментарий это говорит), имена нормализуются одинаково; (7) резерв
пула не учитывал накладные расходы на запись; исправлено фиксированной долей; (8) неверный
комментарий теста (теперь: проверка пути падает на втором члене, до пула); (9) пробелы в
тестах: добавлены проверки `check_password`, запущен ignored-тест AES ZIP64 > 4 ГиБ, тест 7z с
`./` не добавлен (писатель 7z нормализует имена и не создаёт такую форму здесь), тест
детерминизма не добавлен, потому что вариативность законна; (10) документация (эта запись);
(11) шифруемые архивы с частями и шифруемые большие файлы остаются последовательными —
паритет с upstream `d29e62f5`, который тоже менял только `write_zip`.

**Release.** `cargo build --offline --locked --release -p rf-app --bin stingerfiles -j 2`
(exit 0, только прежние предупреждения; собрано один раз после исправлений по ревью),
`target\release\stingerfiles.exe` 59 759 104 байт, SHA-256 `FB04845379EBBC1A9C577DBBA43D200C349EACF3A5AF376BEF33DE4C3AA092A2`. Не
установлен; push не делался.

**Не проверено.** Windows 10 (машина на Windows 11); сборка ARM64; внешние распаковщики
(WinRAR/7-Zip) на многоблочном потоке `ParDeflate` (читали только `flate2` и собственные
tar/ZIP-читатели проекта); solid 7z с членами больше 4 МиБ (они идут прежним прямым путём);
память `ParDeflate` на 32 потоках (ограничена `ahead = 2 × threads`, а не размером входа, но
измерена только эта 24-поточная машина); шифруемые архивы с частями через
`write_zip_encrypted_split` (не менялись, последовательны); полная регрессия (отложена до конца
SF-029).

**Следующий шаг.** SF-029-F не начат; полная регрессия и push — в конце SF-029.

## SF-029-F — сортировка больших папок в фоне, группировка по дате и размеру без работы на запись, один разбор запроса на список (2026-12-17)

**Цель.** Перенести в форк применимые upstream-оптимизации `7b7650bc` + `8f5723e4` (кэш
разобранного запроса, ускорение фильтрации), `94234419` (фоновая сортировка больших папок) и
`39a086d2` (оптимизация группировки по дате); сохранить корректность сортировки, выделения,
навигации, поиска, Unicode и обновления содержимого; отбрасывать устаревшие фоновые результаты
при смене папки или критериев сортировки; измерить до/после на синтетических записях в памяти
10 000 / 100 000 / 1 000 000 (без миллионов реальных файлов); проверить отзывчивость GUI, CPU,
RAM; целевые тесты, независимое ревью, документация; полная регрессия — в конце SF-029; только
локальный коммит, без установки и push; SF-029-G не начинать.

**Причины.** Три затраты на больших папках: (1) каждый клик по сортировке перестраивал всё
представление в UI-потоке (upstream `94234419` намерил 130–142 мс на клик сортировки по имени в
папке из 100 000 записей); (2) группировка заново вычисляла контекст «сегодня / эта неделя /
прошлый месяц», разбирала календарную дату и строила `String`-заголовок на каждую запись, а
затем ещё раз стабильно сортировала все записи по группе (upstream `39a086d2`); (3) фильтр
заново разбирал запрос и выделял копию имени в нижнем регистре на каждую запись (upstream
`7b7650bc`, `8f5723e4`).

**Что сделано (адаптация под форк).**
- `crates/rf-core/src/entry.rs`: `Query { query, by_ext, conds }` с
  `Cond::{Patterns(Vec<String>), Text(String)}`. В форке нет условия регулярного выражения,
  поэтому обычный текст остаётся одним условием `Text`, и `;` в имени по-прежнему ищется как
  есть. `Query::new` разбирает слова `ext:` прежним `namefilter`; текст с `*`/`?` становится
  `Patterns`, разделёнными по `;` (с обрезкой пробелов и пропуском пустых), иначе — одним
  свёрнутым `Text`. `with_query(query, f)` хранит последний разобранный `Query` в
  `thread_local! RefCell<Option<Query>>` с ключом по строке запроса; `Filter::accepts`
  использует его для имени и запасной проверки метки. `contains_folded` / `fold_case_into`
  переиспользуют потоковый буфер и сравнивают свёрнутый текст; `glob_ascii` обрабатывает
  `*`/`?` по свёрнутому тексту; `fold_case` обёрнут вокруг `fold_case_into`.
- `crates/rf-app/src/folder_view.rs`: `DayCtx` (сейчас, сегодня, ISO-неделя сегодня, прошлая
  неделя, прошлый месяц) строится один раз на список; `relative_day_in(ms, &DayCtx)`;
  `calendar_parts` / `calendar_rank` / `calendar_label`; `GroupTable` сопоставляет ключ группы с
  id, хранит метки и списки видимых индексов по группам; `group_id` даёт корзины размера форка
  (Boş … Çok büyük), инициалы имён как в форке (заглавная, `i` → `İ`), метки типа из
  `icons::type_label`, «Klasörler» и `(u32::MAX, "Bilinmiyor")` для неизвестных дат.
  `view_from_sorted` заполняет `GroupTable` в порядке сортировки и затем раскладывает группы
  устойчивой сортировкой подсчётом (порядок групп: ранг, затем метка, как раньше) вместо
  повторной стабильной сортировки всех записей; строки и `row_of_vi` не изменились. Доп.
  группировки (`Tag`, `Folder`, `Property`) и правила форка для `Size`/`Name` сохранены; в
  форке нет `compare_strs`/collate в группировке по имени, поэтому сравнение меток осталось
  прежним сравнением кортежей.
- Фоновая сортировка: `SORT_OFF_THREAD_FROM = 20_000`; `sorts_off_thread(len, group, sort)`
  истинно, только когда порядок решают сами записи: без группировки, без доп. группировки и
  без ранговых сортировок (`Tag`, `Path`, `Sync`), которым нужно состояние UI-потока.
  `FolderView` получил `view_task: Option<Task<()>>` и `view_job: u64`. `set_sort` и
  `set_sort_spec` вызывают `rebuild_after_sort(cx)`: кэшированный порядок (`sorted_cache`,
  совпадающий по сортировке, поколению записей и длине) по-прежнему перестраивается
  синхронно; иначе увеличивается `view_job`, клонируются записи, фильтр, сортировка и
  группировка, представление строится в `cx.background_spawn` и устанавливается, только если
  `view_is_wanted(job, view_job, entries_gen, wanted_gen)` (тот же job, те же записи) и
  `view_fits_current` из `try_install_view` (длина, фильтр, сортировка, группировка равны, доп.
  группировки нет). `install_view` увеличивает `view_job` и очищает `view_task`, поэтому любое
  другое представление (навигация, фильтр, группировка, патч наблюдателя, пересортировка по
  размеру, сортировка по свойству, метки, сворачивание) отменяет ожидающий результат. Ниже
  порога и для сортировок, которым нужно состояние UI, остаётся синхронный `rebuild_visible`.
  `SortThen`/потокового состояния upstream в форке нет, они не переносились.
- Тесты: в `entry.rs` `fold_tests::turkish_matching` расширен сравнением `contains_folded` с
  `contains_ignore_case` (16 пар), пустой иглой и переиспользованием буфера; новый
  `fold_tests::each_new_filter_text_is_matched_as_itself` (100 запросов `*.pdf{i}` плюс
  `*.pdf`, `r?por*`, `İŞ*.TXT`, `*.md;*.txt`, `a;b`, `ext:txt`, `*`); в `folder_view.rs` новый
  `sf029f_view_tests`: порядок групп размера/имена/`row_of_vi`, год от новых к старым с
  `Bilinmiyor` в конце, 300 записей через все восемь группировок (порядок сортировки внутри
  группы, счётчики заголовков, строки, `row_of_vi`), правила порога/групп/рангов
  `sorts_off_thread` и защита от устаревших результатов (`view_fits_current`,
  `view_is_wanted`).

**Файлы (2).** `crates/rf-core/src/entry.rs`, `crates/rf-app/src/folder_view.rs`. Временный
модуль замеров `sf029f_bench_tests` удалён перед коммитом (хранится вне репозитория в
`%TEMP%\opencode\SF029F\bench_module.rs`).

**Тесты (2026-12-17, offline, locked).** `cargo test -p rf-core --lib --offline --locked`: 482 прошло, 0 упало. `cargo test -p rf-app
--lib --offline --locked -- folder_view::`: 77 прошло, 0 упало, 2 ignored (включая 5 новых
`sf029f_view_tests` и прежние `calendar_and_extra_groups`, `date_group_tests`,
`filtering_the_sorted_order_matches_a_full_sort`). `cargo check -p rf-app --lib --offline
--locked` exit 0 (только прежние предупреждения; cargo печатает exit 1 из-за прежних
предупреждений `natord`/линтов в stderr). Новое: `fold_tests::turkish_matching` расширен
(16 пар `contains_folded` против `contains_ignore_case`, пустая игла в т. ч. на ASCII-строке,
переиспользование буфера `fold_case_into`) и `fold_tests::each_new_filter_text_is_matched_as_itself`;
`sf029f_view_tests` (порядок/имена/`row_of_vi` для размера, год от новых к старым с
`Bilinmiyor` в конце, 300 записей через все восемь группировок, правила `sorts_off_thread`,
защита от устаревших результатов). Исправление по ревью: `contains_ignore_case` возвращает
true для пустой иглы до ASCII-ветки `windows` (паника на `windows(0)`; прежняя скрытая
ошибка, старый фильтр никогда не передавал пустой текст), покрыто новыми проверками.

**Измерения (2026-12-17, Windows 11 build 26200, Ryzen 9 9900X3D 12C/24T, dev-профиль тестов:
`rf-core` opt-level 2, `rf-app` opt-level 0, один прогон на размер, синтетические записи `Entry`
в памяти 10 000 / 100 000 / 1 000 000, без файлов на диске; «до» = `git archive 9433e2c2`,
«после» = `git archive 9433e2c2` + дифф SF-029-F; полная таблица и условия в `BENCHMARKS.md`).**
Группировка быстрее в 1,5–10×: на 1 000 000 записей Day 8.77 → 3.21 с, Month 7.08 → 3.13 с,
Year 5.26 → 3.15 с, Modified 5.10 → 3.15 с, Created 1.64 → 0.65 с, Size 2.05 → 0.20 с, Name
1.41 → 0.47 с, Type 1.68 → 1.01 с; на 100 000 Day 582 → 232 мс, Size 105 → 14 мс, Name
100 → 34 мс; на 10 000 Day 33.4 → 15.0 мс, Size 9.5 → 1.6 мс. Представление без группировки
(сортировка): Name 119 → 111 мс на 100 000 и 1774 → 1624 мс на 1 000 000, Size 270 → 237 мс,
Modified 160 → 140 мс (2–9 %; на 10 000 в пределах шума). Фильтры: измеримого выигрыша на этом
наборе нет («ş»/«rapor»/«çalış»/«IMG_00»: 100 000 14.7–17.4 → 13.8–16.6 мс, 1 000 000
187–210 → 178–209 мс); обычные текстовые запросы и раньше делали одно свёрнутое сравнение на
имя, и время определяется базовым представлением из отсортированных индексов. Пик рабочего
набора 16.9 → 16.3 МБ (10 000), 41.4 → 35.1 МБ (100 000), 284.9 → 217.4 МБ (1 000 000); CPU
2.89 → 1.48 с и 38.62 → 20.30 с. Отпечатки `visible`, `row_of_vi` и строк (метки, счётчики,
индексы элементов) для 3 сортировок, 8 группировок и 4 фильтров совпали до/после на всех трёх
размерах (45 из 45 строк). Фоновая сортировка: клик по сортировке на ≥ 20 000 записей клонирует
записи в UI-потоке (5.6 мс на 100 000, 57.7 мс на 1 000 000 в dev-профиле) и строит
представление в фоновом исполнителе; время кадров GUI в живом окне не измерялось.

**Ревью.** Один раунд независимого ревью только на чтение (отчёт непустой; у ревьюера не было shell,
поэтому его находки с файлами/строками проверены здесь по коду и HEAD `9433e2c2`, тесты
запущены здесь). Находки и решения: (1) «blocker: тест ждёт `Orta (≤ 128 MB)`, а код
возвращает `Orta (< 128 MB)`» — не подтвердилось: и код, и тест говорят `Orta (< 128 MB)`,
тест проходит; ревьюер читал устаревшую копию. (2) «major: `GroupBy::Name` потерял
locale-сортировку» — не регрессия: в HEAD `group_key` строил тот же заглавный инициал
(`i` → `İ`), а `view_from_sorted` упорядочивал группы обычным кортежем `(u32, String)`; в
форке здесь нет `compare_strs`/collate; отпечатки группировки по имени совпали до/после.
(3) «major: `Msg::View` теряется, когда `View` и `Done` приходят разными порциями канала» —
существовало и в HEAD (`apply`/`apply_soft` в SF-029-F не менялись); гонка лишь теряет
предвычисленное потоком листинга представление и откатывается к `rebuild_visible`, результат
остаётся верным; здесь не менялось (нужно поле ожидающего view с очисткой при старте
листинга; записано как следующий шаг). (4) «`resort_for_sizes` по-прежнему вызывает
`rebuild_visible` напрямую» — было и в HEAD, upstream тоже не менял; при сортировке по
размеру с подсчётом размеров папок каждое обновление размера пересортировывает синхронно;
не менялось (не входит в upstream-патчи; записано как следующий шаг). (5) «перекрывающиеся
фоновые сортировки не прерываются» — как и в upstream: устаревшие результаты отбрасываются
guards, лишний только CPU; не менялось. (6) «`contains_ignore_case` паникует на пустой
ASCII-игле (`windows(0)`)» — подтверждено и исправлено: ранний `return true` для пустой иглы
плюс проверки; в `contains_folded` защита уже была. (7) мелочи: `view_is_wanted(3, 3, 8, 8)`
проверяет равенство поколений записей при равных job (не тривиально); литерал `20_000` в
`apply` был и раньше; тесты на разделение `Msg::View`/`Done` и на реальные тайминги фоновой
задачи не добавлялись (прежний потоковый код не трогался).

**Release.** `cargo build --offline --locked --release -p rf-app --bin stingerfiles -j 2`
(exit 0, только прежние предупреждения; собрано один раз на финальном коде),
`target\release\stingerfiles.exe` 59 814 400 байт, SHA-256
`0C05B91F660D15EB8E1C7CBEABBE7B62088CC01183B4CB0EEAB32999A4B23176`. Не установлен; push не
делался.

**Не проверено.** Тайминги Release-профиля; время кадров GUI в живом окне (измерялись только
`compute_view` и клонирование, защита фоновой сортировки покрыта юнит-тестами); шаблонные и
`ext:`-запросы фильтра в замере; Windows 10; ARM64; полная регрессия (отложена до конца
SF-029); внешние распаковщики (WinRAR, 7-Zip) на новых архивах SF-029-E (AES ZIP, solid 7z,
TAR.GZ, большой ZIP) — проверить при приёмке SF-029.

**Следующий шаг.** Полная регрессия в конце SF-029 (включая `rf-archive --test-threads=1`),
проверка архивов SF-029-E в WinRAR/7-Zip, push. SF-029-G не начат.

## SF-029-G — выборочный перенос исправлений upstream gpui-pre-windows: мёртвый HWND, колбэки во время задачи, предел поверхности 16384 px, hit-test в задаче, выбор GPU (2026-12-17)

**Цель.** Перенести в `vendor/gpui-pre-windows` только применимые исправления upstream, которые
upstream rustyfiles подтянул обновлениями `Cargo.toml` (`2bb411e2` → gpui `0ee82fd`, `3abb14f7`
→ `0bb926b`, `96e5bb92` → `ab57f3e`, `98b88934` → `ccd515f`, `57cc3dba` → `6b02490`, `b448646d`
→ `e377495`; база вендора `3386e2b5`, upstream main `6b024903`), не обновляя GPUI целиком;
сохранить гибридный рендерер SF-007, однопроходное чтение CF_HDROP, Mica Alt и дизайн Stinger;
проверить «window not found», невалидный HWND, закрытие всплывающих меню, DPI, несколько
мониторов, стабильность отрисовки; без новых зависимостей и изменений `Cargo.lock`; целевые
тесты, независимое ревью, документация, локальный коммит; без установки и push; полная приёмка
SF-029 — отдельно.

**Что сделано.**
- `vendor/gpui-pre-windows/src/direct_manipulation.rs` (`ccd515f`): `Drop` вызывает
  `Deactivate` только при `IsWindow` — у закрытого окна хэндл уже мёртв, и каждое закрытое окно
  писало в лог «Invalid window handle» (rustyfiles issue 2336).
- `vendor/gpui-pre-windows/src/directx_devices.rs` (`0bb926b`, `6b02490`): отсутствие
  отладочного интерфейса DXGI (не установлены «Графические средства» Windows) проверяется
  через `is_ok()` и пишется в лог как info, а не ошибка; `user_gpu_preference()` читает
  `HKCU\Software\Microsoft\DirectX\UserGpuPreferences` для пути программы,
  `gpu_preference_of()` разбирает `GpuPreference=N;`, `adapters_in_order()` при выбранном
  пользователем GPU сохраняет порядок DXGI, иначе поднимает первым адаптер, к которому
  подключён основной монитор; `get_hardware_adapter` перебирает этот порядок; новый юнит-тест
  `gpu_preference_tests::the_preference_is_read_from_windows_value`.
- `vendor/gpui-pre-windows/src/events.rs` (`0bb926b`, `0ee82fd`, `ab57f3e`): колбэки moved и
  resize пропускаются, пока `reentry::in_task()` (отложенная доставка в конце задачи через
  `note_bounds`/`handle_replay_bounds`); hit-test во время задачи отвечает по
  `WindowsWindowState::last_control_area` (последний ответ вне задачи) вместо заимствования
  приложения; паника при потере устройства печатает всю цепочку anyhow (`{err:#}`).
- `vendor/gpui-pre-windows/src/window.rs` (`ab57f3e`): поле
  `last_control_area: Cell<Option<WindowControlArea>>` и инициализация `Cell::new(None)`;
  правки SF-007 по CF_HDROP не тронуты.
- `vendor/gpui-pre-windows/src/directx_renderer.rs` (`0ee82fd`): `resize` ограничивает ширину и
  высоту значением `MAX_SIDE = 16384` (предел стороны поверхности Direct3D 11; rustyfiles
  issue 2394).
- `vendor/gpui-pre-windows/src/platform.rs` (`0ee82fd`): паника при потере устройства печатает
  `{err:#}`.
- `vendor/gpui-pre-windows/Cargo.toml` (`6b02490`): в features крейта windows добавлен
  `"Win32_System_Registry"` (единственная правка манифеста; `Cargo.toml.orig` — справочная
  копия, cargo её не использует, не менялась).
- `vendor/gpui-pre-windows/FORK.md`: раздел со списком перенесённых upstream-коммитов.

**Что не перенесено.** `e377495` (autohint + дополнения DirectWrite; добавляет зависимости
skrifa/zeno — AGENTS.md запрещает новые зависимости без согласования; для перечисленных
исправлений стабильности не требуется). `2db16da` (подсказка правой кнопки при перетаскивании)
уже была в базе вендора. Закрытие всплывающих меню в форке идёт через `remove_window`/`drop` и
не менялось; строка «window not found» в вендоре и крейтах не найдена; обработчик DPI меняет
только `SetWindowPos`, и отложенный `WM_SIZE` в конце задачи подхватывает новые размеры.

**Тесты.** `cargo test -p gpui-pre-windows --lib --offline --locked`: 38 прошло, 1 упало —
`keyboard::tests::test_keyboard_mapper` падает на `keyboard.rs:344` (`ctrl+;` даёт `$` на
раскладке этой машины); воспроизведено так же на чистом HEAD с отложенными правками вендора, а
`keyboard.rs` не менялся относительно базы upstream `3386e2b5` — прежняя ошибка, не трогалась.
Новый `directx_devices::gpu_preference_tests::the_preference_is_read_from_windows_value` прошёл
(отдельным запуском: 1 прошёл, 38 отфильтровано). `cargo check -p gpui-pre-windows --offline
--locked` exit 0 (только прежние предупреждения `natord` и `windows-registry`). `cargo check -p
rf-app --lib --offline --locked` exit 0 (22 прежних предупреждения). `Cargo.lock` не изменён
(`git diff -- Cargo.lock` пуст).

**Ревью.** Один раунд независимого ревью только на чтение (отчёт непустой; у ревьюера не было shell,
поэтому он читал файлы и сверял с upstream-коммитами через GitHub; хунки диффа перепроверены
здесь по клону upstream). Блокирующих находок и находок «надо исправить» нет. Проверено: все
хунки совпадают с upstream `ccd515f`, `0bb926b`, `0ee82fd`, `ab57f3e`, `6b02490`; `e377495` не
включён; новых зависимостей нет; логика hit-test вне задачи сохраняет базовое поведение;
ограничение `MAX_SIDE` используется для `ResizeBuffers`, `recreate_resources` и хранимого
размера; отложенная доставка `reentry` доводит пропущенные колбэки; правки SF-007 по CF_HDROP
не тронуты; `Win32_System_Registry` и сигнатуры windows 0.62 верны. Мелочи/info (всё как в
upstream или было раньше, не менялось): краевые случаи с префиксом `\\?\` и буфером реестра
в 256 `u16`, регистрозависимый разбор `GpuPreference=` с первым совпадением, гонка
переиспользования HWND в `Drop`, устаревший ответ hit-test во время задачи, `Cargo.toml.orig`
не обновлён (cargo его не использует), нет юнит-тестов на `adapters_in_order`, чтение реестра,
ограничение размера и fallback hit-test, прежний `note_bounds` для свёрнутого окна. Замечание
ревьюера, что в `CUSTOMIZATIONS.md` всё ещё написано «SF-029-G not started», — состояние до
правки; этот раздел и есть обновление.

**Release.** `cargo build --offline --locked --release -p rf-app --bin stingerfiles -j 2` (exit 0,
только прежние предупреждения; собрано один раз на финальном коде),
`target\release\stingerfiles.exe` 59 800 576 байт, SHA-256
`3AA4E88C3A46C5E10D992BD9079BE983D57D28E7C2DC008B521F0E9CCB4213D5`. Не установлен; push не
делался.

**Не проверено.** Поведение исправлений в живом окне: новая сборка не запускалась в окне
(запущенный экземпляр пользователя не трогался); `Deactivate` на закрытом окне, hit-test во
время долгой задачи, окно больше 16384 px, сообщение паники при потере устройства, выбор GPU
по предпочтению / адаптеру основного монитора на гибридном ноутбуке и в мультимониторной
конфигурации, смена DPI и закрытие всплывающих меню в живом окне не проверялись; нет теста на
`adapters_in_order` и само чтение реестра (только парсер `GpuPreference=`); Windows 10; ARM64;
полная регрессия (отложена до конца SF-029); внешние распаковщики (WinRAR, 7-Zip) на архивах
SF-029-E.

**Следующий шаг.** Полная регрессия в конце SF-029 (включая `rf-archive --test-threads=1`),
проверка архивов SF-029-E в WinRAR/7-Zip, push.

## SF-029 — итоговая автоматическая приёмка A–G на `7e8cc0cf` (2026-12-17, локально)

Цель: итоговая автоматическая приёмка SF-029-A…G перед решением об установке. Риск: HIGH
(регрессия, совместимость архивов, GUI, файловые операции, отказ копирования в себя).
Ревизия: ветка `stinger/main`, HEAD `7e8cc0cf` («GPUI fixes for dead handles, tasks, big windows
and GPU choice»), рабочее дерево чистое. Проверяемая Release-сборка:
`target\release\stingerfiles.exe` 59 800 576 байт, SHA-256
`3AA4E88C3A46C5E10D992BD9079BE983D57D28E7C2DC008B521F0E9CCB4213D5` (собрана один раз на
финальном коде в SF-029-G; при приёмке не пересобиралась). `target\release\directlook.exe` был
устаревшим (14.12, 42 031 104 байт) и пересобран без изменений кода командой `cargo build
--offline --locked --release -p rf-app --bin directlook -j 2` (exit 0, около 5,5 мин;
42 111 488 байт, 2026-12-17 11:29) для той же установки; живая проверка DirectLook ниже
запускала уже этот бинарник. `rustyfiles_dialog.dll` (501 760 байт) и
`rustyfiles-shellguard.exe` (532 480 байт) не пересобирались и в живом диалоге не проверялись.
Установленная копия в `%LOCALAPPDATA%\Programs\Stinger Files` (старая сборка, 60 254 720 байт)
не запускалась, не активировалась и не закрывалась; процессы пользователя (stingerfiles.exe
18860, directlook.exe 3168, stinger-monitor.exe 8408) проверены неизменными после каждого
сценария. Все GUI-прогоны — на изолированных профилях
`%TEMP%\opencode\SF029-acceptance\gui\cases\<case>` (`RUSTYFILES_CONFIG_DIR`,
`RUSTYFILES_MULTI_INSTANCE=1`, `RUSTYFILES_INSTANCE=<case>`, `RUSTYFILES_NO_DOCK=1`,
`RUSTYFILES_NO_INDEX=1`; язык `en`, `transfer_progress = "card"`, `fast_file_ops = true` если не
указано иное, `copy_speed_limit = 2` для передач) и только на синтетических данных. Логи:
`%TEMP%\opencode\SF029-acceptance\` (`regression-workspace.log`, `regression-archive-single.log`,
`archives_check.log`, `solid7z_check3.log`, `gui\*.log`). Бенчмарки не повторялись.

**1. Полная регрессия.** `cargo test --workspace --offline --locked -j 4` (лог
`regression-workspace.log`, exit 101): gpustress 0; rf-app lib 1367 passed / 0 failed / 19
ignored (бинарники directlook и stingerfiles — 0 тестов); rf-archive 110 / 0 / 4; rf-convert
9 / 0 / 1; rf-core 482 / 0 / 0; rf-dialog 15 / 0 / 0; rf-elevate 6 / 0 / 0; rf-jxl 10 / 0 / 0 +
roundtrip 11 / 0 / 1; rf-nearby 11 / 0 / 0 + loopback 8 / 0 / 0; rf-player 1 / 0 / 0 + convert 4,
player 6, present 4, source 6; rf-shellguard 289 / 0 / 0 (main 0) + dryrun_proof 11, real_escape 5,
real_link 2, real_procs 14, tb_static 5; rf-win lib 2614 passed / 3 failed / 44 ignored (2661
тест; один отфильтрованный тест 1 passed / 2660 filtered out). Все 3 падения — известные
environmental, воспроизведённые ранее на чистом HEAD `d3e47182`: `default_fm::tests::
enable_disable_in_scratch_key` (default_fm.rs:372, `assertion failed: is_enabled(&root)`),
`dock::island::tests::a_popup_made_from_a_framed_window_has_no_frame_left` (island.rs:299,
DWM rounded rect (960,720,1266,966) против (640,480,844,644)) и `look::pdf::tests::
renders_a_page` (pdf.rs:139, (560,280) против (400,200)). Новых падений нет. `cargo test -p
rf-archive --lib --offline --locked -- --test-threads=1`: exit 0, 110 passed / 0 failed / 4
ignored, 12.55 с (`regression-archive-single.log`). Тесты вендора GPUI уже выполнялись в
SF-029-G (38 прошло, 1 прежнее падение `keyboard::tests::test_keyboard_mapper`).

**2. Архивы в 7-Zip и WinRAR** (`archives_check.py`, `solid7z_check3.py`; эталоны: дерево
`data\aes` `a88de683…54dc` 10 000 файлов 60 000 000 Б; `data\big.bin` `efb59d45…9097c`
100 663 296 Б; `data\targz.txt` `4db0d0c8…e08720`; дерево `data\solid` `2be5562d…e385` 5 000
файлов 20 000 000 Б). `aes.zip` (AES-256, пароль): `7z t` rc 0 3.3 с, `7z x` rc 0 6.9 с → дерево
MATCH; WinRAR `t` rc 0 8.4 с, `x` rc 0 14.8 с → MATCH (10 000 файлов). `big.zip`: `7z t`/`x`
rc 0 0.1 с → MATCH; WinRAR `t`/`x` rc 0 0.3 с → MATCH. `targz.tar.gz`: `7z t` rc 0 0.2 с, `7z x`
rc 0 0.2 с даёт `targz.tar` (100 664 832 Б; двухшаговая распаковка 7-Zip, строка «MISMATCH
None» в логе скрипта — лишь отсутствие конечного файла после одного шага), распаковка
внутреннего `targz.tar` через 7z даёт `targz.txt` SHA-256 `4DB0D0C8…E08720` MATCH; WinRAR
`t`/`x` rc 0 0.3 с → `targz.txt` MATCH сразу. Solid 7z, записанный движком SF-029-E
(`bench\prepared.7z`, 148 985 Б, метаданные 7-Zip `Method = LZMA2:20`, `Solid = +`, `Blocks = 1`,
5 000 файлов 20 000 000 Б; в `out-after` не сохранялся, проверялся напрямую): `7z t` rc 0 0.0 с,
`7z x` rc 0 1.7 с → дерево MATCH; WinRAR `t` rc 0 0.2 с, WinRAR `x` rc 0 **986.3 с (≈16 мин)** →
дерево MATCH (5 000 файлов). Первая попытка распаковки WinRAR с таймаутами 240 с и 600 с
упиралась в TIMEOUT и была частичной (1 195 файлов, 4 776 000 Б); WinRAR открывает solid 7z и
распаковывает его корректно, но очень медленно, 7-Zip — быстро. Деревья сверялись по SHA-256
каждого файла.

**3. GUI-приёмка** (обвязка `gui\sfacc.py`, `gui\transfer.py`, сценарии `gui\scenario_*.py`;
каждый сценарий завершился exit 0 через WM_CLOSE, сценарий трея — через
`PostThreadMessage(WM_QUIT)`, тестовых процессов не осталось, PID пользователя не менялись,
строк panic/borrow/access-violation в `app.err` и логах профиля нет):

- Smoke (`smoke.log`): запуск, заголовок `smoke - Stinger Files`; OCR видит apple.txt,
  notes.txt, solid.7z, real.zip (трасса `live: listed N entries` в этом прогоне не появилась,
  поэтому наличие элементов подтверждено OCR, а не трассой). Ctrl+T → новая вкладка
  `Home - Stinger Files`; Ctrl+W → снова `smoke - Stinger Files`. Сортировка через палитру:
  «sort by name, z to a» → dates, cherry, banana, apple (y 580 / 625 / 715 / 760); «a to z» →
  apple, banana, cherry, dates (310 / 355 / 445 / 490). Fluent-меню на `one.zip` (клавиша Apps):
  попап за 1.98 с, OCR «Open in new tab Extract Open in new window Open with Copy item path
  Compress Tags WinRAR Text Utils Pack Ctrl+Shift+C Open with Sublime Text • Show more options»;
  Esc закрывает попап. Классическое меню (кейс `smoke-classic`, `always_classic = true`):
  нативное меню `#32768` с WinRAR, Notepad++, EmEditor, Open with Sublime Text, Text Utils
  Pack, Extract here/smartly/to folder/Extract to…, Compress to ZIP/7z и др. (смешанные
  RU/EN-подписи); Esc закрывает.
- Буфер обмена (`clip.log`, 7 000 элементов): Ctrl+A → OCR «7000 items selected»; попап по Apps
  за 1.242 с, Esc закрывает; отзывчивость UI в среднем 0.09 мс на 50 замерах, пропусков 0.
  Ctrl+C трёх файлов → CF_HDROP с file1/2/3.txt за 244 мс; Ctrl+V в другую папку → 3 файла за
  1 045 мс, все SHA-256 идентичны источникам.
- Архивы (`archive.log`): Enter на `real.zip` → OCR alpha.txt и «2 items»; `solid.7z` → папка
  «solid», «1 item»; `targz.tar.gz` → `targz.txt` «1 item 96.0 MB»; `big.zip` → `big.bin`
  «1 item 96.0 MB»; `aes.zip` → запрос пароля «Password — aes.zip … This archive is password
  protected.» (Esc не закрыл экран, заголовок остался `aes.zip - Stinger Files`, зависания нет).
  Распаковка `solid.7z` через Fluent-меню: Extract → подменю (Extract here / Extract smartly /
  Extract to folder: solid\ / Extract...) → «Extract...» → диалог «Extract archive»,
  «Extraction mode», Browse, Extract, Cancel; в поле назначения введён путь
  `…\gui\fixtures\extract_target`; Extract → 100 файлов в `extract_target\solid\solid\…`
  (папка `solid` внутри выбранной папки назначения: Extract to… с путём создаёт назначение и
  распаковывает корневую папку архива), побайтно совпадает с эталоном 7-Zip `_ref_solid`
  (хеш дерева `5a03ec62…1c08` MATCH); заголовок вернулся к `smoke - Stinger Files`.
- DirectLook (`directlook.log`, `directlook_enabled = true`): Space на `notes.txt` запускает
  `target\release\directlook.exe --msg "\u0001dl:toggle|…\smoke\notes.txt"` (PID 21132), окно
  `Zed::Window` «notes.txt» видимо; Esc закрывает DirectLook (процесс завершается), приложение
  живо; штатный WM_CLOSE — exit 0, DirectLook уже завершён; directlook пользователя 3168 не
  затронут.
- Трей (`tray.log`, `run_in_background = true`): окно открыто; после WM_CLOSE процесс жив
  через 3 с и 5 с, видимых окон нет; `PostThreadMessage(thread, WM_QUIT)` → код выхода 0 в
  течение 15 с; хвостов нет.
- Move + Undo (`move.log`): две панели, палитра «move to other» → dst 128/128 SHA-256
  идентичны источнику, источник удалён, журналов/jobs/.rfpart нет; отзывчивость UI n=50
  missed=0 avg 0.08 мс p95 0.15 max 0.5. Палитра «undo» → src 128/128 идентичны исходному,
  dst удалён, журналов/jobs/.rfpart нет; отзывчивость n=50 avg 0.08 p95 0.14 max 0.27.
- Cancel (`cancel.log`): прогон 1 не является тестом отмены (слово «cancel» распознано в
  заголовке окна «cancel - Stinger Files» в верхней панели, клик не попал в кнопку, копия
  успела завершиться 128/128). Прогон 2 (фильтр OCR ограничен правым нижним углом карточки
  y > 950, x > 1400; кнопка всё равно не распознана, клик по резервным координатам
  (1597, 1016)): в середине журнал `21320-1797482317494-0.jrn4` 8 301 Б, скопировано 32; после
  клика приложение живо, dst 35 из 128 файлов, все 35 идентичны источнику, src 128 цел,
  .rfpart/лишних файлов/журналов/jobs нет; отзывчивость после отмены n=49 missed=0 avg 0.08
  p95 0.15 max 0.23. Отмена подтверждена: копия остановилась на 35 < 128.
- Падение → Resume → Undo (`resume1.log`, `resume2.log`): копия 128 × 256 КиБ случайных файлов
  с лимитом 2 МБ/с; в середине журнал `22908-1797482380025-0.jrn4` 8 300 Б, скопировано 32,
  записи `{B:1, D:1, N:1, U:1, J:128, P:1, T:1, X:32, F:16}` (16 завершённых); отзывчивость UI
  при копировании n=144 missed=0 avg 0.59 мс p95 0.92 max 3.01; во время копии открыт Status
  Center, OCR «Status Center … Copying: source → target 64% • 3.47 MB/s • ~3 s left
  sample-44.bin Clear completed»; после 3 с замера отзывчивости скопировано 96, журнал на
  месте; тестовый процесс (PID 22908) убит для имитации падения: журнал сохранён 16 236 Б, в
  dst 96 файлов, .rfpart нет. Перезапуск на том же профиле: промпт OCR «A copy was cut off
  source → target 80 / 128 files done … Carry on where it stopped? Files already done are
  checked against their sources again; partly copied ones are copied again. Resume … Discard
  Later»; кнопка Resume найдена OCR в (738.5, 735.5); клик → копирование продолжилось
  («Copying: source → target sample-72.bin 8.00 MB / 12.0 MB 3.20 MB/s • ~1 s left»),
  отзывчивость n=146 missed=0 avg 0.23 p95 0.69 max 2.85; итог dst 128/128 идентичны
  источнику, src 128, .rfpart/лишних файлов/журналов/jobs нет. Палитра «undo» → 1.5 с: dst
  удалён, target пуст, src 128/128 SHA-256 равны хешам, снятым до копии, журналов/jobs/.rfpart
  нет; отзывчивость n=73 missed=0 avg 0.2 p95 0.67 max 1.98. (Более ранняя попытка фазы 2
  кликнула слово «resume» в заголовке окна в (1345.5, 99.5) вместо кнопки диалога и штатно
  закрыла окно; незавершённый журнал сохранился, и при следующем запуске промпт появился
  снова.)
- Отказ копирования в себя (`selfcopy-*.log`, синтетика `scratch\src\file.txt` 16 Б и пустая
  `scratch\src\sub`; две панели, палитра «copy to other» / «move to other»):

| вариант | назначение | источник | движок | результат |
|---|---|---|---|---|
| local-copy | `C:\…\scratch\src\sub` | `C:\…\scratch\src` | fastcopy | отказ: карточка и Status Center «Error. src cannot be copied or moved into itself or into one of its own subfolders. Nothing was changed.»; ФС не изменилась |
| local-move | то же | то же | fastcopy | отказ («Moving: src → sub Error. …»); ФС не изменилась |
| local-copy-shell | то же | то же | Shell (`fast_file_ops = false`) | отказ; ФС не изменилась |
| junction-copy | `…\cases\selfcopy\link` (junction → `scratch\src\sub`) | `C:\…\scratch\src` | fastcopy | отказ (разрешено через junction); ФС не изменилась |
| subst-dest | `Q:\src\sub` (`subst Q: scratch`) | `C:\…\scratch\src` | fastcopy | отказ (разрешено через subst); ФС не изменилась |
| subst-both | `Q:\src\sub` | `Q:\src` | fastcopy | отказ; ФС не изменилась |
| unc-both | `\\localhost\C$\…\scratch\src\sub` | `\\localhost\C$\…\scratch\src` | fastcopy | отказ; ФС не изменилась |
| mapped-unc | `Q:\…\scratch\src\sub` (`net use Q: \\localhost\C$`) | `\\localhost\C$\…\scratch\src` | fastcopy | отказ (mapped-диск против его UNC-шары); ФС не изменилась |
| unc-dest | `\\localhost\C$\…\scratch\src\sub` | `C:\…\scratch\src` | fastcopy | **отказа нет**: «Copying: src → sub Completed»; созданы `src\sub\src\file.txt` (16 Б, идентичен) и `src\sub\src\sub\`; источник цел; только один уровень, рекурсии нет |
| mapped-local | `Q:\…\scratch\src\sub` (`net use Q: \\localhost\C$`) | `C:\…\scratch\src` | fastcopy | **отказа нет**: «Copying: src → sub Completed»; та же копия одного уровня `src\sub\src\{file.txt, sub\}`; источник цел |

Все варианты завершились exit 0; при отказе журнал/jobs/.rfpart не создавались; временный `Q:`
(subst или `net use`) удалялся в каждом прогоне (вывод `subst` пуст, список `net use` пуст
после), тестовых хвостов нет. В двух вариантах без отказа копия конечна (один уровень; план
строится до записи) и ничего не потеряно, но это пропущенный отказ: `resolved()` в
`rf-win/src/fileops.rs` опирается на `std::fs::canonicalize`, который локальный путь диска
превращает в `\\?\C:\…`, а сетевую запись (`\\localhost\C$…` или mapped-диск на неё) — в
`\\?\UNC\localhost\C$\…`, поэтому `name_inside` сравнивает разные префиксы. Смешение
локального диска с UNC-админ-шарой / mapped-диском для той же папки — единственная из
проверенных комбинаций без отказа. В ходе приёмки не исправлялось (это изменило бы принятую
Release-сборку); идея продолжения: сравнивать источник с самым длинным существующим предком
назначения по тому и файловому индексу либо нормализовать
`\\?\UNC\<эта-машина>\<X>$\…` в `\\?\<X>:\…` в `resolved()`.

**Наблюдения и ограничения.** (a) При штатном закрытии в нескольких кейсах в `app.err` на
выключении пишутся `ERROR … Недопустимый дескриптор окна. (0x80070578)` /
`handling active status change for window WindowId(…): window not found` / `failed to get
window placement: …` (локализованный текст «invalid window handle»): archive, clip, smoke,
smoke-classic, selfcopy; код выхода 0, падения и хвостов нет, на тесты не влияет;
английская строка «Invalid window handle» от `Deactivate`, которую убирает SF-029-G, не
появлялась — это отдельная строка лога при закрытии, не исследовалась. (b) Кнопка Cancel на
карточке не распознаётся OCR (клик по координатам). (c) Трасса `live: listed N entries` в
smoke не появилась (элементы подтверждены OCR). (d) Запрос пароля `aes.zip` остался открыт
после Esc (зависания нет; приложение позже закрылось с exit 0). (e) Extract to… с введённым
путём создаёт папку назначения и распаковывает корневую папку архива внутрь неё
(`extract_target\solid\solid\…`). (f) Распаковка WinRAR 5 000-файлового solid 7z заняла
986.3 с (7-Zip — 1.7 с); деревья совпали. (g) 3 падения тестов rf-win — прежние
environmental (см. п. 1). (h) Не проверялись: Windows 10, ARM64, macOS, живые диалоги
Open/Save `rustyfiles_dialog.dll`, поведение установленного артефакта (ничего не
устанавливалось); две комбинации записи пути при самокопировании остаются без отказа.

**Следующий шаг.** Решение пользователя: push `origin stinger/main` (и для стабильной версии —
тег `v1.1.3-stinger.N` и GitHub Release по AGENTS.md); установка через
`scripts\install-stinger.ps1` после проверки бэкапа/отката; при желании — SF-029-H для отказа
при смешении локального диска с UNC / mapped-диском.

## SF-029-H — отказ самокопирования через локальные админ-шары и mapped-диски; закрытые окна не трогаются при выходе; финальная стабилизация (2026-12-18, локально)

Цель: закрыть замечания после приёмки SF-029 (`fd874731`, код `7e8cc0cf`). Риск: HIGH (файловые операции/отказ копирования, многопоточность вендора GPUI, GUI). Ревизия: ветка `stinger/main`, HEAD `fd874731`, рабочее дерево чистое до изменений; новых зависимостей, изменений `Cargo.lock`, `cargo fmt` и workflow нет.

**1. Самокопирование в собственную подпапку через локальную админ-шару / mapped-диск.**
Причина: `fileops::plain_key` сравнивал только написание имён, а `resolved()` опирается на `fs::canonicalize`, который `C:\…` превращает в `\\?\C:\…`, а сетевую запись (`\\localhost\C$…` или mapped-диск на неё → `\\?\UNC\localhost\C$\…`) — в другой префикс, поэтому `name_inside`/`lands_inside` видели две разные папки. В приёмке копия не отклонялась и делала один уровень `src\sub\src` (конечно, ничего не терялось).
Исправление (`crates/rf-win/src/fileops.rs`): `local_servers()` (localhost, 127.0.0.1, `COMPUTERNAME`, `COMPUTERNAME.USERDNSDOMAIN`) и `local_admin_share()`, переводящая `\\<локальный сервер>\<X>$\rest` в `x:\rest` (другой сервер, другая буква диска или обычное имя шары не трогаются), вызывается из `plain_key` после снятия `\\?\`/`\\?\UNC\`; `resolved()` не менялся. Ложных отказов нет: другой диск, сосед `C:\ab` vs `C:\a`, `\\nas\C$` другой машины, обычная шара, родительская папка и файл в свою папку по-прежнему разрешены.
Тесты: `fileops::tests::a_local_folder_is_known_through_its_admin_share` и `fileops::tests::a_folder_into_itself_is_refused_through_a_share_or_mapped_drive` (временный `net use <свободная буква> \\localhost\C$ /persistent:no`, пропуск занятых букв по выводу `net use`, снятие маппинга и временной папки через `Drop`-guard).
Доказательства (2026-12-18): `cargo test -p rf-win --lib --offline --locked fileops::` — 10 passed / 0 failed / 2 ignored (общая команда завершается с кодом 1 из-за прежних предупреждений `E0133` в `dnd.rs`). GUI `scenario_selfcopy.py` на изолированных профилях и синтетическом `scratch\src\file.txt`: `unc-dest`, `mapped-local`, `unc-both`, `mapped-unc`, `junction-copy` — отказ, Status Center «Error. src cannot be copied or moved into itself or into one of its own subfolders.», ФС не изменилась (`src\`, `src\file.txt`, `src\sub\`), журналов/jobs/.rfpart нет, exit 0, строк Error в `app.err` нет, `Q:` снят.

**2. `ERROR … 0x80070578` при закрытии окна.**
Причина: `WM_DESTROY` уничтожал HWND, пока им ещё пользовались: поток vsync вызывал `RedrawWindow` по дескриптору из списка отслеживаемых окон; асинхронные задачи из оконных сообщений (`handle_activate_msg` active-status → `bounds_changed` → `mouse_position`/`GetWindowPlacement`, `report_visibility`, `toggle_fullscreen`, `resize`, `activate`, `request_attention`) выполнялись после `WM_DESTROY`; `close_one_window` делал `unwrap` на уже удалённом дескрипторе; `WindowsDispatcher::dispatch` писал лог о неудачном `PostMessageW` для уже несуществующего окна. (Исправление `Deactivate` в SF-029-G убрало другую строку «Invalid window handle»; эта — отдельная.)
Исправление (вендор `gpui-pre-windows`, без обновления крейта, `FORK.md` обновлён): `WindowsWindowState.closed: Cell<bool>` выставляется в `WM_DESTROY` и `Drop`; шесть асинхронных задач и `handle_activate_msg` выходят при `closed`; окно удаляется из списка в `handle_destroy_msg` (`platform::untrack_window`; `TrackedWindowList` передаётся как `Weak` в `WindowCreationInfo`/`WindowCreateContext`); vsync проверяет `IsWindow` перед `RedrawWindow` и перед логом ошибки; `close_one_window` идемпотентен; диспетчер сбрасывает `wake_posted` при неудачном `PostMessageW` и пишет лог только пока `IsWindow`. Временное изменение логирования в `lib.rs` откачено; изменены только `vendor/gpui-pre-windows/src/{platform,window,events,dispatcher}.rs` и `FORK.md`.
Доказательства: `cargo check -p gpui-pre-windows --offline --locked` — Finished OK. Debug-сборка: `scenario_close.py` (обычное закрытие и Fluent-меню + Esc + закрытие), `scenario_smoke.py` (`ok True`), `scenario_archive.py`, `scenario_pw.py`, кейсы selfcopy — exit 0, в `app.err` нет строк `ERROR` (только `WARN ui_stall`), в `log_hits` нет panic/borrow.

**3. Диалог пароля и Esc.** Код: `archive_view::ask_password` → `prompt::show_secret` → внутриоконный `DialogView`, корневой `.on_key_down` закрывает по `"escape"` (у `show_windowed` своё окно). `scenario_pw.py` на `aes.zip`: запрос «Password — aes.zip … This archive is password protected.» виден; Esc закрывает диалог (поля пароля/OK после нет); остаётся вид архива `aes.zip - Stinger Files` с сообщением «This archive is password protected. Couldn't open folder» (сообщение самого просмотра, не открытый запрос); exit 0, `log_hits` пуст. Замечание приёмки (d) относилось к этому сообщению, а не к открытому запросу.

**4. `solid\solid` при распаковке.** Так и задумано: режим по умолчанию 0 «Own folder» (`Kendi klasörü`) в диалоге распаковки — это `ExtractTo::NamedInto(dir)` → `rf_archive::named_dir` (новая папка = имя архива без расширения, например `solid`), а корневая папка архива `solid\` распаковывается внутрь неё, отсюда `extract_target\solid\solid\…`; режим 1 «Directly» = `Into`; режим 2 «Smart» = `SmartInto`/`smart_dest`/`single_root` избегает двойной вложенности, когда в архиве одна корневая папка; подменю «Extract to folder: solid\» = `ExtractTo::Named` (`smart_extract_dir`). Вложенность соответствует выбранному режиму; поведение не менялось. Только UX-замечание: подпись «Own folder» читается неоднозначно для архива, чья корневая папка называется так же, как файл.

**5. WinRAR на маленьких solid 7z.** Писатель SF-029-E сравнён с писателем до SF-029-E (`1fb4f07b`) на 200 текстовых файлах по 4 000 Б: `old.7z` и `new.7z` побайтно идентичны (4 982 Б, SHA-256 `57476CDD…5637`, `Method = LZMA2:20`, `Solid = +`, `Blocks = 1`); SF-029-E изменил только распаковку (и zip/targz), не `write_7z`/`SZ`. WinRAR 7.23.0 `x -ibck -inul -y` (таймаут 120 с): `old.7z` 25.56 с, `new.7z` 33.39 с, solid-архив самого 7-Zip (`7z a -t7z -ms=on -mx=1`, `7z.7z`, 4 885 Б, `LZMA2:18`) 24.9 с (повтор 26.57 с), non-solid архив 7-Zip (`-ms=off`, 133 211 Б) 32.05 с, однофайловый архив 7-Zip 0.1 с; `7z x` на всех 0.08–0.09 с; везде rc 0, 200 файлов, деревья совпадают с эталоном. WinRAR медлителен на 7z с множеством мелких файлов независимо от писателя и флага solid; к SF-029-E отношения не имеет. (Скрипты/данные: `%TEMP%\opencode\SF029H\solid\`; временный пример удалён из репозитория.)

**Ревью.** Независимое read-only ревью, раунд 1 (`stinger-reviewer`, непустой отчёт) по всему диффу: дефектов в `local_admin_share`, ложных отказов нет; `closed` только в UI-потоке; порядок блокировок OK; других оконных асинхронных задач не пропущено; `SendMessageW` в `handle_gpu_device_lost`/`switch_backend` по снимкам дескрипторов — прежний код, не менялся. Замечания исправлены: сброс `wake_posted` в диспетчере; гигиена теста (пропуск занятых букв, `Drop`-guard для временной папки и маппинга). Проверено и не является дефектом: `.ok()` в `platform.rs:581` (`RedrawWindow` возвращает `windows_core::BOOL`, `BOOL::ok() -> Result<()>`, `cargo check` OK). Оставлено как есть: vsync держит read-lock на время `RedrawWindow` (латентно; `RDW_INVALIDATE` не шлёт сообщения синхронно); нижний регистр `\\?\unc\` не нормализуется; FQDN только через `USERDNSDOMAIN`. Раунд 2 (инкрементальный, `stinger-reviewer`, непустой отчёт, read-only, без shell — чтение файлов): порядок сброса в диспетчере (парность Release/AcqRel, более новый флаг не теряется) и гигиена теста (порядок guard'ов, чужой маппинг не удаляется, разбор `net use` не зависит от локали) — дефектов не найдено. Документация на момент ревью ещё не была написана; это она.

**Release.** `cargo build --offline --locked --release -p rf-app --bin stingerfiles --bin directlook -j 2` (собрано один раз на финальном коде, только прежние предупреждения): `target\release\stingerfiles.exe` 59 676 160 байт, SHA-256 `1A32A6320E366732C62F7807EFA0BA666427BDD8C45122FC3EE8B315DC144DDF`; `target\release\directlook.exe` пересобран (тот же крейт; изменения вендора применимы) 42 102 784 байт, SHA-256 `9F53E7A0691D8882A9353787E19B3C7593C277AA7A625A01093CE053FF46C342`. `rustyfiles_dialog.dll` и `rustyfiles-shellguard.exe` без изменений (не пересобирались). Не устанавливалось; push не делался.
Release GUI (изолированные профили, синтетические данные, процессы пользователя 28292/22612/8408 неизменны после каждого сценария, тестовых процессов не осталось): закрытие обычное и Fluent-меню/Esc/закрытие — exit 0, строк Error нет (только `WARN ui_stall`); selfcopy `unc-dest`, `mapped-local`, `unc-both`, `mapped-unc` — отказ, ФС не изменилась, журналов/jobs/.rfpart нет, `Q:` снят, exit 0, `log_hits` пуст; запрос пароля закрыт по Esc (`scenario_pw.py`), exit 0; `scenario_smoke.py` `ok True` (вкладки, сортировка, Fluent-меню 1.96 с закрыто, классическое меню закрыто, exit 0); `scenario_archive.py` exit 0, `solid.7z` Extract to… 100 файлов в `extract_target\solid\solid\…` (см. п. 4; `sample_ok` false только поэтому, как и в приёмке); строк `ERROR` в `app.err` нет.

**Не проверялось.** Полная регрессия не повторялась (только целевые тесты `fileops::`, `cargo check -p gpui-pre-windows`, debug- и Release-GUI-сценарии выше); Windows 10; ARM64; macOS; установленный артефакт (ничего не устанавливалось); живые `rustyfiles_dialog.dll`/`rustyfiles-shellguard.exe`; другие виды окон и многоконное закрытие для флага `closed` вендора; замеры WinRAR — один небольшой сравнительный набор на этой машине.

**Следующий шаг.** Решение пользователя: push `origin stinger/main` (и для стабильной версии — тег `v1.1.3-stinger.N` и GitHub Release по AGENTS.md); установка через `scripts\install-stinger.ps1` после проверки бэкапа/отката.



### SF-029-H — установка, 2026-12-18

Перед установкой пользовательский Stinger Files (PID 22812) закрыт штатно через
search-pipe (`\x01quit`), DirectLook (PID 23776) завершился сам;
`stinger-monitor.exe` (PID 8408) не затронут. Активных операций не было: журналов
`.jrn*`/`.rfpart` в профилях нет, `jobs` пуст. Внешний бэкап в постоянном хранилище:
`C:\Users\aefre\Stinger Files Backups\SF029-H-install-backup-20261218-050010`
(`Install`, `Local-/Roaming-stingerfiles`, `Local-/Roaming-rustyfiles`, `StartMenu`,
`SHA256.json`, `PRE_STATE.json`): 253 файла, 9 147 739 567 байт, SHA-256 сверены,
`bad 0`. Установка `scripts\install-stinger.ps1 -NoBuild` (лог
`%TEMP%\opencode\SF029H\install.log`): первая попытка вышла с кодом 1 «Close
directlook before continuing.» — пользователь успел перезапустить приложение
(PID 21412/19688), оно снова закрыто штатно; вторая попытка — exit 0, версия 1.1.3,
предыдущая копия в `backups\20261218-050150-8081175`. Установленные
`stingerfiles.exe` (`1A32A632…4DDF`, 59 676 160 Б), `directlook.exe`
(`9F53E7A0…C342`, 42 102 784 Б), `rustyfiles_dialog.dll` (`6A9FCC04…BE64`,
501 760 Б) и `rustyfiles-shellguard.exe` (`CF90852E…DD08`, 532 480 Б, не менялся с
14.12) совпадают с `target\release` по SHA-256, размеру и времени. `rustyfiles_dialog.dll`
в `target\release` имеет mtime 2026-12-18 04:31:14 (пересобран прежней полной
release-сборкой; исходники `crates/rf-dialog` не менялись с SF-026 `95ca77c4`);
от прежнего установленного `839A63A6…` отличается на 68 байт при том же размере и
версии 1.1.3 — наблюдаемый факт, причина (метаданные/компоновка) не устанавливалась.
`install-stinger.json` обновлён (`installed 2026-12-18T05:01:53.3700855+07:00`),
`pending-*` нет; в каталоге остался прежний `rustyfiles.exe` (`E0167FF4…`, не менялся).
Слот отката `20261218-050150-8081175`: все 8 хэшей сходятся, манифест
`backups\install-stinger.20261218-050150-8081175.json` (Stinger Files 1.1.3,
установка 2026-12-17T00:15:18.3432763+07:00), в слоте старые `stingerfiles.exe`
`4B798F36…`, `directlook.exe` `CDB92841…`, `rustyfiles_dialog.dll` `839A63A6…`.
Пробный откат в песочнице (`install-stinger.ps1 -Sandbox <guid> -Rollback` на копии
установки): rc 0, «Rolled back to 20261218-050150-8081175.», все 6 файлов и манифест
совпали, `ROLLBACK_OK True`, песочница удалена; реальная установка не тронута.
Профили по сравнению с бэкапом: изменились только пользовательские сессионные
данные (`settings.toml`: `starts` 105, `session_tabs` → `…\Desktop\aws`;
`folder_history.json`; лог), установка профили не меняла. Реестр (ARP
`Stinger.Files` 1.1.3, `StingerFiles.Archive`, `Folder\shell\open`/`explore`,
`Directory\shell\open` отсутствует, `Run`, Winlogon, оба проверенных CLSID
`InprocServer32`), ассоциации и ярлык в меню «Пуск» (`Stinger Files.lnk`,
`7F721277…`, цель — установленный `stingerfiles.exe`) до запуска не изменились;
ярлыка на рабочем столе нет (установка без `-Desktop`).

Запуск установленной сборки (2026-12-18 05:03:05, `stingerfiles.exe
"C:\Users\aefre\Desktop\aws"`): окно `aws - Stinger Files` (Zed::Window) видно и
отвечает, OCR показывает список папки и диски; DirectLook запущен
(`directlook.exe --background`) из установленного каталога; `starts` 105→106.
Первый запуск записал `WARN rf_app] file dialogs: registration updated` и создал
кэш диалога `dialog\1.1.3-7a800-6b2454a2\stingerfiles_dialog.dll` (`6A9FCC04…`);
оба проверенных CLSID `InprocServer32` теперь указывают на него. Штатное закрытие
через search-pipe: процесс завершился за 1.3 с, DirectLook вышел сам, монитор
(PID 8408) не затронут, новых строк лога 0 (прежние `0x80070578`/`window not found`
при закрытии не появились). Повторный запуск в 05:04:51: окно `aws - Stinger Files`
отвечает, `starts` 106→107, в логе только INFO-строки запуска, `ERROR` 0;
журналов/jobs нет. Приложение оставлено запущенным (PID 24160, DirectLook 17184).

Не проверялось: живой диалог Open/Save (DLL) и `rustyfiles-shellguard.exe` не
упражнялись; полная регрессия не повторялась (использована готовая Release-сборка
без пересборки); push, тег и публикация не выполнялись. Откат при необходимости:
`scripts\install-stinger.ps1 -Rollback` (слот `20261218-050150-8081175`).

## SF-031-A — стабильность Корзины на большом бине (2026-12-18, локально)

Задача: пользовательская корзина ~49 572 элемента (126 ГБ): удаление падало
(`recycle delete: requested 49572, deleted 0, left 49572, collateral 0, error Some("… 0x80070570")`),
частичные удаления с `E_UNEXPECTED` (0x8000FFFF) оставляли 27/174/0/1 элементов из
46/259/35/19, приложение закрылось во время оценки размера (~100 ГБ). База: `3e28ca69`;
без новых зависимостей, `Cargo.lock`, `cargo fmt`, workflows и `locales/*.json`;
пользовательская правка `AGENTS.md` в коммит не входит.

Причины (по коду и логу, на синтетике не воспроизведены): один вызов
`SHCreateShellItemArrayFromIDLists` + `IFileOperation::DeleteItems` на все ключи без
батчей/прогресса/отмены; `find_by_keys` с `Vec::contains` (O(n²): 10 008 мс против 44 мс
на 49 572 ключах); работа с корзиной на общем shell-STA; `SHEmptyRecycleBinW` для
«очистить»; `fastrecycle::size_of` без отмены и с переполнением сумм; `recycle()` возвращал
пути без переименования; `recycle_view::reload` превращал ошибку листинга в пустой список
и складывал размеры при каждой отрисовке. Причина закрытия приложения при оценке размера
не доказана (`panic = "abort"` скрывает паники; строки `RefCell already borrowed` в логе —
давние/отдельные).

Исправления: `DELETE_BATCH = 256` и `delete_in_batches` (прогресс, отмена между наборами и
одиночными повторами, отклонённый набор повторяется по одному после перечитывания корзины
для его ключей, `DRY_RETRY_SETS = 2` при успехе менее половины, ошибки «первая (+N)»);
`ShellBin::delete_keys_tracked` (канал Progress/Done, флаг остановки, неактивность 600 с,
`drop(tx)`, работа на месте на recycle-потоке); собственный STA корзины (`run_recycle_for`,
`run_recycle`, `call_recycle`, `recycle_thread`, `RECYCLE_JOB_LIMIT` 600 с); в rf-core
`BinBackend::delete_keys_tracked`, `delete_through_with`, `empty_through_with` (ключи
берутся при старте очистки), `delete_listed`, `DeleteReport.cancelled`; `fastrecycle::size_of(p,
cancel) -> Option<u64>`, `bin_total` с насыщением, `recycle()` при отмене ничего не
переименовывает; страница корзины: кэш `total`, показ ошибки чтения, строка прогресса и
«Cancel» (`rb-cancel`), своё подтверждение очистки, счётчик `work_running` и защита `busy`
от повторного запуска, нейтральный статус для уже пустой корзины, перезагрузка других
страниц корзины; новые EN-ключи «left in the Recycle Bin», «The Recycle Bin is already
empty». Пробник `sf031_probe` (ignored; режимы `single`/`batched`/`lookup`, `SF031_STOP_AFTER`).

Проверка: `cargo check --offline --locked -p rf-core -p rf-win -p rf-app --tests -j 4` — 0;
целевые тесты: rf-core `recycle_bin` 32, rf-win 31 (включая `a_fallback_that_saves_one_item_per_set_is_still_dry`),
rf-app 11 (`recycle_text`, `recycle_view`, `i18n::tests`) — все прошли. Пробник на синтетике
(`%TEMP%\opencode`, реальная корзина только read-only `SHQueryRecycleBinW`: 50 047 / 135 522 140 560
до и после в прогоне 11:24–11:28, не изменилась): lookup 49 572 — 10 008 → 44 мс; одиночное
удаление 49 572 файлов 41 343 мс, 194 батча 44 825 мс (+8,4 %), 0 ошибок, 0 осталось;
остановка после 3 батчей из 2 000 — 768 удалено, 1 232 осталось, 825 мс. Таблица —
`BENCHMARKS.md` SF-031-A; логи — `%TEMP%\opencode\sf031-*.log`.

Обзор (`stinger-reviewer`, только статика): раунд 1 — нужны правки (10 замечаний), все закрыты;
раунд 2 — нужны правки (2 minor + 2), все закрыты (`find_by_keys` возвращает ошибку перечисления,
`restore_selected`/`run`/`run_deletion` не стартуют при `busy`, `work_running` — счётчик,
`empty_status`, порог `dry_sets`); раунд 3 — одобрено. Примечание обзора (не регрессия):
`list_keys_here` через `for_each_item` по-прежнему кладёт пустой ключ при нечитаемом имени в
пост-листинге — возможная отдельная правка `list_keys_only` на `(keys, all_named)`.

Независимое тестирование (`stinger-tester`, изолированная синтетика): `cargo check` — 0,
пример `recycle_bench` собирается; 74 теста прошли, 0 упало (rf-core 32, rf-win 31, rf-app 11);
пробник n=700: `batched` 3 батча / left=0 / errors=0, `single` 1 / left=0 / errors=0,
`batched` + `SF031_STOP_AFTER=1` 1 / left=444 / errors=0, `lookup` n=5000 114 → 2 мс; каждый
прогон `bin untouched: yes` (50 049 / 135 522 186 489 до и после; между прогонами 11:28 и
12:09 в реальной корзине появились 2 элемента извне — ни пробник, ни тесты в неё не пишут,
тест отменённого обхода проверяет, что папка не тронута); остатков `sf031-probe-*` нет.
Совместимость: в `rf-mac`/`macos` изменённые типы не используются; внешние вызовы
`fastrecycle::recycle` (`status_center.rs`, `recycle_bench.rs`) и `recycle::empty(true)`
(`actions.rs`) компилируются. Логи — `%TEMP%\opencode\sf031-indep-*.log`.

Ограничения: реальный сбой shell на большом бине не воспроизведён (на синтетике 49 572
обычных файла удалились одним вызовом); причина закрытия при оценке размера не доказана;
семантика отмены GPUI `Task` при drop не проверена по исходникам; живое удаление/очистка в GUI
не выполнялись (реальная корзина не менялась; батчи, повтор по одному, прогресс, Cancel и оба
подтверждения закрыты функциями/тестами и логом старой сборки); полная регрессия workspace не
запускалась (в rf-win lib есть тесты, меняющие реальную корзину); Windows 10, ARM64, миллионы
элементов не измерялись.

Приёмка (2026-12-18, Release `24BA1E57…6BCE`, изолированные профили, реальная корзина только
read-only; в ней 50 052 элемента / 91 886 901 168 Б до и после — в тот же день раньше было
50 047/135 522 140 560 и 50 049/135 522 186 489, элементы удалялись извне). Запуск сразу на
странице корзины: окно 0,377 с, первый устойчивый кадр (ещё без строк) 1,24 с, строки 4,827 с; шапка `50052 items · 85.6 GB`,
колонки Name / Original location / Date deleted / Size; state `kind: "recycle_bin"`; latency
простоя n=197, 0 пропусков, avg 0,07 мс / p95 0,17 / max 0,37; CPU простоя 0,78 % (0,031 с за
4 с); RSS 189–196 МБ, private ≈ 188 МБ, пик WS 198 963 200 Б (190 МиБ); фильтр
`zzzz-nomatch-31a` → `No matching items`, очистка вернула 50 052; сортировка Size/Name меняет
порядок; колесо прокрутило список (46 211 px); 0 совпадений в логах; WM_CLOSE — exit 0 за 0,2 с.
Открытие в уже работающем окне (второй запуск `shell:RecycleBinFolder`, hand-over,
`RUSTYFILES_INSTANCE=sf031a-open`): второй процесс подтверждён и вышел за 0,018 с, заголовок
сменился на 0,083 с, строки — 4,434 с; две вкладки `folder` и `recycle_bin`; пик WS 198 422 528 Б
(189 МиБ); CPU простоя 1,56 %; latency 0,06/0,15/0,26; корзина не изменилась; 0 совпадений;
exit 0. Скрипты, логи и скриншоты — `%TEMP%\opencode\SF031A`.

Release: `cargo build --offline --locked --release -p rf-app --bin stingerfiles --bin directlook -j 2` —
exit 0, 668 с (единственная сборка на итоговом коде; предупреждения только давние, в
затронутых файлах 0): `stingerfiles.exe` 59 799 552 Б SHA-256 `24BA1E57…96BCE`,
`directlook.exe` 42 024 448 Б SHA-256 `C1BCFA1C…DA4F`. Не пушилось; установка и проверка — ниже.

Установка (2026-12-18): приложение пользователя (PID 24160, DirectLook 17184) закрыто через
search-пайп `\x01quit`, DirectLook вышел сам, `stinger-monitor.exe` 8408 не тронут; активных
операций нет (в профилях stingerfiles нет `.jrn*`/`.rfpart`, `jobs` пуст; в исходном
`%APPDATA%\rustyfiles` остался давний 60-МБ `jobs\3192-1796577135698-0.jrn-new` от 07.12).
Внешний бэкап `C:\Users\aefre\Stinger Files Backups\SF031-A-install-backup-20261218-140006`
(264 файла, 9 452 910 854 Б, каждый файл сверен по SHA-256, `bad 0`). `scripts\install-stinger.ps1
-NoBuild` — exit 0, версия 1.1.3; слот отката `backups\20261218-140142-6914397` (8 хэшей
сходятся, старый `stingerfiles.exe` `1A32A632…4DDF`). Установленные файлы совпадают с
`target\release`: `stingerfiles.exe` `24BA1E57…6BCE` (59 799 552 Б), `directlook.exe`
`C1BCFA1C…DA4F` (42 024 448 Б), `rustyfiles_dialog.dll` `EF6DF893…15D6`, `rustyfiles-shellguard.exe`
`CF90852E…DD08` (без изменений); профили до запуска против бэкапа: 136 файлов, 0 изменено,
0 удалено; до запуска не изменились и проверенные ключи реестра (ARP 1.1.3, ассоциации, `Run`,
Winlogon); ярлык Start Menu указывает на установку. Запуск `stingerfiles.exe
"C:\Users\aefre\Desktop\aws"`: окно `aws - Stinger Files` ответило за 0,20 с, DirectLook
`--background` из установки, `starts` 107→108, 12 новых строк лога, 0 `ERROR`; закрытие через
пайп (оба процесса вышли, монитор не тронут). Первый запуск зарегистрировал новую DLL диалога в
новой папке кэша (`dialog\1.1.3-7a800-6b24c15e`, `EF6DF893…15D6`) и переставил на неё оба
проверенных `InprocServer32` (как и первый запуск SF-029-H); также изменились
`folder_history.json`, `gpu-device-ms`, `index/c.rfidx` и лог — обычный запуск. В `settings.toml`
после проверки относительно бэкапа отличается только `starts`; строку `session_tabs`,
записанную запуском, вернули к прежнему `D:\0\check2`. Не пушилось.

Дальше: решение пользователя — push `origin stinger/main` (и, для стабильной версии, тег
`v1.1.3-stinger.N` и GitHub Release по AGENTS.md); откат — `scripts\install-stinger.ps1
-Rollback` (слот `20261218-140142-6914397`).

## SF-031-A.1 — корзина: окно прогресса shell отключено, прогресс по элементам и отмена внутри батча (2026-12-19)

Задача: пользователь при очистке ~40 579 элементов видел ~50 стандартных окон Windows «Удаление»
(`OperationStatusWindow`: перехват фокуса, мешают скриншотам и работе), хотя страница корзины уже
показывала свою строку прогресса и «Cancel». Нужно убрать окно shell, сохранить одно своё
подтверждение/прогресс/отмену, без блокировки UI, сделать прогресс осмысленным в длинном первом
батче (по элементам внутри набора из 256), остальное не менять. База: HEAD `e9cd652e` (SF-031-A,
установлена); без новых зависимостей, `Cargo.lock`, `cargo fmt`, workflows и `locales/*.json`;
пользовательская правка `AGENTS.md` в коммит не входит.

Причина: `rf-win::recycle::delete_pidls` создавал файловый движок shell только с
`FOF_NOCONFIRMATION | FOF_NOERRORUI`. Без `FOF_SILENT` каждый достаточно долгий вызов
`IFileOperation::PerformOperations` показывал собственное окно прогресса shell
(`OperationStatusWindow`, заголовок «Выполнено N%») от имени нашего процесса: по одному на
батч из 256 и на одиночный повтор отклонённого набора (в логе пользователя отклонённые наборы
в 15:22, 15:24 и 15:38 2026-12-18). Воспроизведено на изолированной синтетике (64 папки × 400
пустых файлов, один вызов): старые флаги — видимое `OperationStatusWindow` процесса-пробника
3 826 мс; новые — 0 видимых окон и тот же результат (`BENCHMARKS.md` SF-031-A.1). Быстрые батчи
из 256 файлов (~170 мс) короче задержки появления окна shell, поэтому первые прогоны пробника на
простых пустых файлах окна не видели.

Исправления:
- `crates/rf-win/src/recycle.rs`:
  - `delete_flags()` = `FOF_SILENT | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOFX_SHOWELEVATIONPROMPT`
    (0x40414), его использует `delete_pidls`. Подтверждение остаётся нашим (страница уже
    спросила), ошибки возвращаются из вызова и сверяются с корзиной, а `FOFX_SHOWELEVATIONPROMPT`
    сохраняет запрос повышения прав (это запрос безопасности, не окно прогресса) даже с
    `FOF_NOERRORUI`.
  - `BinSink` (`#[implement(IFileOperationProgressSink)]`), подключается на каждый вызов
    `delete_pidls` через `Advise` (ошибка — предупреждение и удаление без него) и отключается
    во всех путях: считает успешные `PostDeleteItem` только элементов самого батча (при
    удалении папки shell сообщает и её дочерние элементы; sink сверяет абсолютное parsing-имя
    элемента с элементами батча, поэтому долгая папка не загоняет счёт к концу батча
    досрочно), сообщает счёт батча и «тики» (`StartOperations`, `PreDeleteItem`,
    `UpdateProgress`, неуспешный `PostDeleteItem`), при поднятом флаге остановки возвращает
    `E_ABORT` — Cancel и таймаут ожидания прерывают текущий батч (раньше только между
    батчами). Ошибка `PerformOperations` и
    `GetAnyOperationsAborted` по-прежнему проверяются; если флаг остановки поднят, результат —
    `BatchAborted` (не ошибка, без повтора по одному).
  - `Live` (монотонный `shown`, `send`/`stop`, тики не чаще раза в 100 мс —
    `UpdateProgress` приходит десятки тысяч раз на дочерних файлах одной папки: 102 722 → 93
    сообщения прогресса на пробнике с 64 папками), `BatchCall` (окно base/end на батч или
    одиночный повтор), `LiveHook` для пути задания (`ShellBin::delete_keys_tracked` шлёт
    `DeleteMsg::Progress` и делит флаг остановки); синхронный/на месте — прогресс и отмена
    между батчами, как раньше.
  - `delete_in_batches(..., live: Option<&Live>, ...)`: с `live` весь прогресс идёт через
    `Live::report` (назад не идёт, даже когда отклонённый батч повторяется и счёт ниже;
    одиночные повторы отклонённого набора сохраняют место уже исчезнувших элементов набора,
    поэтому строка прогресса движется и во время повторов);
    `BatchAborted` выходит из цикла без ошибки, следующих батчей и повтора по одному. Размер
    батча 256, повтор отклонённого набора по одному, `DRY_RETRY_SETS`, листинг до/после и
    `collateral` в rf-core не изменены.
  - `delete_by_keys`, публичные сигнатуры `ShellBin` и `fileops.rs` не изменены;
    `recycle::empty(confirm)` (рабочий стол «Очистить корзину», своё подтверждение Windows) не
    изменён.
- `crates/rf-app/src/recycle_view.rs`: пульсирующий `LoaderCircle` рядом со строкой прогресса
  (`rb-wait`, повтор 1200 мс), чтобы долгая папка выглядела живой при неизменном счёте;
  комментарии к `progress`/`cancel`.
- `crates/rf-win/src/sf031_probe.rs`: `SF031_FLAGS=old|new`, `SF031_INNER=N` (элемент — папка
  из N пустых файлов), `SF031_SINK=1` (подключить `BinSink`/`Live`), `SF031_STOP_MS=мс` и
  сэмплер окон (`EnumWindows` каждые 10 мс: видимые окна процесса-пробника и диалоги `#32770`).
- Тесты (rf-win `recycle::tests`):
  `bin_delete_flags_silence_the_shell_progress_window_but_keep_the_elevation_prompt`,
  `live_progress_never_goes_backwards_and_a_tick_keeps_the_count`,
  `the_shell_sink_reports_deleted_items_and_aborts_on_the_stop_flag`,
  `an_aborted_batch_stops_without_error_or_single_retry`,
  `a_live_tick_resets_the_inactivity_limit_while_no_item_finishes`,
  `a_partially_deleted_refused_batch_keeps_its_place_in_live_progress`,
  `the_shell_sink_counts_only_the_batch_items_not_a_folders_children`; существующие тесты
  `delete_in_batches` передают новый аргумент `call`.

Проверка: `cargo check --offline --locked -p rf-core -p rf-win -p rf-app --tests -j 4` — 0,
предупреждений в затронутых файлах нет. Целевые тесты (все прошли): rf-win `recycle::tests`
(безопасное подмножество, тесты реальной корзины пропущены) 25, `fastrecycle::tests` 8,
`sta::tests` 12; rf-core `--lib recycle_bin` 32; rf-app `recycle_text` 5, `recycle_view` 2,
`i18n::tests` 4. Пробник на синтетике (`%TEMP%\opencode`, реальная корзина только read-only
`SHQueryRecycleBinW`: 1034 элемента / 18 829 623 731 Б до и после каждого прогона, не
изменилась): старые флаги 64×400 → видимое `OperationStatusWindow` процесса-пробника
(«Выполнено 26%» … «99%», 9 разных заголовков, 9–25 сэмплов каждый) за 3 826 мс; новые флаги →
0 видимых окон, 0 ошибок, 0 осталось, 2 987 мс; с `BinSink`/`Live` → 98 сэмплов прогресса
`0→64`, монотонно, 0 окон, 0 осталось, 3 563 мс; с остановкой через 800 мс → прервано за
707 мс, 11 папок удалено / 53 осталось, последний прогресс `(12, 64)`, ошибка «the deletion
was cancelled», 0 окон; батчи по 256 на 2 000 файлах → 0 окон, 0 ошибок, 0 осталось,
1 157 мс. Таблица — `BENCHMARKS.md` SF-031-A.1; логи —
`%TEMP%\opencode\sf031a1-*.log`.

Обзор (`stinger-reviewer`, только статика, два раунда; раунд 2 — одобрено, блокирующих и
мажорных замечаний нет). Раунд 1 подтвердил: время жизни COM/`Unadvise` во всех путях,
единственный писатель флага остановки, отсутствие дедлока/UAF, монотонность прогресса,
семантику счёта (только успешные `PostDeleteItem`; итог по-прежнему по листингу корзины в
rf-core), отмену/таймаут через `E_ABORT`, безопасность флагов, неизменность инвариантов,
`fileops.rs`/`empty(true)` и то, что в UI добавлена только пульсирующая иконка. Четыре
minor-замечания: (1) предложенный в документации hex `0x10414` отклонён с доказательством из
исходника `windows` 0.62.2 (`FOFX_SHOWELEVATIONPROMPT` = 262144 = `0x40000`,
`FOFX_COPYASDOWNLOAD` = 1073741824 = `0x40000000`, сумма = `0x40414`), в раунде 2 ревьюер
согласился; (2) новый тест монотонности/тика зависел от тайминга <100 мс — переписан на
проверку первого/последнего значения, неубывания и наличия повторов тика; (3) прогресс мог
стоять на одиночных повторах частично удалённого отклонённого набора — окно повтора теперь
сохраняет место уже исчезнувших элементов, тест
`a_partially_deleted_refused_batch_keeps_its_place_in_live_progress`; (4) батчевый режим
пробника не прерывался на `BatchAborted` — исправлено. Non-live (на месте) путь намеренно
сохраняет прежний момент отчёта; страница UI идёт по live-пути.

Независимое тестирование (`stinger-tester`, изолированная синтетика, два круга):
`cargo check --offline --locked -p rf-core -p rf-win -p rf-app --tests -j 4` — 0,
предупреждений в затронутых файлах нет. Целевые тесты: rf-win `recycle::tests` (безопасное
подмножество, тесты реальной корзины пропущены) 25 прошло / 0 упало / 2 ignored,
`fastrecycle::tests` 8, `sta::tests` 12; rf-core `recycle_bin` 32; rf-app `recycle_text` 5,
`recycle_view` 2, `i18n::tests` 4. Пробник (каждый прогон `bin untouched: yes`; 1048
элементов / 52 798 076 991 Б до и после; логи `%TEMP%\opencode\sf031a1-indep*.log`):
старые флаги 64×400 → своё `OperationStatusWindow` (8 заголовков, «Выполнено 35%» … «99%»);
новые флаги → 0 окон, 0 ошибок, 0 осталось; новые + sink → 96 сэмплов `0→64`, монотонно,
0 окон, 0 ошибок, 0 осталось; новые + sink + остановка через 800 мс → 0 окон, stopped,
последний `(12, 64)` при 53 оставшихся папках (11 удалено), ошибка «the deletion was
cancelled»; батчи 2 000 файлов → 8 батчей, 0 окон, 0 ошибок, 0 осталось; батчи + остановка
через 100 мс → 1 батч, ошибка `batch 0: the deletion was cancelled`, цикл прерван по
`BatchAborted`. Первый круг нашёл, что shell вызывает `PostDeleteItem` и для дочерних
элементов удаляемой папки, из-за чего счёт насыщался (`64/64` при 51 оставшейся папке);
`BinSink` теперь считает только элементы самого батча (абсолютное parsing-имя сверяется с
тем же `IShellItemArray`); повторный обзор исправление одобрил (освобождение
`GetDisplayName`/`PWSTR`/`CoTaskMemFree`, корректность сопоставления и безопасная деградация
при отказе `GetCount`/`GetItemAt`/`GetDisplayName`: тики сохраняют ожидание, итог — по
листингу корзины). Полный набор проверок и прогонов пробника повторён с числами выше.
Остатков `sf031-probe-*` нет.

Release: `cargo build --offline --locked --release -p rf-app --bin stingerfiles --bin directlook -j 2` —
exit 0, 629 с (единственная сборка на итоговом коде; предупреждения только давние, в
затронутых файлах 0): `stingerfiles.exe` 59 788 288 Б SHA-256
`C19B369AF423F01D896D0280E3963BD610E4919397F5475FEBBCA47532050B65`, `directlook.exe`
41 971 712 Б SHA-256 `55C7A049E52CCDA50BC67B6432CA12B268E95587CE8FC53DC4F281C3A2AA6F82`.
Не устанавливалось и не пушилось.

Ограничения: реальная корзина пользователя (~40 579 элементов) этой работой не менялась —
живое удаление/очистка в GUI не выполнялись (это положило бы синтетику в реальную корзину
или удалило элементы пользователя); подавление окна, прогресс по элементам, тики, Cancel и
прерывание батча закрыты пробником, юнит-тестами и флагами shell, но не живым нажатием в
GUI. В прогоне с остановкой прогресс `(12, 64)` при 11 удалённых папках — перечёт на один
элемент при аборте, только для прогресса; итоговые deleted/left/collateral по-прежнему
считаются по листингу корзины в rf-core. Пробник удаляет обычные временные файлы, а не
элементы виртуальной папки «Корзина»; в продукте цели строятся из того же
`IShellItemArray`, который удаляется, но при отказе `GetDisplayName` на элементах корзины
счёт стоял бы на базе батча до его конца (тики сохраняют ожидание, итог — из листинга).
Полная регрессия workspace не запускалась (в rf-win lib есть тесты, меняющие реальную
корзину; давние не связанные экологические падения rf-win —
`default_fm::tests::enable_disable_in_scratch_key`,
`dock::island::tests::a_popup_made_from_a_framed_window_has_no_frame_left`,
`look::pdf::tests::renders_a_page`). Windows 10, ARM64 и миллионы элементов не измерялись;
синтетика — 64 папки × 400 пустых файлов и 2 000 пустых файлов.

Дальше: не установлено и не пушилось — решение пользователя (установка через
`scripts\install-stinger.ps1` после бэкапа, push `origin stinger/main`, для стабильной
версии — тег `v1.1.3-stinger.N` и GitHub Release по AGENTS.md). Установленная сборка
остаётся SF-031-A (`e9cd652e`).

## SF-031-C - Массовое извлечение тысяч архивов: одна последовательная операция, ограниченные пулы писателей, пароли по требованию (2026-12-26)

Задача: пользователь сообщил, что извлечение тысяч архивов за один раз (SF-028 и множественное
«Извлечь в…») зависает. Нужно найти причину и исправить, сохранив Undo/Resume, независимую
обработку каждого архива, завершение/отмену, лимиты размеров архивов, защиту Zip Slip/path
traversal/junction/symlink, обработку повреждённых архивов и отсутствие потери данных; без
маскировки таймаутом. База: ветка `sf031c-mass-extract` от `f47a9e0d` (опубликовано в
`origin/stinger/main`). Без новых зависимостей, `Cargo.lock`, `cargo fmt`, workflows и
`locales/*.json`.

Причина (по коду, живое воспроизведение старого кода не запускалось): `status_center::
extract_to_with` запускал по отдельной операции `extract_now` на каждый незащищённый архив в
один и тот же ход UI — тысячи потоков `rf-op` (`start_with_id`), тысячи строк/событий и
запросов. Каждое извлечение вдобавок создавало свой пул писателей: `extract_tar` безусловно
вызывал `ParWriter::new(parwrite::threads())` (clamp(ядра×2, 4, 32) = 32 потока на
24-ядерной машине) на каждом tar/tar.*, а `own::extract` — для solid-архивов с мелкими
файлами. N архивов = N потоков операций + до 32N потоков писателей; `ParWriter::new` делал
`spawn(..).expect("writer thread")`, а в release `panic = "abort"` (`Cargo.toml:190`) — при
исчерпании потоков падал бы весь процесс. Кроме того, все архивы заранее (до начала
извлечения) опрашивались на пароль, а отмена/закрытие запроса пароля бросала остаток пакета;
каждый готовый архив мог открывать свою папку.

Исправления:
- `crates/rf-archive/src/parwrite.rs`: `threads_for_size(bytes)` (один писатель на 64 КиБ
  распакованного объёма, минимум 1, максимум `threads()`) и `threads_for_small(small)` (один
  на 8 мелких файлов); `ParWriter::new` возвращает `Result`, ошибка запуска потока —
  ошибка извлечения «Yazıcı iş parçacığı başlatılamadı», не паника. Вызовы обновлены в
  `own.rs` и `lib.rs::extract_tar` (для сжатого tar длины заголовков — сжатые, оценка
  `total.saturating_mul(32)`). Тест `a_tiny_stream_does_not_get_a_full_writer_pool`.
- `crates/rf-win/src/fileops.rs`: поле `Tracker.ask_password` — блокирующий запрос пароля на
  рабочем потоке прямо перед защищённым архивом (`None` — отмена пакета), с признаком
  неверного запомненного пароля; `Tracker::new` инициализирует `None`.
- `crates/rf-app/src/status_center.rs`: `extract_to_with` запускает ОДНУ операцию
  `start_with`, её рабочий поток последовательно вызывает `extract_batch` по всем архивам
  (`extract_title`, `extract_destination`, `batch_open_target`, `finish_batch`). Архивы
  по-прежнему независимы: повреждённый/упавший архив попадает в сводный отчёт, остальные
  продолжаются; все режимы `ExtractTo` (Here/Named/Into/Smart/SmartInto/NamedInto),
  `open_after` и настройка `open_after_extract` сохранены; после пакета открывается не более
  одной папки (общая цель или новая папка единственного архива). Пароли спрашиваются лениво,
  по архиву, через очередь (`PasswordRequest`/`PasswordActive`, опрос 100 мс,
  `pump_password_prompts`, `ensure_password_watch`, `reconcile_password_prompts`,
  `show_active_password`, `show_password_dialog`, чистая `password_reply_allowed`); неверный
  запомненный пароль переспрашивается (`wrong=true`); отмена/закрытие запроса или отмена
  операции из полосы Status Center завершает пакет (остальные не начинаются, готовые
  остаются); устаревший диалог не может ответить или отменить новый (токен диалога и
  `current_id`); `cancelled_password` подключён к `cancel_op` (отложенные `prompt::close_id`
  и pump); пути завершения/смерти воркера чистят активный запрос. Неиспользуемый
  `archive_view::needs_password_now` удалён.
- `crates/rf-app/src/prompt.rs`: `Host` хранит `Option<HostEntry>` с id; `show_secret`/
  `show_windowed` возвращают id диалога; добавлены `current_id`, `close_id` (закрытие по id;
  если окно уже исчезло — сброс `Host` и refresh владельца, если показывалась вуаль popup),
  `close_replaced` (замена popup другим диалогом убирает старый; фокус остаётся новому),
  `window_closed(id, cx)` (вызывается из `lib.rs::main` `on_window_closed`); `close`
  срабатывает только когда окно — владелец диалога или его popup, поэтому старый
  закрывающийся диалог не закроет новый. `show_secret` сохраняет аргументы; вызывающий
  `ctx_menu.rs`, игнорирующий результат, не изменён.
- `crates/rf-app/src/i18n_en.rs`: английские строки для `"Çıkarılamayan arşivler ({f}):
  {detail}"` и `"Yazıcı iş parçacığı başlatılamadı"` (турецкие литералы в исходниках;
  `locales/*.json` не правились).
- Тесты (`status_center::tests`, 7 новых + 1 ручной): `extract_batch_continues_past_a_corrupt_
  archive_and_reports_it`, `extract_batch_asks_lazily_and_stops_the_rest_when_cancelled`,
  `extract_batch_extracts_a_protected_archive_with_the_entered_password`,
  `extract_batch_reasks_after_a_wrong_remembered_password`,
  `extract_batch_cancel_before_start_writes_nothing`, `a_batch_opens_at_most_one_folder`,
  `a_password_answer_needs_the_dialog_on_show_and_a_running_request`; ручной ignored
  `extract_thousands_of_archives_in_one_batch` (`SF031C_MASS`, по умолчанию 1000).

Проверка (логи `%TEMP%\opencode\sf031c-*.log`): `cargo check --offline --locked -j 4 -p
rf-archive --tests` — 0; `cargo test --offline --locked -j 6 -p rf-archive` — 111 прошло /
0 упало / 4 ignored; `cargo check --offline --locked -j 6 -p rf-app -p rf-win --tests` — 0
(18 с; только давние предупреждения, в т.ч. `set_names` в `status_center.rs:1651`; в
затронутых строках 0); `cargo test -p rf-app status_center::tests -- --test-threads=1` —
33 прошло / 0 упало / 3 ignored (2 давних + новый ручной тест массового извлечения);
`cargo test -p rf-app i18n::tests` — 4; `cargo test -p rf-win fileops::tests` — 10 прошло /
2 ignored; `prompt::tests` тестов не содержит; `git diff --check` чист (только безобидное
CRLF-предупреждение по `status_center.rs`). Ручное синтетическое измерение `extract_batch`
(debug-тест, изолированно в `%TEMP%\opencode`, крошечные zip по одному текстовому файлу,
последовательно в `out\aNNNNN\payload.txt`, память — сэмплер каждые 20 мс): n=1000 —
1823 мс, рабочий набор 15 593 472 → 16 617 472 Б, private 4 726 784 → 5 058 560 Б, пик
16 977 920 Б; n=3000 — 5561 мс, рабочий набор 17 801 216 → 18 206 720 Б, private
6 983 680 → 7 856 128 Б, пик 18 534 400 Б. Таблица — `BENCHMARKS.md` SF-031-C. Это
измерение последовательного пакетного пути и памяти, а не старого кода «всё сразу»
(не запускался) и не пулов писателей tar/solid.

Обзор (`stinger-reviewer`, только статика, три раунда; сборку и тесты не запускал). Раунд 1 —
request changes, семь замечаний (F1–F7), все исправлены. Раунд 2 — блокирующих нет, 1
мажорное и 2 minor, все исправлены (мажор: второй диалог пароля поверх popup HyperGlass мог
оставить призрачный диалог или позволить устаревшему диалогу ответить/закрыть новый —
`HostEntry`/`close_replaced`/возврат id из `show_windowed`/проверки токена в
`show_password_dialog` и проверка владельца в `prompt::close`; minor: при отсутствии
главного окна запросы терялись — теперь возвращаются в начало очереди и `password_active`
восстанавливается; жизненный цикл очереди без тестов — добавлен тест чистой
`password_reply_allowed`). Раунд 3 — одобрено, блокирующих и мажорных нет. Остаточные
minor обработаны: fallback `close_id` теперь обновляет владельца при показанной вуали
popup (применено); `close_replaced` не возвращает фокус старому владельцу (добавлен
комментарий: фокус у нового диалога, косметика). Ревьюер отметил, что UI-жизненный цикл
очереди паролей не покрыт автотестом и живой путь HyperGlass не проверялся.

Release: `cargo build --offline --locked --release -p rf-app --bin stingerfiles --bin directlook -j 4` —
одна сборка на итоговом коде, exit 0, 359 с (предупреждения только давние, в т.ч. `[E0133]`
в `rf-win/src/dnd.rs` и `set_names` в `status_center.rs:1651`; в затронутых строках 0):
`target\release\stingerfiles.exe` 59 975 680 Б SHA-256
`46e9399a1e7c8960fc60106c6aa151813fe2625e42c687be1083896a0910c6f5`, `directlook.exe`
41 991 168 Б SHA-256 `5cdb7d381db7884e93d2073b291f16c6bd17c604b0fb9cdb33bce2da8285a12e`.
Не устанавливалось и не пушилось; установленная копия (`C:\Users\aefre\AppData\Local\
Programs\Stinger Files\stingerfiles.exe`, 59 799 552 Б) и работающее приложение PID 14628
остаются SF-031-A, не тронуты.

Ограничения: исходное зависание пользователя вживую не воспроизводилось, старый код «всё
сразу» не запускался — причина установлена по коду (неограниченные операции и пулы
писателей на архив, `expect` в `ParWriter::new`, предварительный опрос паролей, отмена
запроса пароля бросала остаток). Живой путь GUI/HyperGlass не проверялся: перекрытие
popup другим запросом и повторный показ, Escape/крестик popup, отмена из полосы Status
Center — покрыты юнит-тестами, `password_reply_allowed`, кодом очереди и статическим
обзором, но не кликом в GUI. Полный UI-жизненный цикл очереди без автотеста; `prompt::tests`
пуст. Полная регрессия workspace не запускалась (в rf-win lib есть тесты реальной корзины;
давние не связанные падения `default_fm::tests::enable_disable_in_scratch_key`,
`dock::island::tests::a_popup_made_from_a_framed_window_has_no_frame_left`,
`look::pdf::tests::renders_a_page`). Windows 10 и ARM64 не собирались и не запускались;
измерение — крошечные zip в debug-тесте, не большие tar/solid архивы.

Дальше: не установлено и не пушилось — решение пользователя (установка после бэкапа через
`scripts\install-stinger.ps1` и push в `origin stinger/main`). Установленная сборка
остаётся SF-031-A (`e9cd652e`).

## SF-032 - Свободное место дисков обновляется, а Info показывает «Boş alan» (2026-12-26)

Задача: пользователь сообщил, что свободное место дисков отображается неверно/устаревает, а
в окне сведений о диске подпись выглядит неверно. Ветка `p2-disk-space` от `f47a9e0d`
(опубликованный `stinger/main`), отдельно от SF-031-C. Без новых зависимостей, `Cargo.lock`,
`cargo fmt`, workflows и `locales/*.json`.

Причина: арифметика места корректна — все чтения идут через `GetDiskFreeSpaceExW(dir,
&free_available, &total, None)`, полосы занятости используют `used = total - free`
(`drives.rs`, `volume.rs`, `properties_view.rs`, `drive_space_text`). Ошибки две: (1) в
`look/viewers/info.rs` строка `free / total` подписана `t!("Boş")` («Пусто») вместо
`t!("Boş alan")` («Свободно»); (2) в `places.rs` список дисков читался только в `refresh()`
(при появлении/исчезновении диска или F5 в Home), поэтому после установки/удаления/загрузки
в другом приложении полосы в боковой панели и карточки Home держали старые числа до
перезапуска/обновления (upstream issue 2331).

Исправления (порт upstream `3dfe572a`, адаптированный к `Drive` форка — без `no_media`,
сетевые диски отсекаются `kind != DriveKind::Network`, без `remember_read`/`LAST_READ`):
- `crates/rf-win/src/drives.rs`: `space_of(root) -> Option<(u64, u64)>` (free, total) через
  `GetDiskFreeSpaceExW`; `None`, если диск не отвечает.
- `crates/rf-app/src/places.rs`: цикл раз в 1 с в `Places::new` спрашивает `space_due(front,
  was_front, since)` — чтение нужно, когда окно Stinger Files только вышло вперёд или
  прошло 10 с с последнего чтения, пока окно впереди; `space_of` для всех несетевых дисков
  читается вне UI-потока (`background_spawn`), затем `put_space(&mut p.drives, &read)`
  обновляет изменившиеся диски и `cx.notify()` перерисовывает; без окна впереди чтения нет;
  цикл завершается со смертью сущности. Чистые функции и тесты
  `space_tests::a_drive_takes_its_new_free_space`,
  `space_tests::the_space_is_read_on_coming_in_front_and_then_every_ten_seconds`.
- `crates/rf-app/src/look/viewers/info.rs`: подпись `t!("Boş")` → `t!("Boş alan")`
  («Free space» / «Свободно»; ключ уже есть в `i18n_en.rs:1396`; `locales/*.json` не
  правились).

Проверка: `cargo check --offline --locked -j 6 -p rf-app -p rf-win --tests` — exit 0 (12 с,
только давние предупреждения, в затронутых файлах 0); `cargo test -p rf-app
places::space_tests -- --test-threads=1` — 2 прошло / 0 упало; `cargo test -p rf-win
drives::tests -- --test-threads=1` — 4 прошло / 0 упало. Логи
`%TEMP%\opencode\sf032-*.log`.

Ограничения: живое обновление боковой панели/Home в GUI после изменения свободного места на
реальном диске не проверялось; Windows 10, ARM64 и полная регрессия workspace не запускались.

Дальше: закоммичено в ветке `p2-disk-space` (от `f47a9e0d`); не пушилось, Release не
пересобирался, не устанавливалось.


## SF-033 - интеграция SF-031-C и SF-032, неизвестное место не как 0 байт, локализация, статические проверки (2026-12-26)

Интеграция: ветка `sf033-integration` создана от опубликованной `stinger/main` (`f47a9e0d`),
затем в неё влиты `sf031c-mass-extract` (`57c04458`) и `p2-disk-space` (`38bbe413`) через
`--no-ff` (коммиты слияния `e9ec1bd0`, `73d514fa`), история обеих веток сохранена. Конфликты
были только в документации (`CUSTOMIZATIONS.md`, `CHANGELOG_STINGER.md`, `STINGER_PROGRESS.md`,
`BENCHMARKS.md`): брали текст SF-031-C и дописывали SF-032, маркеров конфликтов нет. `stinger/main`
не менялась; первым шагом `cargo check --offline --locked -j 1 -p rf-win -p rf-app -p rf-archive`
— exit 0 (только давние предупреждения, лог `%TEMP%\opencode\sf033-check.log`).

Остаточный дефект SF-032 («неизвестное место показывается как 0 байт»): раньше
`space_of` возвращал `Some((0, 0))` при сбое `GetDiskFreeSpaceExW`, и диск с 0/0 рисовался как
«0 B / 0 B» с пустой полосой и 0%. Теперь неизвестные размеры — единый маркер `(total = 0,
free = 0)`, который никогда не показывается как размер:
- `crates/rf-win/src/drives.rs`: `space_of` возвращает `Some` только при успешном вызове и
  `total > 0`; `volume_of` записывает размеры только после успешного запроса с `total > 0`;
  `Drive::used_fraction() -> Option<f32>` (`None` при `total == 0`).
- `crates/rf-win/src/volume.rs`: `VolumeInfo::space() -> Option<(u64, u64)>`; `volume_info`
  также фиксирует размеры только при успехе и `total > 0`.
- UI: `look/viewers/info.rs` показывает `t!("Bilinmiyor")` («Unknown» / «Неизвестно») вместо
  `0 B / 0 B`; `folder_view.rs` (карточка Home) убирает полосу и процент, показывает «Неизвестно»;
  `properties_view.rs` показывает «Неизвестно» для занято/свободно/ёмкость, убирает полосу и
  «Dolu:»; `workspace.rs` полоса сайдбара только для `Some(frac)`; `downloads_view.rs` свободное
  место — `Option`; `places.rs` `put_space` пропускает `total == 0`, чтобы фоновый сбой не затёр
  известные размеры нулями.
- Тесты: `drives::tests::space_is_unknown_when_a_drive_cannot_be_read`,
  `volume::tests::missing_sizes_are_unknown`, расширен
  `places::space_tests::a_drive_takes_its_new_free_space` (пустое чтение и 0/0 не меняют известные).

Локализация (русский и английский): `python scripts/i18n_source.py` — 2668 -> 2674 текстов
(6 новых, 0 удалённых/переформулированных/сменённых id). Новые тексты SF-031-C/SF-031-A:
`5dd26b05` «Çıkarılamayan arşivler ({f}): {detail}» / EN "Archives that could not be extracted
({f}): {detail}", `1c6d1740` «Yazıcı iş parçacığı başlatılamadı» / EN "Writer thread could not be
started", плюс корзина: `a6c892c3` «Geri Dönüşüm Kutusu boşaltılsın mı?», `33dfa8f8`
«Geri Dönüşüm Kutusu okunamadı», `8a5fe394` «Geri Dönüşüm Kutusu'nda kaldı», `c2e6b9fe`
«Geri Dönüşüm Kutusu zaten boş». Записан `target/i18n/ru-RU.sf033.json` (не в git) и выполнен
`python scripts/i18n_merge.py ru-RU target/i18n/ru-RU.sf033.json` (6 taken, 0 refused, 0 warnings,
0 missing): «Не удалось извлечь архивы ({f}): {detail}», «Не удалось запустить поток записи»,
«Очистить корзину?», «Не удалось прочитать корзину», «осталось в корзине», «Корзина уже пуста».
`python scripts/i18n_check.py ru-RU` — ok; `python scripts/i18n_source.py --check` — exit 0 (46
других локалей пока без новых текстов; сгенерированные файлы правились только скриптами).
Английский уже был в `crates/rf-app/src/i18n_en.rs` (SF-031-C) и теперь проверяется тестами
`i18n.rs` вместе с русским (`t` и `td("Yazıcı iş parçacığı başlatılamadı: boom")` →
«Не удалось запустить поток записи: boom»).

ParWriter (статическая проверка, без правок кода): `parwrite.rs` —
`threads() = available_parallelism * 2` с зажимом 4..32; `threads_for_size(bytes) =
threads().min(max(1, bytes / 64 KiB))`; `threads_for_small(small) = threads().min(max(1, small / 8))`.
`lib.rs` оценивает объём tar (`total * 32` для сжатого tar, `total` для обычного) и создаёт
`ParWriter::new(threads_for_size(estimate))`; большой обычный tar (>= 64 KiB × threads) и большой
сжатый tar (>= 64 KiB сжатых) получают полный пул. `own.rs` использует `threads_for_small(small)`
только для solid-архивов с более чем одним малым файлом (нужно `small >= 8 × threads`, до 256
малых файлов, для полного пула); несolid RAR/ZIP идут через `rarchive::extract_parallel(rarchive::threads(), ...)`
независимо от `ParWriter`. Крошечные архивы получают 1 писателя. Код не менялся, тяжёлый бенчмарк
на tar/solid не запускался; ручной синтетический замер SF-031-C покрывает только последовательный
batch-путь.

Очередь паролей, отмена, закрытие и повторное открытие (статический разбор): проверены
`status_center.rs` и `prompt.rs` — `PasswordRequest` в очереди привязан к `op_id`;
`cancelled_password` убирает очередь операции, сбрасывает активный ответ и возвращает токен;
`cancel_op` откладывает `close_id` и pump; `reconcile_password_prompts` обрабатывает
перекрытый диалог, устаревший диалог, другой открытый диалог, мёртвые/отменённые операции и
отсутствие главного окна (возвращает запрос в начало очереди, не теряет);
`password_reply_allowed` требует ненулевой токен == текущий активный, запущенную операцию и
открытый ответ, поэтому позднее OK не может закэшировать пароль отменённого/заменённого
запроса; завершённая/мёртвая операция очищает очередь и закрывает диалог; воркер
`ask_password` трактует разрыв/отмену как `None`; `prompt::close` игнорирует чужое окно;
`close_id` — no-op при несовпадении id; `close_replaced` закрывает прежний popup и обновляет
старого владельца; `window_closed` очищает запись; ошибка `show_windowed` возвращает id 0.
Живой GUI/HyperGlass не проверялся (GAMING MODE, GUI не запускался).

Прочее: контекстное меню не менялось (`ctx_menu.rs` не тронут; «Отправить» не возвращался).
SF-022 (аномалия 16.4 GB RAM) остаётся открытой; методика диагностики записана в SF-022-G,
проба теперь использует `stingerfiles.exe` форка, а не устаревший `rustyfiles.exe` (снимок Dec 13,
до переименования SF-026). Release не пересобирался, тяжёлые дисковые бенчмарки, GUI-приёмка и
установка не выполнялись; установленное приложение и его PID не тронуты. Интеграция WinRust не
начиналась.

Тесты (фактические, `-j 1`, логи `%TEMP%\opencode\sf033-*.log`):
`cargo test --offline --locked -j 1 -p rf-win drives::` — 9 прошло / 0 упало;
`-p rf-win volume::` — 12 прошло / 0 упало / 1 ignored; `-p rf-app --lib places::space_tests` —
2 прошло / 0 упало; `-p rf-app --lib i18n` — 4 прошло / 0 упало; `-p rf-app --lib recycle_text` —
5 прошло / 0 упало; `-p rf-app --lib status_center::tests -- --test-threads=1` — 33 прошло / 0
упало / 3 ignored; `git diff --check` чист. Полная регрессия workspace, Windows 10, ARM64 и
живой GUI не запускались.

Независимый статический разбор: один проход `stinger-reviewer` по ветке (без сборок/тестов/GUI),
вердикт «approve с минорными замечаниями», блокеров и мажоров нет. Минор 1: при отказе
`show_password_dialog` запрос/ответ терялись и batch молча завершался как отменённый — исправлено
на ветке: запрос возвращается в начало очереди (а при отказе повторного показа
восстанавливается `password_active`), watcher повторяет попытку; отказ показа больше не равен
отмене пользователем. Минор 2: `prompt::close` проверяет владельца/окно, но не id диалога, поэтому
заменённый inline-диалог в том же окне-владельце теоретически мог бы закрыть новый — признано
латентным/недостижимым (заменённый view не рендерится и не получает ввод), оставлено как
задокументированный остаточный минор. Ревьюер не смог выполнить `git diff stinger/main..HEAD`;
здесь этот diff проверен: изменены только файлы SF-031-C и SF-032, `ctx_menu.rs` не менялся с
`603f12db`, `Bilinmiyor` = `f70dcee9` → «Неизвестно» в `ru-RU.json`, английские ключи есть в
`i18n_en.rs`, `i18n_source.py --check` и `i18n_check.py ru-RU` проходят, `git diff --check` чист.
После исправления минора 1 `status_center::tests` перезапущены: 33 прошло / 0 упало / 3 ignored.

## SF-039 - Ferry и WinRAR в контекстном меню: исследование остановлено, причина не подтверждена (2026-12-26)

Задача: после включения Ferry в настройках Stinger Files из контекстного меню пропадает WinRAR;
проверить независимость Ferry, WinRAR, Sublime Text и Text Utils, найти подтверждённую
первопричину, исправить минимальным diff и добавить регрессионные тесты.

Статус: **остановлено, отложено до живой GUI-диагностики**. Первопричина не подтверждена:
живое воспроизведение в GUI не выполнялось (GAMING MODE), а код не менялся. Изменений в
исходниках и тестах нет; Release не пересобирался, приложение не устанавливалось, ветка не
пушилась.

Что установлено статически (без вывода о первопричине):
- `shell_exts.rs`: `pin_tools` пинит только уже существующий ключ (`label:winrar`,
  `open with sublime text`, `label:text utils pack`), очищает `group` и ставит marker-флаг;
  `pin_winrar_once`/`pin_winrar_entries` при SF-014-verb-строках (`WinRAR.AddOptions`,
  `ExtractHere`, `ExtractFolder`, `ExtractOptions`) добавляет pinned с группой `"WinRAR"` и
  требует установленного WinRAR (`archive_view::winrar()`). `apply`/`pinned_and_rest`/`grouped`
  детерминированно переставляют pinned и собирают submenu; `unique_tools` оставляет первый
  Tool-вид и не смотрит детей.
- `ctx_menu.rs`: Ferry-строка добавляется в `items_menu` при `!in_archive && ferry::running(cx)`
  (после Shelf, перед BulkRename), в `background_menu` её нет. Placeholder «Kabuk uzantıları»
  появляется только при `has_pinned_exts` (любой pinned в профиле) и стоит перед «Diğer
  seçenekleri göster». `split_shell_items` вызывает `current` -> `apply` -> `unique_tools` ->
  `pinned_and_rest` -> `store_pinned_meta`; `load_shell_more`/`show_shell_fluent_menu` эти
  преобразования не повторяют.
- `fluent_menu.rs`: `apply_preview`/`resolve_pinned`/`set_pending`/`inline_pending` удаляют и
  восстанавливают placeholder pinned-блока при разных формах ответа; `layout` ограничивает
  высоту `max_h`, а `render_level` включает вертикальный скролл при переполнении.
- `ops.rs`: классическая Ferry-строка (`MENU_FERRY`, `show_native_menu`/`ferry_menu`,
  `classic_extra_shown` -> `true`) добавляется только при запущенном Ferry; SF-014 и WinRAR
  этой логикой не управляются.
- `settings.rs`/`settings_merge.rs`: `note_in_app` при изменениях обновляет `Settings` и через
  600 мс (serial `SERIAL`) сохраняет snapshot в отдельном потоке; `settings::update` клонирует
  старые настройки, применяет изменения, запускает поток `s.save()`, затем `ferry::apply` может
  вызвать `watch_link`, `cx.refresh_windows()` и `settings::update` из `page_seen`.
  `save_with`/`save_tracked` сливают diff относительно `BASELINE` под файловой блокировкой;
  при пустом diff ничего не пишут.
- Живой `settings.toml` (только чтение, профиль от 26.12.2026 ~5:29): 49 `shell_exts`, pinned —
  `label:text utils pack`, `open with sublime text`, `label:winrar`; `group` пуст;
  `winrar_menu_pinned=true`, `winrar_pinned` отсутствует; `ferry_enabled=true`,
  `ferry_visibility="trusted"`.

Остаются непроверенными гипотезы (ни одна не подтверждена):
- рост высоты root-меню из-за Ferry-строки/`page_seen`-обновления при открытии у нижнего края
  экрана мог перевести низко расположенный pinned WinRAR за складку/в скролл (`layout`/`render_level`);
- внеочередные фоновые `save()` после `update`/`note_in_app` и `page_seen` могли гонять
  snapshot/BASELINE, хотя механика merge выглядит согласованной;
- сочетание native `label:winrar` (`winrar_menu_pinned=true`, без `winrar_pinned`) и
  SF-014 verb-строк на разных выборках (папка/zip/rar/несколько архивов).
- `apply_preview`/`resolve_pinned`/`inline_more`/`hold` при кешированном пустом meta и
  `shell_submenu=false`.

Дальше (только после снятия GAMING MODE или отдельного разрешения): живая диагностика в
изолированном профиле — до/после включения Ferry фиксировать фактический список строк меню,
`shell_exts`/markers в `settings.toml`, размеры/скролл меню и кейсы WinRAR (папка, zip, rar,
несколько архивов); по полученным доказательствам сформировать минимальный фикс и
регрессионные тесты независимого отображения Ferry/WinRAR/Sublime Text/Text Utils.

## SF-040 - Стабильный кандидат `sf033-integration`: закрытие диалога пароля по id, процедура установки/отката, GUI-чек-лист (2026-12-26)

Задача: подготовить стабильного кандидата на ветке `sf033-integration` (исправить остаточный
минор SF-033 в `prompt::close`, целевое статическое ревью, лёгкие тесты, процедуры
backup/install/rollback, GUI-чек-лист, проверка секретов и обычный push), не меняя
`stinger/main` и не запуская тяжёлую Release-сборку/GUI в GAMING MODE.

**Git.** База — `stinger/main` (`f47a9e0d`); ветка `sf033-integration` содержит слияния SF-031-C
и SF-032 (`e9ec1bd0`, `73d514fa`), коммиты SF-033 (`60065f75`, `72583ee1`, `9886eef4`,
`6d1561a3`, `9d82ac29`), документацию SF-039 (`84fb463a`), исправление SF-040 (`50c1af9f`) и
коммит документации SF-040. `stinger/main`/`origin/stinger/main` остаются `f47a9e0d`. В SF-040
затронуты только `prompt.rs` и документация (`CUSTOMIZATIONS.md`, `CHANGELOG_STINGER.md`,
`STINGER_PROGRESS.md`); `Cargo.lock`, workflows, `vendor/`, локали и `ctx_menu.rs` не менялись.
`git diff --check` чист.

**Исправление `crates/rf-app/src/prompt.rs`.** `DialogView` хранит свой `id`; `show_inner`
выделяет id до создания view и кладёт его в `Host` (в `show_windowed`/`Host` попадает тот же
id; при неудачном `open_window` по-прежнему возвращается `0`). `press`, Escape и `close_id`
вызывают `close(id, window, cx)`. `close_allowed(host_id, dialog_id, owner_here, popup_here,
has_popup)` требует совпадения id и закрытия только из собственного окна диалога: при наличии
popup — окно popup, иначе окно-владелец. Закрыт остаточный минор SF-033: заменённый inline- или
popup-диалог в том же владельце больше не может закрыть новый диалог, а окно-владелец не может
закрыть свой popup. Тест
`prompt::main_button_tests::only_the_dialog_on_show_in_its_own_window_may_close_it` покрывает
inline/popup, два stale-случая, чужое окно и owner-окно против popup.

**Ревью.** Целевое статическое ревью `stinger-reviewer` (DeepSeek, read-only): раунд 1 — без
блокеров/мейджоров, 1 минор (`owner_here || popup_here` пропускал окно-владельца к popup-диалогу)
— исправлено и покрыто тестом; раунд 2 — **approve**, блокеров/мейджоров нет. Неблокирующее:
ветка `popup != here` в `close` стала недостижимой после усиления guard'а (оставлена, чтобы не
расширять diff); гипотетический `open_window` `Ok` без view — вне scope (сейчас popup
создаётся синхронно). `scripts/check-stinger-isolation.py`: 9 из 10 проверок OK; единственный
FAIL — устаревшее ожидание `join("rustyfiles")` (SF-026 намеренно перевёл профиль форка на
`%APPDATA%\stingerfiles`), не регрессия SF-040, не правилось.

**Лёгкие тесты (фактические, `-j 1`, BelowNormal, логи `%TEMP%\opencode\sf040-*.log`).**
`cargo test --offline --locked -j 1 -p rf-app --lib prompt::main_button_tests -- --test-threads=1`
— 3 прошло / 0 упало (два прогона: до и после усиления guard'а);
`cargo test --offline --locked -j 1 -p rf-app --lib status_center::tests -- --test-threads=1` —
33 прошло / 0 упало / 3 ignored; `git diff --check` чист. Не запускались: полная регрессия
workspace, Release-сборка, живой GUI, Windows 10/ARM64; тесты шли на фоне активного перемещения
файлов между дисками, без дисковых бенчмарков и без обращения к профилю/журналу установленного
приложения.

**Процедура резервного копирования, установки и отката** (выполнять только после полного
завершения перемещения файлов и при закрытом Stinger Files; это шаги для будущего запуска, сейчас
не выполнялись):
1. Убедиться, что перемещение файлов завершено, а Stinger Files закрыт (скрипт сам откажет при
   запущенном процессе — `Require-Closed`).
2. Резервная копия рабочего профиля вне дерева установки: `%APPDATA%\stingerfiles` (включая
   `settings.toml`, `directlook.toml`, журнал операций и индекс) и при необходимости
   `%LOCALAPPDATA%\stingerfiles` — в отдельную датированную папку; проверить копию (число
   файлов/размер, `Get-FileHash` ключевых файлов). Старый `%APPDATA%\rustyfiles` не трогать.
3. После сборки/упаковки Release вне GAMING MODE: `scripts\install-stinger.ps1 -NoBuild` (для
   `target\release`) или без `-NoBuild`. Скрипт создаёт слот `backups\<stamp>` с `SHA256.json`,
   сохраняет прежние exe/DLL/скрипт/ярлыки/манифест и заменяет основной exe последним.
   `-MigrateProfile` не использовать, если профиль уже есть.
4. Проверить `install-stinger.json` (версия, `fork: Stinger Files`), SHA-256 установленных
   файлов против `target\release`, запустить приложение и пройти GUI-чек-лист.
5. Откат: закрыть приложение, `scripts\install-stinger.ps1 -Rollback` (последний слот
   `backups\20*`, сверка `SHA256.json`, возврат прежних файлов/манифеста/скрипта/ярлыков). Если
   новая версия меняла профиль — восстановить профиль из копии шага 2 при закрытом приложении.

**Короткий GUI-чек-лист** (изолированный профиль, синтетические данные):
- Корзина: удаление/восстановление/очистка набора; нет окон прогресса shell, есть строка
  прогресса и Cancel; отмена прекращает текущий батч; тексты RU/EN.
- Массовая распаковка: 1000+ мелких архивов одной операцией; прогресс, отчёт о повреждённом
  архиве, остальные продолжаются, открывается не более одной папки.
- Защищённые архивы: пароль по архиву; неверный пароль переспрашивается; отмена/закрытие/Escape
  останавливает батч; отменённый пароль не кэшируется; старый inline/popup-диалог не может
  ответить или закрыть новый.
- Свободное место: полосы/карточки сайдбара и Home обновляются при выходе окна вперёд и раз в
  10 с; Info показывает «Свободно»; недоступный диск — «Неизвестно»/Unknown без 0 B/0 B, полос и 0%.
- Контекстное меню: Ferry, WinRAR, Sublime Text и Text Utils независимо видны; Ferry только при
  запущенном; классическое меню с Ferry без «Отправить»; WinRAR-подменю и SF-014-строки на
  папке/zip/rar/нескольких архивах (здесь же живая диагностика SF-039).
- Диалоги: цепочка диалогов и заменённый inline/popup-диалог не закрывают новый; Escape
  закрывает только активный диалог.

**Статус и дальше.** Кандидат — ветка `sf033-integration` (SF-031-A.1 корзина, SF-031-C массовая
распаковка/пароли, SF-032 свободное место, SF-033 интеграция/неизвестное место/локализация,
SF-040 id диалога). Release не пересобирался, установка/backup/GUI-приёмка отложены до
завершения перемещения файлов и снятия GAMING MODE. SF-039 отложен до живой GUI-диагностики
(статическое исследование не продолжать); SF-022 и WinRust — следующий цикл. Опубликовано обычным
push в `origin/sf033-integration` после сканирования изменений на секреты; `stinger/main` не
изменялся.

## SF-041 — финальная проверка кандидата `sf033-integration`

База `d9c05d6d`, исходно чистое дерево. Риск критический для установки и сохранности
профиля; изменение кода ограничено `scripts/check-stinger-isolation.py`. Причина 9/10:
проверка ожидала старое имя, хотя `settings::app_dir` использует `%APPDATA%\stingerfiles`
после SF-026; проверяется именно roaming fallback этой функции. Установленная 1.1.3
подтверждена как SF-031-A по SHA-256 обоих EXE. Регрессия на изолированных данных
поручена независимому тестировщику. До установки требуются проверенные Release-артефакты,
отсутствие активных операций, штатное закрытие, отдельные проверенные копии программы
и профиля, проверка процедуры восстановления. Оба независимых задания отменены без
результата после ограничения провайдера; оставшиеся проверки выполняются самостоятельно.
Ворота живой установки: независимые ревью и тестирование замены и восстановления по
Stinger Workflow 3.0 (`AGENTS.md`). Ручная GUI-приёмка и стабильный релиз отдельно;
`stinger/main` не менять.

Проверка изоляции: исходно 9/10, после исправления 10/10. Три синтетические подмены
(`rustyfiles` только в roaming fallback, совпадение только в комментарии, local вместо
roaming) дают код 1. Рабочие деревья профиля — `%APPDATA%\stingerfiles` и
`%LOCALAPPDATA%\stingerfiles`. При первичной проверке `jobs` пуст, но это не доказывает
пустую очередь: API состояния не экспортирует операции, а явный Exit может отменить
работу. Повторно подтвердить отсутствие незавершённых операций перед штатным выходом.

Пользователь подтвердил отсутствие операций Stinger Files и непересечение отдельной
распаковки WinRAR с рабочим деревом, установкой и профилями; WinRAR не трогать. Окно
Stinger Files закрыто, но процессы Stinger Files и DirectLook ещё были в фоне.

В изолированной среде: `rf-archive` 111 прошло / 4 ignored; `status_center` 33 / 3
(включая верный и неверный пароль, устаревший ответ, отмену и повреждённый архив);
`prompt` 5, `places::space_tests` 2, `i18n` 4, `recycle_text` 5, `undo` 7 / 1,
`look::app::tests` 3. Отдельно: 1 000 архивов одним батчем, тест прошёл (1 855 мс,
`BENCHMARKS.md`); `i18n_check.py ru-RU` OK. Отдельная песочница проектного установщика
проверила замену, отказ при блокировке DLL, неизменность существующего профиля, откат,
отказ для повреждённого манифеста и откат legacy. Пробное восстановление деревьев
на синтетических файлах также прошло; подмена содержимого копии обнаруживается.

`rf-win`: `drives` 9 прошло; `volume::tests` 11 прошло / 1 ignored (тест с вызовом
`eject` дополнительно исключён); `undofs` 12 прошло; `fastcopy` 115 прошло / 3 ignored
в одном тестовом потоке, на синтетике, без внешнего тома. Ни один запущенный тест не
упал. Тесты Windows Shell с реальной регистрацией/Корзиной и старый массовый сценарий
с неограниченными потоками исключены. Живую установку не начинать до независимой
проверки. Зафиксировать SHA-256 кандидата, хеши установленной сборки и проверенный
бэкап отдельно от исходного дерева.
