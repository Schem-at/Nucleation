//! `<state_dir>/session.json` when several servers share it.
//!
//! Each agent usually starts its own `nucleation mcp`, next to the daemon, and all of
//! them use the same workfolder. Each keeps its workspaces in memory, so a server that
//! simply wrote what it has would erase what the others saved since it started. Instead,
//! every save takes a lock, merges with the file, and replaces it atomically.

use std::collections::BTreeMap;
use std::fs::{File, TryLockError};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use serde_json::{json, Map, Value};

use crate::session::now_unix_ms;
use crate::workfolder::atomic_write;

/// A save holds the lock for well under a second.
const LOCK_TIMEOUT: Duration = Duration::from_secs(10);

/// Everything in the file, by id. Values are the JSON of one workspace, note or generator.
#[derive(Clone, Default)]
pub(crate) struct State {
    pub workspaces: BTreeMap<String, Value>,
    pub notes: BTreeMap<u64, Value>,
    pub generators: BTreeMap<String, Value>,
    pub next_note_id: u64,
}

impl State {
    pub fn parse(root: &Value) -> Self {
        let list = |key: &str| root[key].as_array().cloned().unwrap_or_default();
        let notes: BTreeMap<u64, Value> = list("notes")
            .into_iter()
            .filter_map(|n| Some((n["id"].as_u64()?, n)))
            .collect();
        let after_last = notes.keys().last().map_or(1, |id| id + 1);
        Self {
            workspaces: list("workspaces")
                .into_iter()
                .filter_map(|w| Some((w["id"].as_str()?.to_owned(), w)))
                .collect(),
            generators: root["generators"]
                .as_object()
                .map(|m| m.clone().into_iter().collect())
                .unwrap_or_default(),
            next_note_id: root["nextNoteId"].as_u64().unwrap_or(0).max(after_last),
            notes,
        }
    }

    fn to_json(&self) -> Value {
        json!({
            "version": 1,
            "savedAtMs": now_unix_ms(),
            "nextNoteId": self.next_note_id,
            "notes": self.notes.values().collect::<Vec<_>>(),
            "generators": self.generators.iter().map(|(k, v)| (k.clone(), v.clone())).collect::<Map<_, _>>(),
            "workspaces": self.workspaces.values().collect::<Vec<_>>()
        })
    }
}

/// What tells two versions of a workspace apart. Not the schematic itself: its encoding
/// contains the time of writing, and every edit of it changes the revision.
fn workspace_version(ws: &Value) -> Value {
    let checkpoints: BTreeMap<&String, &Value> = ws["checkpoints"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(label, c)| (label, &c["revision"]))
        .collect();
    json!([
        ws["kind"],
        ws["revision"],
        ws["updatedAtMs"],
        ws["ownerAgent"],
        ws["description"],
        ws["dependencies"],
        checkpoints
    ])
}

fn whole(value: &Value) -> Value {
    value.clone()
}

/// The versions this server's own copies are based on: what each was when it was last
/// read from or written to the file.
#[derive(Default)]
struct Base {
    workspaces: BTreeMap<String, Value>,
    notes: BTreeMap<u64, Value>,
    generators: BTreeMap<String, Value>,
}

/// Merges one kind of entry. `keep_both` stores, under another id, a version from the
/// file that was changed there while this server changed its own.
fn merge<K: Ord + Clone>(
    ours: &BTreeMap<K, Value>,
    mut disk: BTreeMap<K, Value>,
    base: &mut BTreeMap<K, Value>,
    version: fn(&Value) -> Value,
    mut keep_both: impl FnMut(&mut BTreeMap<K, Value>, &K, Value),
) -> BTreeMap<K, Value> {
    // Entries that are gone here were deleted here, unless someone else changed them since.
    base.retain(|id, seen| {
        if ours.contains_key(id) {
            return true;
        }
        if disk.get(id).is_some_and(|d| version(d) == *seen) {
            disk.remove(id);
        }
        false
    });
    let mut displaced = Vec::new();
    for (id, value) in ours {
        let here = version(value);
        let seen = base.get(id);
        let changed_here = seen != Some(&here);
        match disk.get(id).map(version) {
            Some(there) if there == here => {}
            // Changed or deleted by another server, and not here.
            _ if !changed_here => continue,
            Some(there) if seen != Some(&there) => {
                displaced.push((id.clone(), disk[id].clone()));
            }
            _ => {}
        }
        disk.insert(id.clone(), value.clone());
        base.insert(id.clone(), here);
    }
    for (id, value) in displaced {
        keep_both(&mut disk, &id, value);
    }
    disk
}

