//! Unified diffs of whole files, in the form `patch -p1` applies from the
//! root of the tree: `--- a/<path>` and `+++ b/<path>` headers (`/dev/null`
//! for a file that goes), hunks with three lines of context, and
//! `\ No newline at end of file` after a last line without one.

use std::ops::Range;

/// Lines of context around each change.
const CONTEXT: usize = 3;

/// The diff that turns `old` into `new` (`None`: the file is removed).
/// `path` is the file's path relative to the root, without a leading `/`.
/// Identical contents give an empty diff.
pub fn unified(path: &[u8], old: &[u8], new: Option<&[u8]>) -> Vec<u8> {
    if new == Some(old) {
        return Vec::new();
    }
    let a = split_lines(old);
    let b = split_lines(new.unwrap_or_default());
    let mut out = Vec::new();
    out.extend_from_slice(b"--- ");
    out.extend_from_slice(&quote(b"a/", path));
    out.extend_from_slice(b"\n+++ ");
    match new {
        Some(_) => out.extend_from_slice(&quote(b"b/", path)),
        None => out.extend_from_slice(b"/dev/null"),
    }
    out.push(b'\n');
    let script = diff_lines(&a, &b);
    for hunk in hunks(&script) {
        write_hunk(&mut out, &a, &b, &script[hunk]);
    }
    out
}

/// The diff that creates a file holding `new`: a `--- /dev/null` and
/// `+++ b/<path>` header pair, so `patch -p1` makes the file.
pub fn created(path: &[u8], new: &[u8]) -> Vec<u8> {
    let b = split_lines(new);
    let mut out = Vec::new();
    out.extend_from_slice(b"--- /dev/null\n+++ ");
    out.extend_from_slice(&quote(b"b/", path));
    out.push(b'\n');
    let script = diff_lines(&[], &b);
    for hunk in hunks(&script) {
        write_hunk(&mut out, &[], &b, &script[hunk]);
    }
    out
}

/// Git's `diff --git a/<path> b/<path>` line for a file changed in place,
/// which marks where its patch starts.
pub fn git_header(path: &[u8]) -> Vec<u8> {
    let mut out = git_line(path, path);
    out.push(b'\n');
    out
}

/// `diff --git a/<from> b/<to>`, without the newline.
fn git_line(from: &[u8], to: &[u8]) -> Vec<u8> {
    let mut out = b"diff --git ".to_vec();
    out.extend_from_slice(&quote(b"a/", from));
    out.push(b' ');
    out.extend_from_slice(&quote(b"b/", to));
    out
}

/// The diff that renames the file `from` to `to`, unchanged, in git's
/// form: `diff --git`, `similarity index 100%`, `rename from`, `rename to`.
/// GNU `patch -p1` applies it, making the directories `to` needs. Both
/// paths are relative to the root, without a leading `/`.
pub fn renamed(from: &[u8], to: &[u8]) -> Vec<u8> {
    let mut out = git_line(from, to);
    out.extend_from_slice(b"\nsimilarity index 100%\nrename from ");
    out.extend_from_slice(&quote(b"", from));
    out.extend_from_slice(b"\nrename to ");
    out.extend_from_slice(&quote(b"", to));
    out.push(b'\n');
    out
}

/// The lines of a file, each with its newline when it has one.
fn split_lines(bytes: &[u8]) -> Vec<&[u8]> {
    bytes.split_inclusive(|&b| b == b'\n').collect()
}

/// `prefix` and `path`, in double quotes with C escapes when the path has
/// bytes a diff header cannot carry bare, as git and GNU patch write them.
fn quote(prefix: &[u8], path: &[u8]) -> Vec<u8> {
    let plain = |b: u8| b.is_ascii_graphic() && b != b'"' && b != b'\\';
    let mut out = Vec::new();
    if path.iter().all(|&b| plain(b)) {
        out.extend_from_slice(prefix);
        out.extend_from_slice(path);
        return out;
    }
    out.push(b'"');
    for &b in prefix.iter().chain(path) {
        match b {
            b'"' => out.extend_from_slice(b"\\\""),
            b'\\' => out.extend_from_slice(b"\\\\"),
            b'\t' => out.extend_from_slice(b"\\t"),
            b'\n' => out.extend_from_slice(b"\\n"),
            b if plain(b) || b == b' ' => out.push(b),
            b => out.extend_from_slice(format!("\\{b:03o}").as_bytes()),
        }
    }
    out.push(b'"');
    out
}

/// One step of an edit script.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    /// Line `a[i]` equals `b[j]`.
    Same(usize, usize),
    /// Line `a[i]` goes.
    Delete(usize),
    /// Line `b[j]` comes.
    Insert(usize),
}

