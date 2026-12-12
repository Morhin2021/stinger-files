# SD-001 — Source and integration audit, 2026-12-12

## What exists

Rusty Files [README at the audited main](https://github.com/gelenmedya/rustyfiles/blob/344c7b88852324b95d484491838903f83c272c9f/README.md#hyperdownload)
and `addons.json` point at [gelenmedya/hyperdownload](https://github.com/gelenmedya/hyperdownload).
Catalog versions are **not** evidence of what a user has installed.

|Catalog|Windows version|HyperDownload source commit|
|---|---|---|
|Stinger e0d97a34|0.1.0|c0cec17769580c0e364eac78e541030a8c7f3ac3|
|upstream 7a0a0c8d|0.2.0|c72c5c9b36d1e28ef61124c2dbe20eda3c470fc3|
|upstream 344c7b88|0.2.1|4d08550898caf00b21e86408786debdfd27c6e4a|

v0.2.1 matches HyperDownload main and the latest GitHub release checked here.
v0.1.0 → v0.2.1: 17 commits, 30 files, +2056/−119 (12 files under crates).
`ea6848a` adjusts HTTP connection growth; `cfcb702` seeding limits;
`6327c56`, `a1854d4`, `72103ba`, `bba872e` change browser handoff/registration.
No binary add-on installed. Local bare evidence `%TEMP%\opencode\sd001-135341.git`.

### Rust workspace, edition 2024

* `hd-engine`: HTTP/HTTPS, `ureq` 3.5 without default features, rustls and
  platform verifier, serde, serde_json and sha2. `net.rs` probes ranges and
  validators; `pieces.rs` partitions; `job.rs` writes offsets, retries, persists
  partial progress (`.hdpart`), pauses and restores. `check.rs` SHA-256 and
  Windows Zone.Identifier. Reuse subject to the corrections below.
* `hd-torrent`: separate subsystem based on torwatch, patched `librqbit` 9.1.0
  and dualstack sockets, Tokio, Axum and media/HLS libraries. Do not make
  streaming, codecs or seeding mandatory for HTTP. Verify selection, restart,
  memory use and consent before enabling torrent traffic; no live torrent tests.
* `hyperdownload`: separate executable, JSON-RPC hub, native messaging host,
  registration and launch logic. `extension/` is separate browser code.
  Workspace MIT, copyright 2026 Özer Güzel (gelenmedya); vendored librqbit
  Apache-2.0. Preserve LICENSE, patched-source attribution and applicable notices.
  Transitive dependency, codec and extension license review remains a release gate.

### Existing Stinger client (not a new downloader)

`crates/rf-app/src/hyperdownload.rs` connects on demand, reads `rpc.json`
(port and secret) from the add-on data directory and POSTs JSON-RPC 2.0 to
loopback `/jsonrpc` with aria2-style token authentication. `aria2.getVersion`,
`addUri`, `addTorrent`, `tellStatus`, `pause`, `unpause`, `remove`,
`removeDownloadResult`, `shutdown` are used. `downloads_view.rs` and
`torrent_choice.rs` provide UI and file selection. Native host identity
`com.gelenmedya.hyperdownload` belongs to the original add-on, not Stinger.
No user data or RPC secrets read during this investigation.

Between base and release these three client files change +171/−13; none
changes between release and pinned main. Other relevant commits: `836cf5ff`
separate window, `083e1d9b` per-window tab, `04265842` pending magnet metadata,
`2cb6d4c4` browser instructions. `4f3d053c` changes proxy handling for the
**add-on catalog and installation**; it does not prove downloads use system proxy.

## Decisions for SD-002 and SD-003 (proposed, not implemented)

1. Keep `stinger-download.exe` independent of the GUI lifetime; no service.
   One writer per queue. Versioned, user-scoped IPC, authenticated discovery
   with restrictive permissions, loopback bypasses all proxies. No shutdown
   on file-manager close. Reconnect and query a snapshot after a crash.
2. Keep the piece scheduler and positional writes, but `net.rs:112–125` checks
   status and start, not the full returned interval. Require matching end,
   total, byte count and identity encoding. Do not mix representations after
   a 200/416 or a validator change. `job.rs` allows a saved validator to be
   absent; instead restart when identity is unverifiable. Bounded retries,
   aggregate rate and parallelism limits. Validate system proxy separately.
3. Checkpoint only completed writes, never reserved ranges. Throttle UI events;
   track committed bytes and monotonic time, unknown ETA for insufficient data.
   Protect state and redact errors; never persist cookies or signed URLs in logs.
   Replace check-then-rename at `job.rs:562` with exclusive publication; retain
   provenance including Windows Internet zone, without exposing URL secrets.
   No execution on completion. Test checksum failure, disk full and late collisions.
4. Separate Stinger browser manifests and extension IDs, explicit opt-in,
   authenticated handoff with acknowledgement before the browser relinquishes a
   download. Do not modify the installed HyperDownload host. Keep shutdown,
   removal and opening completed files explicit user actions.

## SD-004 — provider boundary, not a MEGA implementation

Queue owns scheduling, cancellation, progress, persistence and final publication.
Provider operations: resolve an opaque source reference to metadata and resume
capabilities; open a validated range or stream; verify provider integrity;
report authentication required, retry time, quota or terminal error. Persist
only opaque credential references. For encrypted providers count verified
plaintext written, not received ciphertext. Do not resume without authenticated
state. No credentials imported, existing Stinger Mega not inspected or changed.
Before selection: check supported API and library license, key storage, streaming
integrity, quotas, restart and allowed test accounts. No quota workarounds.

## Validation boundary

See BENCHMARKS SD-001. The standalone HTTP engine ran against a controlled
loopback server using compatible cached dependencies. No full locked upstream
build, browser, proxy, explicit timeout, torrent, MEGA or Stinger IPC acceptance.
