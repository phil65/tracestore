//! Which sessions there are in the stores, without reading all of them.

use std::path::{Path, PathBuf};

use jiff::Timestamp;
use rayon::prelude::*;

use super::ordered::Stop;
use super::{AgentSession, Filter, StoreError};
use crate::{Agent, Error, Store, antigravity, claude, codex, opencode, zed};

/// A session with what is only needed to look for it.
pub(crate) struct Item {
    pub session: AgentSession,
    /// All folders it is about.
    folders: Vec<String>,
    /// Of its file, or about as much.
    pub size: u64,
}

#[derive(Default)]
pub(super) struct Listing {
    pub items: Vec<Item>,
    pub errors: Vec<StoreError>,
}

impl Listing {
    fn failed(&mut self, agent: Agent, place: &Path, error: impl ToString) {
        self.errors.push(StoreError {
            agent,
            place: place.to_string_lossy().into_owned(),
            message: error.to_string(),
        });
    }

    fn extend(&mut self, other: Self) {
        self.items.extend(other.items);
        self.errors.extend(other.errors);
    }

    /// The files' sessions. One that is gone meanwhile isn't an error.
    fn read_files<T: Sync>(
        &mut self,
        agent: Agent,
        files: &[T],
        path: impl Fn(&T) -> &Path + Sync,
        (filter, stop): (&Filter, &Stop),
        read: impl Fn(&T) -> Result<Option<Item>, Error> + Sync,
    ) {
        let read: Vec<_> = files
            .par_iter()
            .filter_map(|file| {
                let metadata = path(file).metadata().ok()?;
                let modified = metadata.modified().ok();
                let modified = modified.and_then(|time| Timestamp::try_from(time).ok());
                let old = modified
                    .zip(filter.since)
                    .is_some_and(|(at, since)| at < since);
                if old || stop.reason().is_some() {
                    return None;
                }
                let item = match read(file) {
                    Ok(item) => item?,
                    Err(Error::Io { source, .. })
                        if source.kind() == std::io::ErrorKind::NotFound =>
                    {
                        return None;
                    }
                    Err(error) => return Some(Err((path(file), error))),
                };
                let session = AgentSession {
                    updated_at: item.session.updated_at.or(modified),
                    ..item.session
                };
                Some(Ok(Item {
                    session,
                    size: metadata.len(),
                    ..item
                }))
            })
            .collect();
        for result in read {
            match result {
                Ok(item) => self.items.push(item),
                Err((path, error)) => self.failed(agent, path, error),
            }
        }
    }
}

/// The stores by what is read at once: Antigravity's together, as the app's index has the CLI's
/// conversations, too, and a conversation can be in several; each other one alone.
pub(super) fn groups(stores: &[Store]) -> Vec<(Agent, Vec<PathBuf>)> {
    let (antigravity, others): (Vec<&Store>, Vec<&Store>) = stores
        .iter()
        .partition(|store| store.agent == Agent::Antigravity);
    let paths = antigravity.iter().map(|store| store.path.clone()).collect();
    let mut groups = vec![(Agent::Antigravity, paths)];
    groups.extend(others.iter().map(|it| (it.agent, vec![it.path.clone()])));
    groups.retain(|(_, paths)| !paths.is_empty());
    groups
}

/// The sessions that pass the filter, but for its text; the last active first.
pub(super) fn list(stores: &[Store], filter: &Filter, stop: &Stop) -> Listing {
    let read: Vec<Listing> = groups(stores)
        .par_iter()
        .with_max_len(1)
        .map(|(agent, paths)| match agent {
            Agent::Antigravity => list_antigravity(paths),
            Agent::Claude => list_claude(&paths[0], filter, stop),
            Agent::Codex => list_codex(&paths[0], filter, stop),
            Agent::OpenCode => list_opencode(&paths[0], filter),
            Agent::Zed => list_zed(&paths[0], filter),
        })
        .collect();
    let mut listing = Listing::default();
    read.into_iter().for_each(|found| listing.extend(found));
    listing.items.retain(|item| wanted(item, filter));
    listing.items.sort_unstable_by(|a, b| {
        let (a, b) = (&a.session, &b.session);
        b.updated_at
            .cmp(&a.updated_at)
            .then_with(|| (a.agent, &a.id, &a.path).cmp(&(b.agent, &b.id, &b.path)))
    });
    listing
}

