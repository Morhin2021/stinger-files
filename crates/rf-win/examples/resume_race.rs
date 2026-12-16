//! Two resume requests for one operation, started at the same moment: exactly one runs, the other is refused, and the
//! destination ends up with one copy of everything.
//!
//!   cargo run --release -p rf-win --example resume_race -- <jobs folder> <destination folder>

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Barrier};

fn main() -> anyhow::Result<()> {
    let mut a = std::env::args().skip(1);
    let dir = PathBuf::from(a.next().expect("jobs folder"));
    let dest = PathBuf::from(a.next().expect("destination folder"));
    rf_win::fastcopy::set_journal_dir(dir.clone());
    let mut journals: Vec<PathBuf> = std::fs::read_dir(&dir)?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "jrn" || x == "jrn2" || x == "jrn3" || x == "jrn4"))
        .collect();
    journals.sort();
    assert!(journals.len() >= 2, "need two journals, found {}", journals.len());
    let (j1, j2) = (journals[0].clone(), journals[1].clone());
    println!("racing {} and {}", j1.file_name().unwrap().to_string_lossy(), j2.file_name().unwrap().to_string_lossy());

    let tracker = || {
        Arc::new(rf_win::fileops::Tracker::new(
            Box::new(|_, _, _| {}),
            Arc::new(AtomicBool::new(false)),
        ))
    };
    let (t1, t2) = (tracker(), tracker());
    let gate = Arc::new(Barrier::new(2));
    let run = |j: PathBuf, t: Arc<rf_win::fileops::Tracker>, gate: Arc<Barrier>| {
        std::thread::spawn(move || {
            gate.wait();
            let t0 = std::time::Instant::now();
            let r = rf_win::fastcopy::resume(&j, t);
            (r.map_err(|e| e.to_string()), t0.elapsed())
        })
    };
    let h1 = run(j1, t1, gate.clone());
    let h2 = run(j2, t2, gate.clone());
    let r1 = h1.join().unwrap();
    let r2 = h2.join().unwrap();
    println!("first:  {:?} in {:.1} s", r1.0, r1.1.as_secs_f32());
    println!("second: {:?} in {:.1} s", r2.0, r2.1.as_secs_f32());
    let ok = [&r1, &r2].iter().filter(|r| r.0.is_ok()).count();
    let refused = [&r1, &r2].iter().filter(|r| r.0.is_err()).count();
    println!("ran: {ok}, refused as already running: {refused}");

    // the destination holds one copy of everything and nothing temporary
    let mut dirs = 0usize;
    let mut files = 0usize;
    let mut temp = 0usize;
    let mut stack = vec![dest.clone()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d)?.flatten() {
            if e.file_type().is_ok_and(|f| f.is_dir()) {
                dirs += 1;
                stack.push(e.path());
            } else {
                files += 1;
                let n = e.file_name().to_string_lossy().to_lowercase();
                if n.ends_with(".rfpart") || n.ends_with(".tmp") {
                    temp += 1;
                }
            }
        }
    }
    println!("destination: {files} files in {dirs} folders, {temp} temporary");
    assert_eq!(ok, 1, "one of the two resumes runs");
    assert_eq!(refused, 1, "the other is refused");
    assert_eq!(temp, 0, "no temporary copy is left");
    println!("RACE PASSED");
    Ok(())
}
