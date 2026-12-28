//! Where the agents keep their sessions.

use std::ffi::OsString;
use std::path::PathBuf;
use std::str::FromStr;

use serde::Serialize;

/// An agent whose sessions can be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Agent {
    Antigravity,
    Claude,
    Codex,
    OpenCode,
    Zed,
}

impl Agent {
    pub const ALL: [Self; 5] = [
        Self::Antigravity,
        Self::Claude,
        Self::Codex,
        Self::OpenCode,
        Self::Zed,
    ];

    /// `claude` and so on: the name of its module.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Antigravity => "antigravity",
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::OpenCode => "opencode",
            Self::Zed => "zed",
        }
    }
}

impl std::fmt::Display for Agent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A name that isn't an agent's.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("no agent {0:?}: there are antigravity, claude, codex, opencode and zed")]
pub struct UnknownAgent(String);

impl FromStr for Agent {
    type Err = UnknownAgent;

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        let found = Self::ALL.into_iter().find(|agent| agent.as_str() == name);
        found.ok_or_else(|| UnknownAgent(name.to_owned()))
    }
}

/// A place with sessions of an agent.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Store {
    pub agent: Agent,
    /// The agent's folder (`~/.claude`, `~/.codex`, `~/.gemini/antigravity`), or the database
    /// of `OpenCode` and Zed.
    pub path: PathBuf,
}

/// The agents' own places on this computer, with the environment variables that move them.
/// Those of agents that aren't there are left out.
#[must_use]
pub fn stores() -> Vec<Store> {
    let mut stores = places(std::env::home_dir(), |name| std::env::var_os(name));
    stores.retain(|store| match store.agent {
        Agent::Claude => store.path.join("projects").is_dir(),
        Agent::Codex => ["sessions", "archived_sessions"]
            .iter()
            .any(|folder| store.path.join(folder).is_dir()),
        Agent::Antigravity => {
            store.path.join("brain").is_dir()
                || store.path.join("conversation_summaries.db").is_file()
        }
        Agent::OpenCode | Agent::Zed => store.path.is_file(),
    });
    stores
}

/// Where each agent looks, on this system, whether it is there or not.
fn places(home: Option<PathBuf>, variable: impl Fn(&str) -> Option<OsString>) -> Vec<Store> {
    let variable = |name| variable(name).filter(|value| !value.is_empty());
    let moved = |name| variable(name).map(PathBuf::from);
    let at_home = |path: &str| home.as_ref().map(|home| home.join(path));
    let gemini = |name| at_home(".gemini").map(|folder| folder.join(name));
    // OpenCode uses the XDG folders on every system
    let data = moved("XDG_DATA_HOME").or_else(|| at_home(".local/share"));
    let opencode = data.as_ref().and_then(|data| {
        let name = variable("OPENCODE_DB").unwrap_or_else(|| "opencode.db".into());
        // Relative to its folder, or anywhere
        (name != ":memory:").then(|| data.join("opencode").join(name))
    });
    let zed = if cfg!(target_os = "macos") {
        at_home("Library/Application Support/Zed")
    } else if cfg!(windows) {
        moved("LOCALAPPDATA")
            .or_else(|| at_home("AppData/Local"))
            .map(|data| data.join("Zed"))
    } else {
        // Unlike OpenCode, it only takes a whole path
        data.filter(|data| data.is_absolute())
            .or_else(|| at_home(".local/share"))
            .map(|data| data.join("zed"))
    };
    let places = [
        (Agent::Antigravity, gemini("antigravity")),
        (Agent::Antigravity, gemini("antigravity-cli")),
        (Agent::Antigravity, gemini("antigravity-ide")),
        (
            Agent::Claude,
            moved("CLAUDE_CONFIG_DIR").or_else(|| at_home(".claude")),
        ),
        (
            Agent::Codex,
            moved("CODEX_HOME").or_else(|| at_home(".codex")),
        ),
        (Agent::OpenCode, opencode),
        (Agent::Zed, zed.map(|zed| zed.join("threads/threads.db"))),
    ];
    places
        .into_iter()
        .filter_map(|(agent, path)| Some(Store { agent, path: path? }))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(agent: Agent, variables: &[(&str, &str)]) -> Vec<PathBuf> {
        let variable = |name: &str| {
            let found = variables.iter().find(|(known, _)| *known == name)?;
            Some(OsString::from(found.1))
        };
        places(Some("/home/me".into()), variable)
            .into_iter()
            .filter(|store| store.agent == agent)
            .map(|store| store.path)
            .collect()
    }

    #[test]
    fn default_places() {
        assert_eq!(at(Agent::Antigravity, &[]).len(), 3);
        assert_eq!(at(Agent::Claude, &[]), [PathBuf::from("/home/me/.claude")]);
        assert_eq!(at(Agent::Codex, &[]), [PathBuf::from("/home/me/.codex")]);
        let opencode = "/home/me/.local/share/opencode/opencode.db";
        assert_eq!(at(Agent::OpenCode, &[]), [PathBuf::from(opencode)]);
        assert_eq!(places(None, |_| None), []);
    }

    #[test]
    fn moved_places() {
        let claude = at(Agent::Claude, &[("CLAUDE_CONFIG_DIR", "/c")]);
        assert_eq!(claude, [PathBuf::from("/c")]);
        // As the agents see it, an empty one isn't set
        let codex = at(Agent::Codex, &[("CODEX_HOME", "")]);
        assert_eq!(codex, [PathBuf::from("/home/me/.codex")]);
        let opencode = |db| {
            at(
                Agent::OpenCode,
                &[("XDG_DATA_HOME", "/d"), ("OPENCODE_DB", db)],
            )
        };
        assert_eq!(opencode("x.db"), [PathBuf::from("/d/opencode/x.db")]);
        assert_eq!(opencode("/x.db"), [PathBuf::from("/x.db")]);
        assert!(opencode(":memory:").is_empty());
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn zed_on_linux() {
        let zed = |data| at(Agent::Zed, &[("XDG_DATA_HOME", data)]);
        assert_eq!(zed("/d"), [PathBuf::from("/d/zed/threads/threads.db")]);
        let default = "/home/me/.local/share/zed/threads/threads.db";
        assert_eq!(zed("relative"), [PathBuf::from(default)]);
    }

    #[test]
    fn names() {
        for agent in Agent::ALL {
            assert_eq!(agent.as_str().parse(), Ok(agent));
        }
        assert!("gemini".parse::<Agent>().is_err());
    }
}