pub(crate) struct StateFile {
    dir: PathBuf,
    /// Marks the entries this server wrote, to name the copies kept after a conflict.
    writer: String,
    base: Base,
    /// The file as this server last wrote it, if it then held nothing but its own entries.
    /// While that has not changed there is nothing to merge.
    sole: Option<(SystemTime, u64)>,
}

impl StateFile {
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            writer: uuid::Uuid::new_v4().simple().to_string()[..8].to_owned(),
            base: Base::default(),
            sole: None,
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn path(&self) -> PathBuf {
        self.dir.join("session.json")
    }

    /// The server has taken over `state` as its own.
    pub fn loaded(&mut self, state: &State) {
        let versions = |m: &BTreeMap<String, Value>, f: fn(&Value) -> Value| {
            m.iter().map(|(k, v)| (k.clone(), f(v))).collect()
        };
        self.base = Base {
            workspaces: versions(&state.workspaces, workspace_version),
            notes: state.notes.clone(),
            generators: versions(&state.generators, whole),
        };
    }

    /// Moves a file that cannot be read out of the way, where it can still be recovered.
    pub fn set_aside(&self, why: &str) {
        let backup = self
            .dir
            .join(format!("session.unreadable-{}.json", now_unix_ms()));
        let kept = match std::fs::rename(self.path(), &backup) {
            Ok(()) => format!("kept as {}", backup.display()),
            Err(err) => format!("could not be moved aside: {err}"),
        };
        eprintln!(
            "nucleation-mcp warning: failed to restore state from {}: {why}; the file was {kept}",
            self.path().display()
        );
    }

