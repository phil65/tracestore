//! What the tools of Claude Code and Codex are about: kind, title, places and changes.

use std::path::{Path, PathBuf};

use agent_client_protocol_schema::v2::{Diff, ToolCallLocation, ToolKind};
use serde_json::Value;

use super::patch::{self, Change};
use crate::Agent;

const TITLE_CHARS: usize = 200;

pub(super) struct About {
    pub kind: ToolKind,
    pub title: String,
    pub locations: Vec<ToolCallLocation>,
    pub diff: Option<Diff>,
}

/// None for a tool that isn't known.
pub(super) fn about(agent: Agent, name: &str, args: &Value, cwd: Option<&Path>) -> Option<About> {
    let text = |key: &str| args[key].as_str().filter(|text| !text.is_empty());
    let shown = |path: &str| {
        let inside = cwd.and_then(|cwd| Path::new(path).strip_prefix(cwd).ok());
        let inside = inside.filter(|path| !path.as_os_str().is_empty());
        inside.map_or_else(|| path.to_owned(), |path| path.to_string_lossy().into())
    };
    let locations = |path: Option<&str>, line: Option<u64>| -> Vec<ToolCallLocation> {
        let path = path.and_then(|path| absolute(path, cwd));
        let line = line.and_then(|line| u32::try_from(line).ok());
        path.map(|path| ToolCallLocation::new(path).line(line))
            .into_iter()
            .collect()
    };
    let read = |path: Option<&str>, line| About {
        kind: ToolKind::Read,
        title: format!("Read {}", path.map_or("a file".into(), shown)),
        locations: locations(path, line),
        diff: None,
    };
    let search = |what: Option<&str>, path: Option<&str>| About {
        kind: ToolKind::Search,
        title: match (what, path) {
            (Some(what), Some(path)) => one_line(&format!("Search {what} in {}", shown(path))),
            (Some(what), None) => one_line(&format!("Search {what}")),
            (None, _) => format!("List {}", path.map_or("files".into(), shown)),
        },
        locations: locations(path, None),
        diff: None,
    };
    let edit = |verb: &str, change: Option<Change>, path: Option<&str>| About {
        kind: ToolKind::Edit,
        title: format!("{verb} {}", path.map_or("a file".into(), shown)),
        locations: locations(path, None),
        diff: change.and_then(|change| patch::diff(&[change])),
    };
    let path = text("file_path").or(text("path"));
    let file = path.and_then(|path| absolute(path, cwd));
    Some(match (agent, name) {
        (Agent::Claude, "Read") | (Agent::Codex, "read_file") => {
            read(path, args["offset"].as_u64())
        }
        (Agent::Claude, "Write") => {
            let content = args["content"].as_str();
            let change = file.zip(content);
            let change = change.map(|(file, content)| Change::added(file, content));
            edit("Write", change, path)
        }
        (Agent::Claude, "Edit" | "MultiEdit") => {
            let edits = args["edits"]
                .as_array()
                .map_or_else(|| std::slice::from_ref(args), |it| it);
            let texts = edits.iter().filter_map(|edit| {
                Some((edit["old_string"].as_str()?, edit["new_string"].as_str()?))
            });
            edit("Edit", file.map(|file| Change::edited(file, texts)), path)
        }
        (Agent::Claude, "NotebookEdit") => edit("Edit", None, text("notebook_path")),
        (Agent::Claude, "Grep" | "Glob" | "LS") | (Agent::Codex, "grep_files") => {
            search(text("pattern"), path)
        }
        (Agent::Codex, "list_dir") => search(None, text("dir_path")),
        (Agent::Codex, "view_image") => read(path, None),
        (Agent::Claude, "Bash" | "PowerShell") => command(text("command")?),
        (
            Agent::Codex,
            "shell" | "shell_command" | "local_shell" | "exec_command" | "container.exec",
        ) => {
            let folder = text("workdir").or(text("working_directory"));
            let folder = folder.and_then(|folder| absolute(folder, cwd));
            let folder = folder.as_deref().or(cwd);
            match &args["command"] {
                Value::Array(words) => {
                    let words: Vec<&str> = words.iter().filter_map(Value::as_str).collect();
                    match words[..] {
                        ["apply_patch", patch] => changes(patch, folder)?,
                        [shell, "-c" | "-lc", code] if shell.ends_with("sh") => command(code),
                        _ => command(&words.join(" ")),
                    }
                }
                _ => command(text("command").or(text("cmd"))?),
            }
        }
        (Agent::Codex, "apply_patch") => changes(text("input").or(text("patch"))?, cwd)?,
        // JavaScript that calls the other tools
        (Agent::Codex, "exec") => {
            let code = text("input")?;
            let patches = strings(code, "").filter(|text| text.starts_with(patch::BEGIN));
            let patches = patches.collect::<Vec<_>>().join("\n");
            if let Some(changes) = changes(&patches, cwd) {
                return Some(changes);
            }
            let commands: Vec<String> = strings(code, "cmd").collect();
            command(
                if commands.is_empty() {
                    code.to_owned()
                } else {
                    commands.join("; ")
                }
                .as_str(),
            )
        }
        _ => return None,
    })
}

fn command(command: &str) -> About {
    About {
        kind: ToolKind::Execute,
        title: one_line(command),
        locations: Vec::new(),
        diff: None,
    }
}

