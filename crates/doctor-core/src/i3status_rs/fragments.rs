//! The directory-based i3status-rs configuration.

use std::collections::BTreeMap;
use std::path::Path;

use toml::{Spanned, Table, Value};

use super::{Blocks, Judge, Refusal, block_name, judge_field, line_of};
use crate::rootfs::{FileKind, RootFs};

/// A fragment entry, with its location inside the root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct File {
    /// The entry's file name, including its suffix.
    pub name: String,
    /// The entry path, before following its final link.
    pub path: String,
    null: bool,
}

/// The entries the fragment reader considers, by name.
pub fn files(fs: &RootFs, dir: &str) -> BTreeMap<String, File> {
    fs.read_dir(dir)
        .unwrap_or_default()
        .into_iter()
        .filter(|name| !name.starts_with('.') && name.ends_with(".toml"))
        .filter_map(|name| {
            let path = format!("{}/{name}", dir.trim_end_matches('/'));
            let null = fs
                .host_path(&path)
                .ok()
                .and_then(|host| std::fs::read_link(host).ok())
                .is_some_and(|target| target == Path::new("/dev/null"))
                || fs.canonical(&path).is_ok_and(|target| {
                    target.as_deref() == Some(Path::new("/dev/null")) && path != "/dev/null"
                });
            (null || fs.kind(&path).is_ok_and(|kind| kind == FileKind::File))
                .then(|| (name.clone(), File { name, path, null }))
        })
        .collect()
}

/// A file and one of its block or setting lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Location {
    /// The fragment path.
    pub path: String,
    /// The line, from 1.
    pub line: u32,
}

/// An entry in a fragment, or a block in the effective configuration.
#[derive(Debug, Clone)]
pub struct Block {
    /// The entry's settings.
    pub table: Table,
    /// The declaration of the block.
    pub source: Location,
    /// The line assigning its format, if given.
    pub format: Option<Location>,
}

impl Block {
    /// A setting holding a string.
    pub fn string(&self, key: &str) -> Option<&str> {
        self.table.get(key).and_then(Value::as_str)
    }
}

/// A successfully parsed fragment before merging.
#[derive(Debug, Clone)]
pub struct Fragment {
    /// Its path and name.
    pub file: File,
    /// Its exact text.
    pub text: String,
    /// Its declared block entries, including edits and removals by ID.
    pub blocks: Vec<Block>,
    settings: Table,
}

impl Fragment {
    /// Reads the entry and parses its document.
    pub fn read(fs: &RootFs, file: &File) -> Result<Self, Refusal> {
        let refuse = |message| Refusal {
            path: file.path.clone(),
            line: None,
            message,
        };
        let bytes = if file.null {
            Vec::new()
        } else {
            fs.read(&file.path)
                .ok()
                .flatten()
                .ok_or_else(|| refuse("The fragment could not be read".into()))?
        };
        let text = String::from_utf8(bytes).map_err(|e| refuse(format!("Invalid UTF-8: {e}")))?;
        let judge = Judge {
            path: &file.path,
            text: text.trim_end(),
        };
        let mut settings: Table = judge.parse()?;
        let mut blocks = Vec::new();
        if let Some(value) = settings.remove("block") {
            if !value
                .as_array()
                .is_some_and(|array| array.iter().all(Value::is_table))
            {
                return Err(refuse(
                    "The block setting must be an array of tables".into(),
                ));
            }
            for entry in judge.parse::<Blocks>()?.block {
                let path = &file.path;
                let source = Location {
                    path: path.clone(),
                    line: line_of(&text, entry.span().start),
                };
                let mut table = Table::new();
                let mut format = None;
                for (key, value) in entry.into_inner() {
                    if key.get_ref() == "format" {
                        format = Some(Location {
                            path: path.clone(),
                            line: line_of(&text, key.span().start),
                        });
                    }
                    table.insert(key.into_inner(), value.into_inner());
                }
                blocks.push(Block {
                    table,
                    source,
                    format,
                });
            }
        }
        Ok(Self {
            file: file.clone(),
            text,
            blocks,
            settings,
        })
    }
}

/// The merged result and the fragments that did or did not contribute.
#[derive(Debug, Default)]
pub struct Fragments {
    /// Effective blocks in display order.
    pub blocks: Vec<Block>,
    /// Accepted fragments and whether each was selected from the user directory.
    pub accepted: Vec<(Fragment, bool)>,
    /// Skipped fragments.
    pub skipped: Vec<Refusal>,
    settings: Table,
}

/// Fragment documents shared across commands and the shipped catalogue.
#[derive(Debug, Default)]
pub struct Reader {
    parsed: BTreeMap<String, Result<Fragment, Refusal>>,
}

impl Reader {
    /// Reads a fragment once per inspection.
    pub fn read(&mut self, fs: &RootFs, file: &File) -> &Result<Fragment, Refusal> {
        self.parsed
            .entry(file.path.clone())
            .or_insert_with(|| Fragment::read(fs, file))
    }

