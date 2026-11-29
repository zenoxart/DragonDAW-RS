//! What each stock effect costs on the audio thread at its default settings: the mean time per
//! 512-sample stereo block at 48 kHz, as a share of the 10.7 ms that block lasts.
//!
//! `cargo test --release -p dragon-engine --test cpu_cost -- --ignored --nocapture` prints the table.

use dragon_engine::effects::{create, registry};
use std::time::Instant;

#[test]
#[ignore]
fn cost_table() {
    let rate = 48_000.0;
    let n = 48_000 * 4;
    let l: Vec<f32> = (0..n).map(|i| (i as f32 * 0.031).sin() * 0.3 + ((i * 7919 % 1000) as f32 / 1000.0 - 0.5) * 0.1).collect();
    let mut rows = Vec::new();
    for def in registry() {
        let params = def.params.iter().map(|p| (p.id.to_string(), p.default)).collect();
        let mut e = create(def.id, rate, &params).unwrap();
        let (mut a, mut b) = (l.clone(), l.clone());
        // Warm up one second, then time the rest.
        e.process(&mut a[..48_000], &mut b[..48_000], None);
        let t = Instant::now();
        for (ca, cb) in a[48_000..].chunks_mut(512).zip(b[48_000..].chunks_mut(512)) {
            e.process(ca, cb, None);
        }
        let blocks = ((n - 48_000) / 512) as f64;
        let us = t.elapsed().as_secs_f64() * 1e6 / blocks;
        rows.push((us, def.id));
    }
    rows.sort_by(|a, b| b.0.total_cmp(&a.0));
    for (us, id) in rows {
        println!("{id:16} {us:8.1} µs  {:5.2} % of real time", us / 10_666.7 * 100.0);
    }
}