fn has_id(filter: &Filter, id: &str) -> bool {
    filter.ids.is_empty() || filter.ids.iter().any(|wanted| wanted == id)
}

fn wanted(item: &Item, filter: &Filter) -> bool {
    let session = &item.session;
    // Who asks for a session by its ID gets it
    let is_kind = filter.subagents || !session.is_subagent || !filter.ids.is_empty();
    let in_folder = |folder: &PathBuf| {
        let mut folders = item.folders.iter();
        folders.any(|path| Path::new(path).starts_with(folder))
    };
    let after = |since| session.updated_at.is_none_or(|time| time >= since);
    let before = |until| session.started_at.is_none_or(|time| time <= until);
    is_kind
        && has_id(filter, &session.id)
        && filter.folder.as_ref().is_none_or(in_folder)
        && filter.since.is_none_or(after)
        && filter.until.is_none_or(before)
}

impl Item {
    fn new(session: AgentSession, folders: Vec<String>) -> Self {
        Self {
            session: AgentSession {
                cwd: folders.first().cloned(),
                ..session
            },
            folders,
            size: 0,
        }
    }
}

/// What is the same for all.
fn blank(agent: Agent, id: String, path: PathBuf) -> AgentSession {
    AgentSession {
        agent,
        id,
        path: Some(path),
        title: None,
        cwd: None,
        started_at: None,
        updated_at: None,
        parent_id: None,
        is_subagent: false,
        message_count: None,
        matches: Vec::new(),
    }
}

/// A transcript of Claude Code's.
pub(super) struct Transcript {
    pub path: PathBuf,
    /// The session whose subagent it is.
    parent: Option<String>,
}

fn list_claude(root: &Path, filter: &Filter, stop: &Stop) -> Listing {
    let mut listing = Listing::default();
    let subagents = filter.subagents || !filter.ids.is_empty();
    let (mut files, failed) = transcripts(root, subagents);
    for (path, error) in failed {
        listing.failed(Agent::Claude, &path, error);
    }
    files.retain(|file| has_id(filter, &stem(&file.path)));
    listing.read_files(
        Agent::Claude,
        &files,
        |file| &file.path,
        (filter, stop),
        |file| {
            let info = claude::info(&file.path)?;
            Ok(info.map(|info| {
                let session = AgentSession {
                    title: info.title,
                    started_at: info.started_at,
                    updated_at: info.updated_at,
                    parent_id: file.parent.clone(),
                    is_subagent: file.parent.is_some(),
                    ..blank(Agent::Claude, stem(&file.path), info.path)
                };
                Item::new(session, info.cwd.into_iter().collect())
            }))
        },
    );
    listing
}

fn stem(path: &Path) -> String {
    let stem = path.file_stem().unwrap_or_default();
    stem.to_string_lossy().into_owned()
}

type Failed = Vec<(PathBuf, std::io::Error)>;

/// The transcripts in `<root>/projects/<project>/`, and those of subagents, anywhere in
/// `<project>/<session>/subagents/`.
pub(super) fn transcripts(root: &Path, subagents: bool) -> (Vec<Transcript>, Failed) {
    let projects = root.join("projects");
    let projects: Vec<PathBuf> = match folder(&projects) {
        Ok(entries) => entries,
        Err(error) => return (Vec::new(), vec![(projects, error)]),
    };
    let is_transcript = |path: &Path| path.extension().is_some_and(|it| it == "jsonl");
    let read: Vec<(Vec<Transcript>, Failed)> = projects
        .into_par_iter()
        .map(|project| {
            let (mut found, mut failed) = (Vec::new(), Vec::new());
            let entries = match folder(&project) {
                Ok(entries) => entries,
                // A file among the projects
                Err(error) if error.kind() == std::io::ErrorKind::NotADirectory => Vec::new(),
                Err(error) => {
                    failed.push((project, error));
                    Vec::new()
                }
            };
            for path in entries {
                if is_transcript(&path) {
                    found.push(Transcript { path, parent: None });
                } else if subagents && path.extension().is_none() {
                    let parent = path.file_name().unwrap_or_default();
                    let parent = parent.to_string_lossy().into_owned();
                    let mut folders = vec![path.join("subagents")];
                    while let Some(path) = folders.pop() {
                        // Most sessions have no such folder
                        for entry in std::fs::read_dir(&path).into_iter().flatten().flatten() {
                            let path = entry.path();
                            if is_transcript(&path) {
                                let parent = Some(parent.clone());
                                found.push(Transcript { path, parent });
                            } else if entry.file_type().is_ok_and(|it| it.is_dir()) {
                                // Not a link, which can lead back
                                folders.push(path);
                            }
                        }
                    }
                }
            }
            (found, failed)
        })
        .collect();
    let (found, failed): (Vec<_>, Vec<_>) = read.into_iter().unzip();
    (
        found.into_iter().flatten().collect(),
        failed.into_iter().flatten().collect(),
    )
}