    /// Loads the two named folders, in file name order with user precedence.
    pub fn merge(
        &mut self,
        fs: &RootFs,
        shipped: Option<&str>,
        user: Option<&str>,
        home: Option<&str>,
    ) -> Fragments {
        let mut entries = BTreeMap::new();
        for (dir, user) in [(shipped, false), (user, true)] {
            if let Some(dir) = dir {
                entries.extend(
                    files(fs, dir)
                        .into_iter()
                        .map(|(name, file)| (name, (file, user))),
                );
            }
        }
        let mut result = Fragments::default();
        for (file, user) in entries.into_values() {
            let outcome = self
                .read(fs, &file)
                .as_ref()
                .map_err(Clone::clone)
                .and_then(|fragment| {
                    result.apply(fs, fragment, home)?;
                    Ok(fragment)
                });
            match outcome {
                Ok(fragment) => result.accepted.push((fragment.clone(), user)),
                Err(error) => result.skipped.push(error),
            }
        }
        result
    }
}

impl Fragments {
    fn apply(
        &mut self,
        fs: &RootFs,
        fragment: &Fragment,
        home: Option<&str>,
    ) -> Result<(), Refusal> {
        let judge = Judge {
            path: &fragment.file.path,
            text: &fragment.text,
        };
        let mut settings = self.settings.clone();
        let mut blocks = self.blocks.clone();
        merge_tables(&mut settings, fragment.settings.clone());
        for entry in &fragment.blocks {
            apply_block(&mut blocks, entry.clone())
                .map_err(|message| judge.refuse(None, message))?;
        }
        for (key, value) in &settings {
            let value = Spanned::new(0..0, value.clone());
            judge_field(fs, &judge, key, 0, &value, home)
                .map_err(|e| judge.refuse(None, e.to_string()))?
                .map_err(|e| judge.refuse(None, e.message))?;
        }
        for block in &blocks {
            block_name(block.table.get("block"), true)
                .map_err(|message| judge.refuse(None, message))?;
        }
        self.settings = settings;
        self.blocks = blocks;
        Ok(())
    }
}

fn apply_block(blocks: &mut Vec<Block>, entry: Block) -> Result<(), String> {
    let id = entry
        .table
        .get("id")
        .map(|id| {
            id.as_str()
                .filter(|id| !id.is_empty())
                .ok_or("A block ID must be a nonempty string")
        })
        .transpose()?;
    let previous = id.and_then(|id| {
        blocks
            .iter()
            .position(|block| block.string("id") == Some(id))
    });
    if let Some(remove) = entry.table.get("remove") {
        if remove.as_bool() != Some(true) || id.is_none() || entry.table.len() != 2 {
            return Err("Removal requires a block ID and remove = true alone".into());
        }
        if let Some(previous) = previous {
            blocks.remove(previous);
        }
        return Ok(());
    }
    if let Some(previous) = previous {
        let mut block = blocks.remove(previous);
        if entry.table.contains_key("block") && entry.table.get("block") != block.table.get("block")
        {
            blocks.push(entry);
        } else {
            merge_tables(&mut block.table, entry.table);
            if entry.format.is_some() {
                block.format = entry.format;
            }
            blocks.push(block);
        }
    } else {
        if id.is_some() && !entry.table.contains_key("block") {
            return Err("A new block ID needs a block type".into());
        }
        blocks.push(entry);
    }
    Ok(())
}

