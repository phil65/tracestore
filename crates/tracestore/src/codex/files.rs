//! Where the rollouts are: `sessions/<year>/<month>/<day>/` and `archived_sessions/` in
//! `~/.codex`, named `rollout-<time>-<thread ID>.jsonl`. After a thread was taken back to an
//! earlier turn, it goes on in a new file: `rollout-<time>-<thread ID>_<rollout ID>.jsonl`.
//! Files that weren't used for a while are compressed (`.jsonl.zst`).

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use serde::Deserialize;

use crate::Error;
use crate::text::RawText;

const FOLDERS: [&str; 2] = ["sessions", "archived_sessions"];
const PACKED: &str = "zst";

/// The IDs in a rollout's name.
struct Name<'a> {
    time: &'a str,
    thread: &'a str,
    rollout: &'a str,
}

fn parse(name: &str) -> Option<Name<'_>> {
    let name = name.strip_suffix(".zst").unwrap_or(name);
    let core = name.strip_prefix("rollout-")?.strip_suffix(".jsonl")?;
    let (time, ids) = (core.get(..19)?, core.get(19..)?.strip_prefix('-')?);
    let (thread, rollout) = ids.split_once('_').unwrap_or((ids, ids));
    Some(Name {
        time,
        thread,
        rollout,
    })
}

fn name(path: &Path) -> Option<Name<'_>> {
    parse(path.file_name()?.to_str()?)
}

/// The thread's ID in a rollout's name.
pub(crate) fn thread_id(path: &Path) -> Option<&str> {
    Some(name(path)?.thread)
}

pub(super) fn is_packed(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension == PACKED)
}

/// Every rollout in a folder, sorted. One that is there twice, packed and not, once.
fn list(folder: &Path) -> Result<Vec<PathBuf>, Error> {
    let failed = |path: &Path, source| Error::Io {
        path: path.to_owned(),
        source,
    };
    let mut found = Vec::new();
    let mut folders = vec![folder.to_owned()];
    while let Some(folder) = folders.pop() {
        let entries = match std::fs::read_dir(&folder) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(failed(&folder, error)),
        };
        for entry in entries {
            let entry = entry.map_err(|error| failed(&folder, error))?;
            let path = entry.path();
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                folders.push(path);
            } else if name(&path).is_some() {
                found.push(path);
            }
        }
    }
    // "x.jsonl" comes right before "x.jsonl.zst"
    found.sort_unstable();
    found.dedup_by(|packed, plain| is_packed(packed) && packed.with_extension("") == **plain);
    Ok(found)
}

/// The current rollout of every thread in `home`, the last created first.
///
/// # Errors
/// If a folder can't be listed. It is fine if there is none.
pub fn rollouts(home: &Path, archived: bool) -> Result<Vec<PathBuf>, Error> {
    let mut newest: HashMap<String, PathBuf> = HashMap::new();
    for folder in &FOLDERS[..if archived { 2 } else { 1 }] {
        for path in list(&home.join(folder))? {
            let Some(Name { thread, .. }) = name(&path) else {
                continue;
            };
            let key = |path: &Path| {
                name(path).map(|name| (name.time.to_owned(), name.rollout.to_owned()))
            };
            match newest.get_mut(thread) {
                Some(known) if key(known) >= key(&path) => {}
                Some(known) => *known = path,
                None => _ = newest.insert(thread.to_owned(), path),
            }
        }
    }
    let mut paths: Vec<PathBuf> = newest.into_values().collect();
    paths.sort_unstable_by(|a, b| b.file_name().cmp(&a.file_name()));
    Ok(paths)
}

/// What is looked up in the folder of the rollouts read, once.
#[derive(Default)]
pub(crate) struct Homes(Mutex<HashMap<PathBuf, Arc<Home>>>);

pub(crate) struct Home {
    path: PathBuf,
    /// Rollout ID -> path
    rollouts: OnceLock<HashMap<String, PathBuf>>,
    /// Thread ID -> the name given to it
    names: OnceLock<HashMap<String, String>>,
}

