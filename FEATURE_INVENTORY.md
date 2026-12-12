# SF-027 — preliminary Windows feature inventory

Static inspection, 3c36e8d6. Resource columns are hypotheses for measurement,
not per-feature benchmarks. Defaults are fresh-config values, not the user's
settings. No feature removed. `settings.rs:1484,1633–1654,1717–1722` and
`lib.rs:1154–1225` are the starting points for runtime checks.

|Subsystem / user benefit|Potential cost and lifetime|Dependencies and controls|Removal decision|
|---|---|---|---|
|File list, tabs, bookmarks, history|CPU sorting, retained entries, GPU rows, main process|GPUI, rf-core, rf-win; essential|Keep; measure tab teardown|
|Transfers, Undo, conflict resolution|CPU hashing, buffers, worker jobs, persistent journal|fastcopy, fileops, status_center; shell fallback|Keep recovery independent of UI|
|Clipboard and drag/drop|selection buffers, COM callbacks and drag image|HDROP/CIDA, OLE, rf-win|Keep; validate large selection cancellation|
|Shell extensions|STA sessions, icons, third-party delays|ctxmenu, sta, menu settings|Keep classic fallback; lazy discovery|
|Archive browsing and creation|decompression CPU, dictionaries and writer pools during jobs|rf-archive, optional external RAR|Keep internal engines; isolate external tools|
|Thumbnails, folder sizes|decoder CPU, RAM, GPUI atlas, disk|image_cache, thumb_cache, foldersize; cache settings|Keep; measure byte and queue limits|
|DirectLook preview|separate directlook.exe, decoded images, GPU|look IPC, directlook_enabled default true|Keep optional; measure cold launch vs resident|
|Name and content search|index build CPU/IO, resident maps|rf-win nameindex, search_pipe; search_index and name_index true|Keep direct search fallback when disabled|
|Dock and desktop panels|side process `--dock`, windows, GPU, shell hooks|dock, dock_page, shell; dock_enabled false|Defer expansion; do not remove shared tray code|
|Shell replacement|desktop, taskbar and recovery lifetime|shell, rf-shellguard, Windows registration; separate from default FM|Do not activate; guard required for rollback|
|HyperGlass|GPU composition and backdrop observers while visible|glass, glass_watch, workspace; material selection|Prefer solid fallback; no standalone service needed|
|Ferry LAN transfers|network listener and transfer buffers when enabled|ferry, rf-nearby; ferry_enabled false|Keep opt-in; listener must stop on disable|
|HyperDownload|separate installed engine, network and disk, torrent state|addons, hyperdownload, downloads_view, torrent_choice|Separate Stinger process planned, no auto-install|
|HyperTask|optional task manager process; not in pinned fork catalog|upstream 344c7b88 addons.json 0.1.1 and dock/actions.rs|Defer; retain Windows Task Manager|
|Converters and media|codec CPU/RAM, throughput IO, build footprint|rf-convert and codec crates; menu visibility is not unloading|Defer new heavy codecs; measure before modularizing|
|Open/Save integration|DLL in host applications, IPC and upgrade coordination|rf-dialog and installer hooks|Keep compatibility; isolated host tests first|
|Background presence|tray, notifications, forwarding after last close|background.rs, rf_win::tray; run_in_background false|Separate visibility from lifetime, see migration plan|
|Updates and catalog|periodic network when enabled|stinger.rs, addons.rs, installer.rs|Keep fork guard; no official installer fallback|

## Proposed loading boundaries

Keep file operations and recovery in core. Optional features should declare
activation triggers, owner (window, job, or process), cancellation and shutdown
conditions. Start a worker only when its first owner requests it. Closing a
window releases preview and thumbnail requests, not transfer ownership. Bound
pending requests and decoded bytes independently. Keep external downloads,
preview and optional media isolated; no new permanent service. Do not unload
shell components while callbacks or host DLLs remain live.

Before deciding on removal, compare the same build and fixture with one feature
enabled/disabled at a time: cold start, steady state, workload, teardown, repeat.
Collect CPU time, WS/private commit, GPU, thread/handle counts per PID, queue
depth and retained bytes. Check shared consumers and settings compatibility.
Only the isolated folder-open baseline has been measured so far.
