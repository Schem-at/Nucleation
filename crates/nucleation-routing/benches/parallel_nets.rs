//! Run with `cargo bench -p nucleation-routing --bench parallel_nets`.
//! Fixed-length, unobstructed wires isolate the scaling of multi-net
//! bookkeeping. Includes path search and emission, excludes workspace setup.

use nucleation_routing::{router::NetRoute, Aabb, Pos, RedstoneRouter, Workspace};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::time::Instant;

fn main() {
    const REPS: usize = 11;
    println!("nets,cells,median_ms,digest");
    for count in [8, 64, 128, 256] {
        let mut router = RedstoneRouter::new();
        router.bounds = Some(Aabb::new(Pos::new(0, 1, 0), Pos::new(63, 1, 3 * count)));
        let mut initial = Workspace::new();
        let mut nets = Vec::new();
        for i in 0..count {
            let src = Pos::new(0, 1, i * 3);
            let dst = Pos::new(63, 1, i * 3);
            let label = format!("n{i}");
            for p in [src, dst] {
                initial.stone(p.offset(0, -1, 0), "plain").unwrap();
                initial.dust(p, &label).unwrap();
            }
            nets.push(NetRoute {
                src,
                dsts: vec![dst],
                label,
                friendly: vec![],
            });
        }

        let mut times = Vec::new();
        let mut digest = 0;
        for i in 0..=REPS {
            let mut ws = initial.clone();
            let start = Instant::now();
            let paths = router.route_all(&mut ws, &nets).unwrap();
            let elapsed = start.elapsed();

            let mut hash = DefaultHasher::new();
            ws.cells().hash(&mut hash);
            assert_eq!(paths.len(), nets.len());
            for route in &paths {
                assert_eq!(route.cells, 64);
                route.path.hash(&mut hash);
            }
            if i == 0 {
                digest = hash.finish();
            } else {
                assert_eq!(digest, hash.finish());
                times.push(elapsed);
            }
        }
        times.sort_unstable();
        let median_ms = times[REPS / 2].as_secs_f64() * 1000.0;
        println!("{count},{},{median_ms:.3},{digest:016x}", count * 64);
    }
}