impl Homes {
    /// The `~/.codex` that a rollout is in; its folder if it is somewhere else.
    pub fn of(&self, rollout: &Path) -> Arc<Home> {
        let path = rollout
            .ancestors()
            .skip(1)
            .find(|path| {
                path.file_name()
                    .is_some_and(|name| FOLDERS.iter().any(|folder| name == *folder))
            })
            .and_then(Path::parent)
            .or_else(|| rollout.parent())
            .unwrap_or(Path::new(""))
            .to_owned();
        self.at(path)
    }

    pub fn at(&self, path: PathBuf) -> Arc<Home> {
        let mut homes = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        homes
            .entry(path)
            .or_insert_with_key(|path| {
                Arc::new(Home {
                    path: path.clone(),
                    rollouts: OnceLock::new(),
                    names: OnceLock::new(),
                })
            })
            .clone()
    }
}

impl Home {
    pub fn rollout(&self, id: &str) -> Option<&Path> {
        let index = self.rollouts.get_or_init(|| {
            let mut index = HashMap::new();
            for folder in FOLDERS {
                for path in list(&self.path.join(folder)).unwrap_or_default() {
                    if let Some(name) = name(&path) {
                        index.entry(name.rollout.to_owned()).or_insert(path);
                    }
                }
            }
            index
        });
        index.get(id).map(PathBuf::as_path)
    }

    /// All rollouts of a thread: that one, and those it had before it was taken back.
    pub fn of_thread(&self, rollout: &Path) -> Vec<PathBuf> {
        let mut all = vec![rollout.to_owned()];
        // The first has the thread's ID
        if let Some(this) = name(rollout).filter(|name| name.thread != name.rollout) {
            self.rollout(this.thread); // Fills the index
            let index = self.rollouts.get().into_iter().flat_map(HashMap::values);
            all.extend(
                index
                    .filter(|path| thread_id(path) == Some(this.thread))
                    .cloned(),
            );
        }
        all
    }

    pub fn name(&self, thread: &str) -> Option<&str> {
        #[derive(Deserialize)]
        struct Named {
            id: String,
            thread_name: String,
        }
        let names = self.names.get_or_init(|| {
            let index = std::fs::read(self.path.join("session_index.jsonl")).unwrap_or_default();
            index
                .split(|byte| *byte == b'\n')
                .filter_map(|line| serde_json::from_slice::<Named>(line).ok())
                .map(|named| (named.id, named.thread_name)) // The last one counts
                .collect()
        });
        names
            .get(thread)
            .map(String::as_str)
            .filter(|name| !name.trim().is_empty())
    }
}

/// The lines of a rollout. If it was packed or unpacked meanwhile, those of the other file.
pub(super) fn read(path: &Path) -> Result<Vec<u8>, Error> {
    let failed = |source| Error::Io {
        path: path.to_owned(),
        source,
    };
    match read_one(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let other = if is_packed(path) {
                path.with_extension("")
            } else {
                let mut packed = OsString::from(path);
                packed.push(".");
                packed.push(PACKED);
                PathBuf::from(packed)
            };
            read_one(&other).map_err(|_| failed(error))
        }
        result => result.map_err(failed),
    }
}

/// Whether a message can have a text, or the thread goes on from another, which can have it.
pub(crate) fn can_have(path: &Path, text: &RawText) -> std::io::Result<bool> {
    let based = Some("\"history_base\":{");
    let file = std::fs::File::open(path)?;
    if is_packed(path) {
        text.is_in(zstd::stream::read::Decoder::new(file)?, based)
    } else {
        text.is_in(file, based)
    }
}

fn read_one(path: &Path) -> std::io::Result<Vec<u8>> {
    if is_packed(path) {
        zstd::stream::decode_all(std::fs::File::open(path)?)
    } else {
        std::fs::read(path)
    }
}
