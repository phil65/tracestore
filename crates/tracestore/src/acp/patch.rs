//! Changes of files as Git's patches.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use agent_client_protocol_schema::v2::{Diff, DiffChange};

use super::tools::absolute;

pub(super) const BEGIN: &str = "*** Begin Patch";
/// Lines around a change.
const CONTEXT: usize = 3;

pub(super) struct Change {
    path: PathBuf,
    kind: Kind,
    hunks: Vec<Hunk>,
}

enum Kind {
    Added,
    Edited { moved_to: Option<PathBuf> },
    Deleted,
}

/// Lines with ` `, `-` or `+` before them.
#[derive(Default)]
struct Hunk {
    heading: String,
    lines: Vec<(char, String)>,
}

impl Change {
    /// A file with this content. If there was one before, nobody stored it.
    pub fn added(path: PathBuf, content: &str) -> Self {
        let lines = content.lines().map(|line| ('+', line.to_owned()));
        Self {
            path,
            kind: Kind::Added,
            hunks: vec![Hunk {
                lines: lines.collect(),
                ..Hunk::default()
            }],
        }
    }

    /// A file with these texts replaced by others.
    pub fn edited<'a>(path: PathBuf, texts: impl Iterator<Item = (&'a str, &'a str)>) -> Self {
        Self {
            path,
            kind: Kind::Edited { moved_to: None },
            hunks: texts.map(|(old, new)| Hunk::replaced(old, new)).collect(),
        }
    }

    /// Where it is afterwards.
    pub fn path(&self) -> &Path {
        match &self.kind {
            Kind::Edited {
                moved_to: Some(path),
            } => path,
            _ => &self.path,
        }
    }
}

impl Hunk {
    fn replaced(old: &str, new: &str) -> Self {
        let (old, new): (Vec<_>, Vec<_>) = (old.lines().collect(), new.lines().collect());
        let same = |(a, b): &(&&str, &&str)| a == b;
        let start = old.iter().zip(&new).take_while(same).count();
        let (old_rest, new_rest) = (&old[start..], &new[start..]);
        let end = old_rest.iter().rev().zip(new_rest.iter().rev());
        let end = end.take_while(same).count();
        let (removed, after) = old_rest.split_at(old_rest.len() - end);
        let added = &new_rest[..new_rest.len() - end];
        let before = &old[start.saturating_sub(CONTEXT)..start];
        let marked = |mark, lines: &[&str]| -> Vec<(char, String)> {
            lines
                .iter()
                .map(|line| (mark, (*line).to_owned()))
                .collect()
        };
        Self {
            heading: String::new(),
            lines: [
                marked(' ', before),
                marked('-', removed),
                marked('+', added),
                marked(' ', &after[..after.len().min(CONTEXT)]),
            ]
            .concat(),
        }
    }
}

/// The changes in patches as Codex' `apply_patch` takes them.
pub(super) fn parse(text: &str, cwd: Option<&Path>) -> Vec<Change> {
    let mut changes: Vec<Change> = Vec::new();
    // Whether the lines belong to a file whose path is known
    let mut known = false;
    for line in text.lines() {
        let start = [
            ("*** Add File: ", Kind::Added),
            ("*** Update File: ", Kind::Edited { moved_to: None }),
            ("*** Delete File: ", Kind::Deleted),
        ];
        let start = start.into_iter().find_map(|(head, kind)| {
            let path = line.strip_prefix(head)?;
            Some((path.trim(), kind))
        });
        if let Some((path, kind)) = start {
            let path = absolute(path, cwd);
            known = path.is_some();
            changes.extend(path.map(|path| Change {
                path,
                kind,
                hunks: Vec::new(),
            }));
            continue;
        }
        // Another patch can follow
        known &= line.trim_end() != "*** End Patch";
        let Some(change) = changes.last_mut().filter(|_| known) else {
            continue;
        };
        if let Some(path) = line.strip_prefix("*** Move to: ") {
            change.kind = Kind::Edited {
                moved_to: absolute(path.trim(), cwd),
            };
        } else if let Some(heading) = line.strip_prefix("@@") {
            change.hunks.push(Hunk {
                heading: heading.trim().to_owned(),
                lines: Vec::new(),
            });
        } else if !line.starts_with("***") {
            if change.hunks.is_empty() {
                change.hunks.push(Hunk::default());
            }
            let mut chars = line.chars();
            let mark = chars.next().unwrap_or(' ');
            if let Some(hunk) = change.hunks.last_mut()
                && matches!(mark, ' ' | '+' | '-')
            {
                hunk.lines.push((mark, chars.as_str().to_owned()));
            }
        }
    }
    changes
}

/// None without a change.
pub(super) fn diff(changes: &[Change]) -> Option<Diff> {
    if changes.is_empty() {
        return None;
    }
    let mut text = String::new();
    let mut list = Vec::new();
    for change in changes {
        list.push(match &change.kind {
            Kind::Added => DiffChange::add(&*change.path),
            Kind::Deleted => DiffChange::delete(&*change.path),
            Kind::Edited { moved_to: None } => DiffChange::modify(&*change.path),
            Kind::Edited {
                moved_to: Some(path),
            } => DiffChange::move_file(&*change.path, &**path),
        });
        // Writing to a string can't fail
        _ = write_patch(&mut text, change);
    }
    let diff = Diff::new(list);
    Some(if text.is_empty() {
        diff
    } else {
        Diff::patch(text, diff.changes)
    })
}

