//! SF-008: the name index must leave the disk and the CPU to a transfer, and must not build while one runs.
//!
//! Starts the indexer on a temporary tree while the app is "busy" (as a transfer makes it) and checks that nothing is walked or
//! saved; then ends the busy mark and waits for the index to be ready. This is the gate that `status_center` sets around
//! transfers and deletes (`rf_win::activity`). Run: `cargo run --release -p rf-win --example index_busy_gate`.

use std::time::{Duration, Instant};

use rf_win::indexer::{self, State};

fn main() -> anyhow::Result<()> {
    // (the walk itself is not the subject here: idle at once, so that only the busy mark can hold it)
    unsafe { std::env::set_var("RUSTYFILES_INDEX_IDLE_SECS", "0") };
    let base = std::env::temp_dir().join(format!("rf-index-gate-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let root = base.join("root");
    let dir = base.join("index");
    for i in 0..50 {
        let d = root.join(format!("sub{i}"));
        std::fs::create_dir_all(&d)?;
        std::fs::write(d.join("a.txt"), b"x")?;
    }
    let busy = rf_win::activity::begin();
    // (a fresh root: the indexer is told where to save)
    let root_for_search = root.clone();
    indexer::start(vec![root.clone()], dir.clone());
    let t = Instant::now();
    std::thread::sleep(Duration::from_secs(4));
    let building = indexer::status().first().is_some_and(|(_, s, _, _)| *s == State::Building);
    let saved = std::fs::read_dir(&dir).map(|rd| rd.count()).unwrap_or(0);
    println!("busy for 4 s: state building={building}, saved index files={saved}");
    assert!(building, "the index must still be waiting");
    assert_eq!(saved, 0, "nothing may be walked or saved while a transfer runs");
    drop(busy);
    let ready = loop {
        if let Some((_, s, live, bytes)) = indexer::status().first()
            && *s == State::Ready
        {
            break Some((*live, *bytes));
        }
        if t.elapsed() > Duration::from_secs(60) {
            break None;
        }
        std::thread::sleep(Duration::from_millis(200));
    };
    let ready = ready.expect("the index must be built once the app is no longer busy");
    println!("after the transfer ended: ready in {:.1} s, {} entries, {} KB", t.elapsed().as_secs_f32(), ready.0, ready.1 / 1024);
    assert!(ready.0 >= 50, "the walk found the tree: {} entries", ready.0);
    let found = indexer::search("a.txt", &root_for_search, true, 10);
    println!("search in the built index: {} hits", found.as_ref().map_or(0, |v| v.len()));
    assert!(found.is_some_and(|v| !v.is_empty()), "the built index answers a search");
    // (the saved file appears once the walk is saved)
    let ok = (0..100).any(|_| {
        if std::fs::read_dir(&dir).map(|rd| rd.count()).unwrap_or(0) > 0 {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
        false
    });
    indexer::stop();
    assert!(ok, "the built index is saved");
    println!("the index waited out the transfer and then built and saved: PASSED");
    let _ = std::fs::remove_dir_all(&base);
    Ok(())
}