/// A shortest edit script from `a` to `b` (Myers' algorithm), after the
/// common head and tail are taken off.
fn diff_lines(a: &[&[u8]], b: &[&[u8]]) -> Vec<Step> {
    let head = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let tail = a[head..]
        .iter()
        .rev()
        .zip(b[head..].iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    let (a_mid, b_mid) = (&a[head..a.len() - tail], &b[head..b.len() - tail]);
    let mut script: Vec<Step> = (0..head).map(|i| Step::Same(i, i)).collect();
    let middle = if a_mid.is_empty() || b_mid.is_empty() {
        // Only deletions or only insertions, such as a removed file.
        let deleted = (0..a_mid.len()).map(Step::Delete);
        deleted.chain((0..b_mid.len()).map(Step::Insert)).collect()
    } else {
        myers(a_mid, b_mid)
    };
    for step in middle {
        script.push(match step {
            Step::Same(i, j) => Step::Same(head + i, head + j),
            Step::Delete(i) => Step::Delete(head + i),
            Step::Insert(j) => Step::Insert(head + j),
        });
    }
    let (a_tail, b_tail) = (a.len() - tail, b.len() - tail);
    script.extend((0..tail).map(|k| Step::Same(a_tail + k, b_tail + k)));
    script
}

fn myers(a: &[&[u8]], b: &[&[u8]]) -> Vec<Step> {
    let (n, m) = (a.len() as isize, b.len() as isize);
    let max = (n + m) as usize;
    let offset = max as isize + 1;
    let index = |k: isize| (k + offset) as usize;
    let mut v = vec![0isize; 2 * max + 3];
    // The `v` of every round, to walk back through.
    let mut trace: Vec<Vec<isize>> = Vec::new();
    'search: for d in 0..=max as isize {
        trace.push(v.clone());
        for k in (-d..=d).step_by(2) {
            let mut x = if k == -d || (k != d && v[index(k - 1)] < v[index(k + 1)]) {
                v[index(k + 1)]
            } else {
                v[index(k - 1)] + 1
            };
            let mut y = x - k;
            while x < n && y < m && a[x as usize] == b[y as usize] {
                x += 1;
                y += 1;
            }
            v[index(k)] = x;
            if x >= n && y >= m {
                trace.push(v.clone());
                break 'search;
            }
        }
    }
    // Walk back from the end; `trace[d]` holds the state before round d.
    let mut steps = Vec::new();
    let (mut x, mut y) = (n, m);
    for d in (1..trace.len() - 1).rev() {
        let v = &trace[d];
        let k = x - y;
        let d = d as isize;
        let previous_k = if k == -d || (k != d && v[index(k - 1)] < v[index(k + 1)]) {
            k + 1
        } else {
            k - 1
        };
        let previous_x = v[index(previous_k)];
        let previous_y = previous_x - previous_k;
        while x > previous_x && y > previous_y {
            x -= 1;
            y -= 1;
            steps.push(Step::Same(x as usize, y as usize));
        }
        if x == previous_x {
            y -= 1;
            steps.push(Step::Insert(y as usize));
        } else {
            x -= 1;
            steps.push(Step::Delete(x as usize));
        }
    }
    while x > 0 && y > 0 {
        x -= 1;
        y -= 1;
        steps.push(Step::Same(x as usize, y as usize));
    }
    steps.reverse();
    steps
}

/// The ranges of the script each hunk covers: every change with up to
/// [`CONTEXT`] unchanged lines around it, changes closer than twice that
/// sharing a hunk.
fn hunks(script: &[Step]) -> Vec<Range<usize>> {
    let changes: Vec<usize> = script
        .iter()
        .enumerate()
        .filter(|(_, s)| !matches!(s, Step::Same(..)))
        .map(|(i, _)| i)
        .collect();
    let mut hunks: Vec<Range<usize>> = Vec::new();
    for &i in &changes {
        let start = i.saturating_sub(CONTEXT);
        let end = (i + 1 + CONTEXT).min(script.len());
        match hunks.last_mut() {
            Some(last) if start <= last.end => last.end = end,
            _ => hunks.push(start..end),
        }
    }
    hunks
}