fn folder(path: &Path) -> std::io::Result<Vec<PathBuf>> {
    let entries = std::fs::read_dir(path)?;
    entries.map(|entry| Ok(entry?.path())).collect()
}

fn list_codex(home: &Path, filter: &Filter, stop: &Stop) -> Listing {
    let mut listing = Listing::default();
    let mut paths = match codex::rollouts(home, true) {
        Ok(paths) => paths,
        Err(error) => {
            listing.failed(Agent::Codex, home, error);
            return listing;
        }
    };
    paths.retain(|path| codex::thread_id(path).is_some_and(|id| has_id(filter, id)));
    let homes = codex::Homes::default();
    listing.read_files(
        Agent::Codex,
        &paths,
        |path| path,
        (filter, stop),
        |path| {
            let info = codex::info(path, None, &homes)?;
            Ok(info.map(|info| {
                let session = AgentSession {
                    title: info.title,
                    started_at: info.started_at,
                    updated_at: info.updated_at,
                    is_subagent: info.parent_id.is_some(),
                    parent_id: info.parent_id,
                    ..blank(Agent::Codex, info.id, info.path)
                };
                Item::new(session, info.cwd.into_iter().collect())
            }))
        },
    );
    listing
}

fn list_antigravity(roots: &[PathBuf]) -> Listing {
    let found = antigravity::conversations(roots);
    let errors = found.errors.into_iter().map(|error| StoreError {
        agent: Agent::Antigravity,
        place: error.session,
        message: error.message,
    });
    let items = found.conversations.into_par_iter().map(|info| {
        let size = info.transcript.as_ref().and_then(|it| it.metadata().ok());
        // The index only has when it was updated
        let started_at = info.transcript.as_deref().and_then(antigravity::started_at);
        let session = AgentSession {
            started_at,
            path: info.transcript,
            title: info.title,
            updated_at: info.updated_at,
            parent_id: info.parent_id,
            is_subagent: info.is_subagent,
            ..blank(Agent::Antigravity, info.id, PathBuf::new())
        };
        Item {
            size: size.map_or(0, |metadata| metadata.len()),
            ..Item::new(session, info.folders)
        }
    });
    Listing {
        items: items.collect(),
        errors: errors.collect(),
    }
}

fn list_opencode(db: &Path, filter: &Filter) -> Listing {
    let mut listing = Listing::default();
    match opencode::sessions(db, filter.since, None) {
        Ok(infos) => listing.items.extend(infos.into_iter().map(|info| {
            let session = AgentSession {
                title: info.title,
                started_at: info.created_at,
                updated_at: info.updated_at,
                is_subagent: info.parent_id.is_some(),
                parent_id: info.parent_id,
                ..blank(Agent::OpenCode, info.id, db.to_owned())
            };
            Item::new(session, info.cwd.into_iter().collect())
        })),
        Err(error) => listing.failed(Agent::OpenCode, db, error),
    }
    listing
}

fn list_zed(db: &Path, filter: &Filter) -> Listing {
    let mut listing = Listing::default();
    match zed::threads(db, filter.since, None) {
        Ok(infos) => listing.items.extend(infos.into_iter().map(|info| {
            let session = AgentSession {
                title: Some(info.title).filter(|title| !title.is_empty()),
                started_at: info.created_at,
                updated_at: info.updated_at,
                is_subagent: info.parent_id.is_some(),
                parent_id: info.parent_id,
                ..blank(Agent::Zed, info.id, db.to_owned())
            };
            Item::new(session, info.folders)
        })),
        Err(error) => listing.failed(Agent::Zed, db, error),
    }
    listing
}