fn write_patch(out: &mut String, change: &Change) -> std::fmt::Result {
    let old = quoted(&change.path);
    let new = quoted(change.path());
    // One that only says where to look isn't one for Git
    let changes = |hunk: &&Hunk| hunk.lines.iter().any(|(mark, _)| *mark != ' ');
    let has_lines = change.hunks.iter().any(|hunk| changes(&hunk));
    let moved = old != new;
    // What was in a deleted file isn't stored
    if matches!(change.kind, Kind::Deleted) || !(has_lines || moved) {
        return Ok(());
    }
    writeln!(out, "diff --git {old} {new}")?;
    let is_new = matches!(change.kind, Kind::Added);
    if is_new {
        writeln!(out, "new file mode 100644")?;
    } else if moved {
        writeln!(out, "rename from {old}\nrename to {new}")?;
    }
    if !has_lines {
        return Ok(());
    }
    writeln!(out, "--- {}", if is_new { "/dev/null" } else { &old })?;
    writeln!(out, "+++ {new}")?;
    let (mut old_line, mut new_line) = (1, 1);
    for hunk in change.hunks.iter().filter(changes) {
        let count = |other| hunk.lines.iter().filter(|(mark, _)| *mark != other).count();
        let (old_count, new_count) = (count('+'), count('-'));
        // Of no lines: the line before
        let old_start = old_line - usize::from(old_count == 0);
        let new_start = new_line - usize::from(new_count == 0);
        write!(
            out,
            "@@ -{old_start},{old_count} +{new_start},{new_count} @@"
        )?;
        if !hunk.heading.is_empty() {
            write!(out, " {}", hunk.heading)?;
        }
        writeln!(out)?;
        for (mark, line) in &hunk.lines {
            writeln!(out, "{mark}{line}")?;
        }
        old_line += old_count;
        new_line += new_count;
    }
    Ok(())
}

/// A path as Git writes it: with `/`, also on Windows, and in quotes if there is something unusual
/// in it.
fn quoted(path: &Path) -> String {
    let mut path = path.to_string_lossy();
    if cfg!(windows) {
        path = path.replace('\\', "/").into();
    }
    let usual = |byte: u8| (0x20..0x7f).contains(&byte) && !matches!(byte, b'"' | b'\\');
    if path.bytes().all(usual) {
        return path.into_owned();
    }
    let mut out = String::from("\"");
    for byte in path.bytes() {
        match byte {
            b'"' | b'\\' => out.extend(['\\', char::from(byte)]),
            b'\t' => out.push_str("\\t"),
            b'\n' => out.push_str("\\n"),
            byte if usual(byte) => out.push(char::from(byte)),
            byte => _ = write!(out, "\\{byte:03o}"),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(changes: &[Change]) -> String {
        diff(changes).unwrap().patch.unwrap().text
    }

    #[test]
    fn edits() {
        let edits = [("a\nb\nc\nd\ne", "a\nb\nc\nX\nY\ne"), ("gone\n", "")];
        let change = Change::edited("/w/a.py".into(), edits.into_iter());
        let expected = "diff --git /w/a.py /w/a.py\n--- /w/a.py\n+++ /w/a.py\n\
            @@ -1,5 +1,6 @@\n a\n b\n c\n-d\n+X\n+Y\n e\n\
            @@ -6,1 +6,0 @@\n-gone\n";
        assert_eq!(text(&[change]), expected);
        let nothing = Change::edited("/w/a.py".into(), std::iter::empty());
        assert_eq!(diff(&[nothing]).unwrap().patch, None);
    }

    #[test]
    fn paths_are_quoted() {
        let change = Change::added("/w/ä \"b\".py".into(), "x");
        let name = r#""/w/\303\244 \"b\".py""#;
        let expected = format!(
            "diff --git {name} {name}\nnew file mode 100644\n--- /dev/null\n+++ {name}\n\
            @@ -0,0 +1,1 @@\n+x\n"
        );
        assert_eq!(text(&[change]), expected);
    }

    #[test]
    fn patches_of_codex() {
        let patch = "*** Begin Patch\n*** Update File: a.py\n*** Move to: b.py\n\
            @@ class A:\n x\n@@ def f():\n one\n-two\n+2\n\n*** End of File\n\
            *** Delete File: /c.py\n*** End Patch\n";
        let changes = parse(patch, Some("/w".as_ref()));
        let shown = diff(&changes).unwrap();
        let expected = [
            DiffChange::move_file("/w/a.py", "/w/b.py"),
            DiffChange::delete("/c.py"),
        ];
        assert_eq!(shown.changes, expected);
        let expected = "diff --git /w/a.py /w/b.py\nrename from /w/a.py\nrename to /w/b.py\n\
            --- /w/a.py\n+++ /w/b.py\n@@ -1,3 +1,3 @@ def f():\n one\n-two\n+2\n \n";
        assert_eq!(shown.patch.unwrap().text, expected);
        // Nobody knows where it is: neither is what follows that of another file
        let unknown = "*** Delete File: /c.py\n*** Update File: a.py\n@@\n-x\n+y";
        assert_eq!(parse(unknown, None).len(), 1);
        assert!(parse("no patch", None).is_empty());
        let one = "*** Begin Patch\n*** Add File: /c.py\n+x\n*** End Patch\n";
        let changes = parse(&format!("{one}\n{one}\n"), None);
        assert_eq!(text(&changes).matches("@@ -0,0 +1,1 @@\n+x\n").count(), 2);
        assert_eq!(text(&changes), text(&parse(one, None)).repeat(2));
    }
}