fn write_hunk(out: &mut Vec<u8>, a: &[&[u8]], b: &[&[u8]], steps: &[Step]) {
    // Where the hunk starts in each file: its first line of that file, or
    // for a side with no lines, the number of lines before it.
    let first_a = steps.iter().find_map(|s| match s {
        Step::Same(i, _) | Step::Delete(i) => Some(*i),
        Step::Insert(_) => None,
    });
    let first_b = steps.iter().find_map(|s| match s {
        Step::Same(_, j) | Step::Insert(j) => Some(*j),
        Step::Delete(_) => None,
    });
    let count_a = steps
        .iter()
        .filter(|s| !matches!(s, Step::Insert(_)))
        .count();
    let count_b = steps
        .iter()
        .filter(|s| !matches!(s, Step::Delete(_)))
        .count();
    // A side without lines in a hunk is an empty file: hunks carry
    // context, so a hunk without lines of one file covers all of it.
    let range = |first: Option<usize>, count: usize| match (first, count) {
        (Some(first), 1) => format!("{}", first + 1),
        (Some(first), count) => format!("{},{count}", first + 1),
        (None, _) => "0,0".to_owned(),
    };
    let header = format!(
        "@@ -{} +{} @@\n",
        range(first_a, count_a),
        range(first_b, count_b)
    );
    out.extend_from_slice(header.as_bytes());
    for step in steps {
        let (mark, line) = match *step {
            Step::Same(i, _) => (b' ', a[i]),
            Step::Delete(i) => (b'-', a[i]),
            Step::Insert(j) => (b'+', b[j]),
        };
        out.push(mark);
        out.extend_from_slice(line);
        if !line.ends_with(b"\n") {
            out.extend_from_slice(b"\n\\ No newline at end of file\n");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn diff(old: &str, new: Option<&str>) -> String {
        String::from_utf8(unified(b"etc/x", old.as_bytes(), new.map(str::as_bytes))).unwrap()
    }

    #[test]
    fn a_rename_is_a_git_rename() {
        assert_eq!(
            String::from_utf8(renamed(b"home/u/a b", b"home/u/disabled/c")).unwrap(),
            "diff --git \"a/home/u/a b\" b/home/u/disabled/c\nsimilarity index 100%\n\
             rename from \"home/u/a b\"\nrename to home/u/disabled/c\n"
        );
        assert_eq!(git_header(b"etc/x"), b"diff --git a/etc/x b/etc/x\n");
    }

    #[test]
    fn a_created_file_comes_from_dev_null() {
        assert_eq!(
            String::from_utf8(created(b"home/user/.profile", b"a\nb")).unwrap(),
            "--- /dev/null\n+++ b/home/user/.profile\n@@ -0,0 +1,2 @@\n+a\n+b\n\\ No newline at end of file\n"
        );
    }

    #[test]
    fn a_changed_line_with_context() {
        let old = "1\n2\n3\n4\n5\n6\n7\n8\n9\n";
        let new = "1\n2\n3\n4\nfive\n6\n7\n8\n9\n";
        assert_eq!(
            diff(old, Some(new)),
            "--- a/etc/x\n+++ b/etc/x\n@@ -2,7 +2,7 @@\n 2\n 3\n 4\n-5\n+five\n 6\n 7\n 8\n"
        );
        assert_eq!(diff(old, Some(old)), "");
    }

    #[test]
    fn distant_changes_make_separate_hunks() {
        let old: String = (1..=20).map(|i| format!("{i}\n")).collect();
        let new: String = (1..=20)
            .filter(|&i| i != 19)
            .map(|i| match i {
                2 => "two\n".to_owned(),
                i => format!("{i}\n"),
            })
            .collect();
        assert_eq!(
            diff(&old, Some(&new)),
            "--- a/etc/x\n+++ b/etc/x\n@@ -1,5 +1,5 @@\n 1\n-2\n+two\n 3\n 4\n 5\n@@ -16,5 +16,4 @@\n 16\n 17\n 18\n-19\n 20\n"
        );
    }

    #[test]
    fn missing_final_newlines_are_marked() {
        assert_eq!(
            diff("x\ny", Some("x\nz")),
            "--- a/etc/x\n+++ b/etc/x\n@@ -1,2 +1,2 @@\n x\n-y\n\\ No newline at end of file\n+z\n\\ No newline at end of file\n"
        );
        assert_eq!(
            diff("a\nb", Some("a\n")),
            "--- a/etc/x\n+++ b/etc/x\n@@ -1,2 +1 @@\n a\n-b\n\\ No newline at end of file\n"
        );
    }

    #[test]
    fn removed_and_emptied_files() {
        assert_eq!(
            diff("a\nb\n", None),
            "--- a/etc/x\n+++ /dev/null\n@@ -1,2 +0,0 @@\n-a\n-b\n"
        );
        assert_eq!(
            diff("a\n", Some("")),
            "--- a/etc/x\n+++ b/etc/x\n@@ -1 +0,0 @@\n-a\n"
        );
    }

    #[test]
    fn unusual_names_are_quoted() {
        assert_eq!(quote(b"a/", b"etc/a b"), b"\"a/etc/a b\"");
        assert_eq!(quote(b"a/", b"etc/\xe9"), b"\"a/etc/\\351\"");
        assert_eq!(quote(b"a/", b"etc/apt/x.list"), b"a/etc/apt/x.list");
        assert_eq!(quote(b"a/", b"q\"b\\t\tn\n"), b"\"a/q\\\"b\\\\t\\tn\\n\"");
    }

    #[test]
    fn the_edit_script_keeps_a_common_head_when_asked_alone() {
        // diff_lines takes the common head off first; the search itself
        // handles one too.
        let a: Vec<&[u8]> = vec![b"x\n", b"y\n", b"w\n"];
        let b: Vec<&[u8]> = vec![b"x\n", b"z\n", b"w\n"];
        let steps = myers(&a, &b);
        assert_eq!(
            steps,
            [
                Step::Same(0, 0),
                Step::Delete(1),
                Step::Insert(1),
                Step::Same(2, 2)
            ]
        );
    }
}