    fn lock(&self) -> Result<File, String> {
        let path = self.dir.join("session.lock");
        let fail = |e: std::io::Error| format!("lock {}: {e}", path.display());
        let file = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .map_err(fail)?;
        let deadline = Instant::now() + LOCK_TIMEOUT;
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(file),
                Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(TryLockError::WouldBlock) => {
                    return Err(format!(
                        "another server has held {} for {}s",
                        path.display(),
                        LOCK_TIMEOUT.as_secs()
                    ));
                }
                Err(TryLockError::Error(e)) => return Err(fail(e)),
            }
        }
    }

    fn stamp(&self) -> Option<(SystemTime, u64)> {
        let meta = std::fs::metadata(self.path()).ok()?;
        Some((meta.modified().ok()?, meta.len()))
    }

    /// `None` if there is no file, or none that can be read.
    fn read(&self) -> Option<State> {
        let raw = match std::fs::read(self.path()) {
            Ok(raw) => raw,
            Err(e) => {
                if e.kind() != std::io::ErrorKind::NotFound {
                    self.set_aside(&e.to_string());
                }
                return None;
            }
        };
        serde_json::from_slice(&raw)
            .map(|root| State::parse(&root))
            .map_err(|e| self.set_aside(&e.to_string()))
            .ok()
    }

    /// Merges `ours`, everything this server has, into the file. Returns the id to give
    /// the next note.
    pub fn save(&mut self, mut ours: State) -> Result<u64, String> {
        std::fs::create_dir_all(&self.dir)
            .map_err(|e| format!("create state dir {}: {e}", self.dir.display()))?;
        for ws in ours.workspaces.values_mut() {
            ws["savedBy"] = json!(self.writer);
        }
        let _lock = self.lock()?;

        let merged = if self.sole.is_some() && self.sole == self.stamp() {
            self.loaded(&ours);
            ours.clone()
        } else {
            let disk = self.read().unwrap_or_else(|| {
                // Nobody deleted the workspaces one by one, so write them all again.
                self.base = Base::default();
                State::default()
            });
            self.merge_with(disk, &ours)
        };
        let bytes = serde_json::to_vec_pretty(&merged.to_json())
            .map_err(|e| format!("serialize session state: {e}"))?;
        self.sole = None;
        atomic_write(&self.path(), &bytes)?;
        if merged.workspaces.keys().eq(ours.workspaces.keys())
            && merged
                .workspaces
                .values()
                .all(|w| w["savedBy"] == self.writer)
            && merged.notes == ours.notes
            && merged.generators == ours.generators
        {
            self.sole = self.stamp();
        }
        Ok(merged.next_note_id)
    }

    fn merge_with(&mut self, disk: State, ours: &State) -> State {
        let mut next_note_id = ours.next_note_id.max(disk.next_note_id);
        let keep_named = |field: &'static str| {
            move |all: &mut BTreeMap<String, Value>, id: &String, mut value: Value| {
                let untouched = value["revision"] == 0
                    && value["schematicLitematicB64"].is_null()
                    && value["hdl"]["cells"].as_array().is_none_or(Vec::is_empty);
                if field == "id" && untouched {
                    return; // Everyone starts with an empty "default".
                }
                // One copy per server, so that two that keep changing the same
                // workspace do not fill the file.
                let writer = value["savedBy"].as_str().unwrap_or("other").to_owned();
                let copy = format!("{id}-conflict-{writer}");
                eprintln!(
                    "nucleation-mcp warning: {id:?} was also changed by another server; its version was saved as {copy:?}"
                );
                value[field] = json!(copy);
                all.insert(copy, value);
            }
        };
        let workspaces = merge(
            &ours.workspaces,
            disk.workspaces,
            &mut self.base.workspaces,
            workspace_version,
            keep_named("id"),
        );
        let generators = merge(
            &ours.generators,
            disk.generators,
            &mut self.base.generators,
            whole,
            keep_named("name"),
        );
        // Two servers number their notes alike, so equal ids are usually different notes.
        let notes = merge(
            &ours.notes,
            disk.notes,
            &mut self.base.notes,
            whole,
            |all, _, mut note| {
                note["id"] = json!(next_note_id);
                all.insert(next_note_id, note);
                next_note_id += 1;
            },
        );
        State {
            workspaces,
            notes,
            generators,
            next_note_id,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Dir(PathBuf);

    impl Dir {
        fn new() -> Self {
            Self(std::env::temp_dir().join(format!("nucleation-state-{}", uuid::Uuid::new_v4())))
        }

        fn on_disk(&self) -> State {
            State::parse(
                &serde_json::from_slice(&std::fs::read(self.0.join("session.json")).unwrap())
                    .unwrap(),
            )
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// One server: its memory, and its view of the file.
    struct Server {
        file: StateFile,
        state: State,
    }

    impl Server {
        fn start(dir: &Dir) -> Self {
            let mut file = StateFile::new(dir.0.clone());
            let state = file.read().unwrap_or_default();
            file.loaded(&state);
            Self { file, state }
        }

        /// Each version also gets other schematic bytes, as an encoder that writes the
        /// time would give the same schematic.
        fn edit(&mut self, id: &str, revision: u64) -> &mut Self {
            self.state.workspaces.insert(
                id.into(),
                json!({"id": id, "revision": revision, "schematicLitematicB64": self.file.writer}),
            );
            self
        }

        fn note(&mut self, body: &str) -> &mut Self {
            let id = self.state.next_note_id.max(1);
            self.state.notes.insert(id, json!({"id": id, "body": body}));
            self.state.next_note_id = id + 1;
            self
        }

        fn save(&mut self) {
            self.state.next_note_id = self.file.save(self.state.clone()).unwrap();
        }
    }

    fn revisions(state: &State) -> Vec<(String, u64)> {
        state
            .workspaces
            .iter()
            .map(|(id, w)| (id.clone(), w["revision"].as_u64().unwrap()))
            .collect()
    }

    fn pairs(expected: &[(&str, u64)]) -> Vec<(String, u64)> {
        expected.iter().map(|&(id, r)| (id.into(), r)).collect()
    }

    #[test]
    fn servers_keep_each_others_work() {
        let dir = Dir::new();
        let (mut a, mut b) = (Server::start(&dir), Server::start(&dir));
        a.edit("a", 1).note("from a").save();
        b.edit("b", 1).note("from b").save();
        a.edit("a", 2).save();
        assert_eq!(revisions(&dir.on_disk()), pairs(&[("a", 2), ("b", 1)]));
        let bodies: Vec<Value> = dir
            .on_disk()
            .notes
            .values()
            .map(|n| n["body"].clone())
            .collect();
        assert_eq!(bodies, ["from b", "from a"], "both had id 1");
        a.note("later").save();
        assert_eq!(dir.on_disk().notes.len(), 3);
    }

    #[test]
    fn an_old_copy_does_not_replace_a_newer_one() {
        let dir = Dir::new();
        Server::start(&dir).edit("shared", 1).save();
        let (mut a, mut b) = (Server::start(&dir), Server::start(&dir));
        b.edit("shared", 2).save();
        a.edit("other", 1).save();
        assert_eq!(
            revisions(&dir.on_disk()),
            pairs(&[("other", 1), ("shared", 2)])
        );
    }

    #[test]
    fn both_versions_survive_a_conflict_and_the_file_stays_small() {
        let dir = Dir::new();
        Server::start(&dir).edit("shared", 1).save();
        let (mut a, mut b) = (Server::start(&dir), Server::start(&dir));
        for round in 1..10 {
            b.edit("shared", 10 * round).save();
            a.edit("shared", 10 * round + 1).save();
        }
        let mut expected = pairs(&[("shared", 91)]);
        expected.push((format!("shared-conflict-{}", a.file.writer), 81));
        expected.push((format!("shared-conflict-{}", b.file.writer), 90));
        expected.sort();
        assert_eq!(revisions(&dir.on_disk()), expected);
    }

    #[test]
    fn deletions_stay_deleted_unless_someone_still_works_on_it() {
        let dir = Dir::new();
        Server::start(&dir).edit("x", 1).edit("y", 1).save();
        let (mut a, mut b) = (Server::start(&dir), Server::start(&dir));
        b.edit("y", 2).save();
        a.state.workspaces.clear();
        a.save();
        assert_eq!(revisions(&dir.on_disk()), pairs(&[("y", 2)]));
        b.save();
        assert_eq!(
            revisions(&dir.on_disk()),
            pairs(&[("y", 2)]),
            "b only has an old copy of x"
        );
        b.edit("x", 2).save();
        assert_eq!(revisions(&dir.on_disk()), pairs(&[("x", 2), ("y", 2)]));
    }

    #[test]
    fn a_missing_or_broken_file_is_written_in_full() {
        let dir = Dir::new();
        let mut a = Server::start(&dir);
        a.edit("a", 1).save();
        std::fs::remove_file(dir.0.join("session.json")).unwrap();
        a.save();
        assert_eq!(revisions(&dir.on_disk()), pairs(&[("a", 1)]));
        std::fs::write(dir.0.join("session.json"), "{\"workspaces\": [").unwrap();
        a.save();
        assert_eq!(revisions(&dir.on_disk()), pairs(&[("a", 1)]));
        let kept = std::fs::read_dir(&dir.0)
            .unwrap()
            .filter(|e| {
                let name = e.as_ref().unwrap().file_name();
                name.to_string_lossy().starts_with("session.unreadable-")
            })
            .count();
        assert_eq!(kept, 1);
    }

    #[test]
    fn two_empty_defaults_are_no_conflict() {
        let dir = Dir::new();
        let empty =
            |t: u64| json!({"id": "default", "kind": "hdl", "revision": 0, "updatedAtMs": t});
        let (mut a, mut b) = (Server::start(&dir), Server::start(&dir));
        a.state.workspaces.insert("default".into(), empty(1));
        a.save();
        b.state.workspaces.insert("default".into(), empty(2));
        b.save();
        assert_eq!(dir.on_disk().workspaces.len(), 1);
    }

    #[test]
    fn simultaneous_saves_lose_nothing() {
        let dir = Dir::new();
        std::thread::scope(|s| {
            for n in 0..8 {
                let dir = &dir;
                s.spawn(move || {
                    let mut server = Server::start(dir);
                    for revision in 1..=20 {
                        server.edit(&format!("ws{n}"), revision).save();
                    }
                });
            }
        });
        let expected: Vec<_> = (0..8).map(|n| (format!("ws{n}"), 20)).collect();
        assert_eq!(revisions(&dir.on_disk()), expected);
        let mut files: Vec<_> = std::fs::read_dir(&dir.0)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        files.sort();
        assert_eq!(
            files,
            ["session.json", "session.lock"],
            "no temporary files are left"
        );
    }
}