/// None if there is no patch in there.
fn changes(patch: &str, cwd: Option<&Path>) -> Option<About> {
    let changes = patch::parse(patch, cwd);
    let paths = changes.iter().map(Change::path);
    let locations: Vec<_> = paths.map(ToolCallLocation::new).collect();
    let names = changes.iter().map(|change| {
        let path = change.path();
        let inside = cwd.and_then(|cwd| path.strip_prefix(cwd).ok());
        inside.unwrap_or(path).to_string_lossy()
    });
    let title = format!("Edit {}", names.collect::<Vec<_>>().join(", "));
    Some(About {
        kind: ToolKind::Edit,
        title: one_line(&title),
        locations,
        diff: Some(patch::diff(&changes)?),
    })
}

/// The strings in double quotes in a piece of JavaScript, with a `key` only the values of it.
fn strings<'a>(code: &'a str, key: &'a str) -> impl Iterator<Item = String> + 'a {
    let mut rest = code;
    let mut last = String::new();
    std::iter::from_fn(move || {
        loop {
            let start = rest.find('"')?;
            let before = rest[..start]
                .trim_end()
                .strip_suffix(':')
                .map(str::trim_end);
            let is_value = match before {
                Some("") => last == key, // `"key": "value"`
                Some(before) => before.ends_with(key),
                None => false,
            };
            // Such strings are JSON, too
            let json = serde_json::Deserializer::from_str(&rest[start..]);
            let mut json = json.into_iter::<String>();
            let Some(Ok(found)) = json.next() else {
                rest = &rest[start + 1..];
                continue;
            };
            rest = &rest[start + json.byte_offset()..];
            if key.is_empty() || is_value {
                return Some(found);
            }
            last = found;
        }
    })
}

fn one_line(text: &str) -> String {
    let mut line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if let Some((end, _)) = line.char_indices().nth(TITLE_CHARS) {
        line.truncate(end);
        line.push_str("...");
    }
    line
}

/// ACP only has absolute paths.
pub(super) fn absolute(path: &str, cwd: Option<&Path>) -> Option<PathBuf> {
    // Also one of Windows, wherever it is read
    let has_drive = path
        .as_bytes()
        .get(1..3)
        .is_some_and(|it| matches!(it, b":\\" | b":/"));
    if Path::new(path).is_absolute() || path.starts_with('/') || has_drive {
        return Some(path.into());
    }
    cwd.map(|cwd| cwd.join(path))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn seen(agent: Agent, name: &str, args: &Value) -> (ToolKind, String, Vec<PathBuf>) {
        let about = about(agent, name, args, Some("/work".as_ref())).unwrap();
        let paths = about.locations.into_iter().map(|it| it.path.0);
        (about.kind, about.title, paths.collect())
    }

    #[test]
    fn tools_of_claude() {
        let claude = |name, args| seen(Agent::Claude, name, &args);
        let path = || vec![PathBuf::from("/work/a.py")];
        assert_eq!(
            claude("Read", json!({"file_path": "/work/a.py", "offset": 3})),
            (ToolKind::Read, "Read a.py".into(), path())
        );
        assert_eq!(
            claude("Grep", json!({"pattern": "a.*b", "path": "/work/a.py"})),
            (ToolKind::Search, "Search a.*b in a.py".into(), path())
        );
        assert_eq!(
            claude("Bash", json!({"command": "ls\n  -l"})),
            (ToolKind::Execute, "ls -l".into(), vec![])
        );
        // What isn't as expected is no reason to fail
        let edit = claude("Edit", json!({"file_path": 1}));
        assert_eq!(edit, (ToolKind::Edit, "Edit a file".into(), vec![]));
        assert!(about(Agent::Claude, "Bash", &json!("ls"), None).is_none());
        assert!(about(Agent::Claude, "mcp__x__read", &json!({}), None).is_none());
        assert!(about(Agent::Zed, "Read", &json!({}), None).is_none());
    }

    #[test]
    fn tools_of_codex() {
        let codex = |name, args| seen(Agent::Codex, name, &args);
        let ran = |title: &str| (ToolKind::Execute, title.to_owned(), vec![]);
        let shell = json!({"command": ["bash", "-lc", "ls -l"]});
        assert_eq!(codex("shell", shell), ran("ls -l"));
        let shell = json!({"command": ["git", "status"]});
        assert_eq!(codex("shell", shell), ran("git status"));
        assert_eq!(codex("exec_command", json!({"cmd": "ls"})), ran("ls"));

        let code = r#"const a = await tools.exec_command({cmd: "echo \"a\"", workdir: "/x"});
            text(await tools.exec_command({"cmd": "ls"}));"#;
        assert_eq!(codex("exec", json!({"input": code})), ran("echo \"a\"; ls"));
        assert_eq!(codex("exec", json!({"input": "text(1)"})), ran("text(1)"));

        let patch = "*** Begin Patch\n*** Add File: b.py\n+x\n*** End Patch";
        let edited = (
            ToolKind::Edit,
            "Edit b.py".to_owned(),
            vec!["/work/b.py".into()],
        );
        assert_eq!(codex("apply_patch", json!({"input": patch})), edited);
        let shell = json!({"command": ["apply_patch", patch], "workdir": "/work"});
        assert_eq!(codex("shell", shell), edited);
        let code = format!("text(await tools.apply_patch({}));", json!(patch));
        assert_eq!(codex("exec", json!({"input": code})), edited);
    }
}
