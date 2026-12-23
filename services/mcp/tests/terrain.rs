use nucleation_mcp::session::{chunk_of, Workspace, WorkspaceKind};
use serde_json::json;

#[test]
fn section_reads_and_summary_match_the_world() {
    let mut ws = Workspace::new("terrain", WorkspaceKind::Schematic);
    assert_eq!(ws.summary_json()["chunks"], 0);
    for x in [-17, -16, -1, 0, 15, 16, 48] {
        ws.schematic
            .set_block_from_string(x, -1, 16, "minecraft:oak_log[axis=z]")
            .unwrap();
    }
    let summary = ws.summary_json();
    assert_eq!(summary["blocks"], 7);
    assert_eq!(summary["chunks"], 5);
    assert_eq!(summary["bounds"]["min"], json!([-17, -1, 16]));
    let cells = ws.snapshot_cells();
    for cx in [-2, -1, 0, 1, 2, 3, i32::MAX, i32::MIN] {
        let chunk = ws.chunk_blocks_json(cx, -1, 1, false);
        let expected: Vec<_> = cells
            .keys()
            .filter(|&&(x, y, z)| chunk_of(x, y, z) == [cx, -1, 1])
            .collect();
        assert_eq!(chunk["count"], expected.len());
        for (entry, &&(x, _, _)) in chunk["blocks"]
            .as_array()
            .unwrap()
            .iter()
            .zip(expected.iter())
        {
            assert_eq!(entry["x"], x);
            assert_eq!(entry["properties"]["axis"], "z");
        }
    }
}
