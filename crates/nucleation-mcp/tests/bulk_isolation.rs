use nucleation_mcp::{
    domains::build_registry,
    registry::OpSpec,
    session::{SessionManager, WorkspaceKind},
};
use serde_json::json;
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

#[test]
fn edge_clears_preserve_bounds_index_order_and_undo() {
    let sessions = SessionManager::new();
    sessions
        .create("floor", WorkspaceKind::Schematic, false, None, None)
        .unwrap();
    let registry = build_registry();
    let run = |op, args| {
        registry
            .invoke(&sessions, "floor", op, &args, true)
            .unwrap()
    };
    run(
        "schematic.fill",
        json!({"min":[-64,0,0],"max":[63,1,63],"state":"stone"}),
    );
    run(
        "schematic.fill",
        json!({"min":[63,0,63],"max":[-64,0,0],"state":"air"}),
    );
    let mut cells: Vec<_> = (-64..64)
        .map(|x| json!({"pos":[x,1,0],"state":"air"}))
        .collect();
    cells.push(json!({"pos":[-64,1,0],"state":"minecraft:stone"}));
    cells.push(json!({"pos":[-64,1,0],"state":"glass"}));
    run("schematic.set_blocks", json!({"blocks":cells}));
    sessions
        .with_ws("floor", |w| {
            assert_eq!(w.block_count(), 128 * 63 + 1);
            assert_eq!(w.bounds(), Some(([-64, 1, 0], [63, 1, 63])));
            assert_eq!(
                w.cell_state(-64, 1, 0, false).as_deref(),
                Some("minecraft:glass")
            );
            assert_eq!(
                w.schematic.default_region.get_tight_bounds().unwrap().min,
                (-64, 1, 0)
            );
            assert_eq!(w.undo.len(), 3);
            assert_eq!(
                w.undo
                    .last()
                    .unwrap()
                    .schematic
                    .default_region
                    .count_non_air_blocks(),
                8192
            );
            Ok(())
        })
        .unwrap();
}

#[test]
fn blocked_edit_does_not_block_lists_reads_or_another_writer() {
    let dir = std::env::temp_dir().join(format!("nucleation-isolation-{}", uuid::Uuid::new_v4()));
    let sessions = SessionManager::new_with_state_dir(Some(dir.clone()));
    for id in ["a", "b"] {
        sessions
            .create(id, WorkspaceKind::Schematic, false, None, None)
            .unwrap();
    }
    let mut registry = build_registry();
    let (started, ready) = mpsc::channel();
    let (finish, wait) = mpsc::channel();
    let wait = Mutex::new(wait);
    registry.register(OpSpec {
        name: "test.pause",
        domain: "test",
        summary: "",
        tags: &[],
        mutates: true,
        long_running: false,
        args_schema: json!({}),
        ts_sig: "",
        handler: Arc::new(move |s, id, _| {
            s.with_ws_mut(id, |w| {
                assert_eq!(w.block_count(), 1);
                started.send(()).unwrap();
                wait.lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(8))
                    .unwrap();
                Err("intentional rollback".into())
            })
        }),
    });
    let sessions2 = sessions.clone();
    let registry2 = registry.clone();
    let fill = json!({"min":[0,0,0],"max":[0,0,0],"state":"stone"});
    let steps = [
        json!({"op":"schematic.fill","args":fill}),
        json!({"op":"test.pause","args":{}}),
    ];
    let worker = std::thread::spawn(move || registry2.execute_batch(&sessions2, "a", &steps, true));
    ready.recv_timeout(Duration::from_secs(3)).unwrap();
    assert_eq!(sessions.list()[0]["blocks"], 0);
    assert!(sessions.close("a").is_err());
    assert!(sessions.with_ws_mut("a", |_| Ok(())).is_err());
    registry
        .invoke(&sessions, "b", "schematic.fill", &fill, true)
        .unwrap();
    assert_eq!(sessions.with_ws("b", |w| Ok(w.block_count())).unwrap(), 1);
    assert_eq!(sessions.with_ws("a", |w| Ok(w.block_count())).unwrap(), 0);
    // An autosave triggered by B must not make A's uncommitted edits durable.
    sessions.persist_state().unwrap();
    let restored = SessionManager::new_with_state_dir(Some(dir.clone()));
    assert_eq!(restored.list()[0]["blocks"], 0);
    assert_eq!(restored.list()[1]["blocks"], 1);
    std::fs::remove_dir_all(dir).unwrap();
    finish.send(()).unwrap();
    assert!(worker
        .join()
        .unwrap()
        .unwrap_err()
        .contains("intentional rollback"));
    assert_eq!(sessions.list()[0]["revision"], 0);
    assert_eq!(sessions.list()[1]["revision"], 1);
    registry
        .invoke(&sessions, "a", "schematic.fill", &fill, true)
        .unwrap();
    assert_eq!(sessions.list()[0]["revision"], 1);
}