fn merge_tables(base: &mut Table, next: Table) {
    for (key, value) in next {
        match (base.get_mut(&key), value) {
            (Some(Value::Table(base)), Value::Table(next)) => merge_tables(base, next),
            (_, value) => {
                base.insert(key, value);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempTree;

    #[test]
    fn an_id_overlay_updates_nested_settings_and_the_format_origin() {
        let tree = TempTree::new();
        let packaged = "/presets/61_weekday.toml";
        let personal = "/home/u/bar-parts/62_weekday.toml";
        tree.file(
            packaged,
            "[[block]]\nblock='time'\nid='weekday_clock'\nformat='previous'\n[block.theme_overrides]\nidle_bg='#234567'\nidle_fg='#ffffff'\n",
        )
        .file(
            personal,
            "# preserve the packaged background\n[[block]]\nid='weekday_clock'\nformat='next'\n[block.theme_overrides]\nidle_fg='#abcdef'\n",
        )
        .file(
            "/home/u/bar-parts/63_unused.toml",
            "[[block]]\nid='absent_clock'\nremove=true\n",
        )
        .file(
            "/home/u/bar-parts/64_refresh.toml",
            "[[block]]\nid='weekday_clock'\ninterval=15\n",
        );
        let fs = RootFs::new(tree.root()).unwrap();
        let merged = Reader::default().merge(
            &fs,
            Some("/presets"),
            Some("/home/u/bar-parts"),
            Some("/home/u"),
        );
        assert!(merged.skipped.is_empty());
        assert_eq!(merged.accepted.len(), 4);
        assert_eq!(merged.blocks.len(), 1);
        let clock = &merged.blocks[0];
        assert_eq!(clock.source.path, packaged);
        assert_eq!(clock.string("format"), Some("next"));
        assert_eq!(clock.table["interval"].as_integer(), Some(15));
        assert_eq!(
            clock.format,
            Some(Location {
                path: personal.into(),
                line: 4,
            })
        );
        assert_eq!(
            clock.table["theme_overrides"]["idle_bg"].as_str(),
            Some("#234567")
        );
        assert_eq!(
            clock.table["theme_overrides"]["idle_fg"].as_str(),
            Some("#abcdef")
        );
    }

    #[test]
    fn an_unreadable_fragment_or_theme_is_refused_at_the_fragment_path() {
        let tree = TempTree::new();
        let vanished = "/pieces/27_vanishing.toml";
        let palette = "/styles/palette.toml";
        let referring = "/pieces/28_palette.toml";
        tree.file(vanished, "")
            .file(palette, "")
            .file(referring, format!("[theme]\ntheme='{palette}'\n"));
        std::fs::OpenOptions::new()
            .write(true)
            .open(tree.path(palette))
            .unwrap()
            .set_len(crate::rootfs::MAX_FILE_SIZE + 1)
            .unwrap();
        let fs = RootFs::new(tree.root()).unwrap();
        let found = files(&fs, "/pieces");
        std::fs::remove_file(tree.path(vanished)).unwrap();
        let refusal = Fragment::read(&fs, &found["27_vanishing.toml"]).unwrap_err();
        assert_eq!(refusal.path, vanished);
        assert_eq!(refusal.line, None);
        assert!(refusal.message.contains("read"));

        let merged = Reader::default().merge(&fs, Some("/pieces"), None, None);
        assert!(merged.accepted.is_empty());
        assert_eq!(merged.skipped.len(), 1);
        assert_eq!(merged.skipped[0].path, referring);
        assert!(merged.skipped[0].message.contains(palette));
        assert!(merged.skipped[0].message.contains("larger than"));
    }

    #[test]
    fn file_masks_and_block_id_edits_set_the_final_display_order() {
        let tree = TempTree::new();
        tree.file("/defaults/31_panel.toml", "[[block]]\nblock = 'time'\nid = 'calendar_card'\nformat = 'weekday'\n[[block]]\nblock = 'cpu'\nid = 'load_chart'\n")
            .file("/defaults/32_discard.toml", "[[block]]\nblock = 'cpu'\nid = 'guest_load'\n")
            .link("/home/u/status-pieces/32_discard.toml", "/dev/null")
            .file("/home/u/status-pieces/34_style.toml", "[[block]]\nid = 'calendar_card'\nformat = 'long date'\n")
            .file("/home/u/status-pieces/35_refresh.toml", "[[block]]\nid = 'load_chart'\nblock = 'memory'\n")
            .file("/home/u/status-pieces/41_prune.toml", "[[block]]\nid = 'calendar_card'\nremove = true\n")
            .link("/home/u/status-pieces/31_panel.toml", "/absent/panel.toml")
            .dir("/home/u/status-pieces/36_directory.toml")
            .file("/home/u/status-pieces/.draft.toml", "excluded");
        let fs = RootFs::new(tree.root()).unwrap();
        let merged = Reader::default().merge(
            &fs,
            Some("/defaults"),
            Some("/home/u/status-pieces"),
            Some("/home/u"),
        );
        assert!(merged.skipped.is_empty());
        assert_eq!(merged.accepted.len(), 5);
        assert_eq!(merged.blocks.len(), 1);
        assert_eq!(merged.blocks[0].string("block"), Some("memory"));
    }

    #[test]
    fn a_refused_fragment_does_not_commit_its_partial_edits() {
        let tree = TempTree::new();
        let refused = [
            ("01", "block = []\n[[unclosed"),
            ("02", "block = [17]"),
            ("03", "[[block]]\nblock='net'\nid=11"),
            ("04", "[[block]]\nblock='net'\nid=''"),
            ("05", "[[block]]\nid='wired_uplink'\nremove=false"),
            ("06", "[[block]]\nremove=true"),
            (
                "07",
                "[[block]]\nid='wired_uplink'\nremove=true\nformat='inactive'",
            ),
            ("08", "[[block]]\nid='never_declared'"),
            ("09", "extra_option = true"),
            ("10", "[[block]]\nblock='local_meter'"),
            ("11", "[[block]]\nformat='bare label'"),
            ("12", "theme = 'prelude'"),
            ("13", "icons = 'prelude'"),
            (
                "14",
                "[[block]]\nid='wired_uplink'\nremove=true\n[[block]]\nid='undeclared_meter'",
            ),
        ];
        tree.file(
            "/presets/00-network.toml",
            "[[block]]\nblock='net'\nid='wired_uplink'\n",
        )
        .file("/personal/15-encoding.toml", [254]);
        for (name, text) in refused {
            tree.file(&format!("/personal/{name}-bad.toml"), text);
        }
        let fs = RootFs::new(tree.root()).unwrap();
        let merged = Reader::default().merge(&fs, Some("/presets"), Some("/personal"), None);
        assert_eq!(merged.skipped.len(), 15);
        assert_eq!(merged.skipped[0].line, Some(2));
        assert_eq!(merged.blocks.len(), 1);
        assert_eq!(merged.blocks[0].string("id"), Some("wired_uplink"));
    }
}
