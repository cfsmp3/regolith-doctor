//! Accessibility options in the already expanded sway configuration.

use doctor_core::Evidence;
use doctor_core::wm::lines::{split_args, strip_quotes};
use doctor_core::wm::{Config, Role};

use super::typing::AIDS;

#[derive(Default)]
pub(super) struct Options {
    pub inputs: Vec<Line>,
    pub seats: Vec<Line>,
}

pub(super) struct Line {
    pub key: String,
    pub value: String,
    pub user_partial: bool,
    origin: Evidence,
}

impl Line {
    pub fn evidence(&self) -> Evidence {
        self.origin.clone()
    }
}

#[derive(Clone, Copy)]
enum Scope {
    Input,
    Seat,
}

fn scope(command: &str, name: &str) -> Option<Scope> {
    if name.is_empty() {
        return None;
    }
    match command.to_ascii_lowercase().as_str() {
        // Wildcards, keyboard types and per-device selectors all take part.
        "input" => Some(Scope::Input),
        "seat" => Some(Scope::Seat),
        _ => None,
    }
}

impl From<&Config> for Options {
    fn from(config: &Config) -> Self {
        let mut options = Self::default();
        let mut block = None;
        for statement in &config.statements {
            let expanded = statement.text.trim_end();
            let words = split_args(if statement.opens {
                expanded.trim_end_matches('{').trim_end()
            } else {
                expanded
            });
            let directive = match words.as_slice() {
                [command, name] if !statement.in_block && statement.opens => {
                    block = scope(command, strip_quotes(name)).map(|scope| (statement.file, scope));
                    None
                }
                [command, name, key, value] if !statement.in_block && !statement.opens => {
                    block = None;
                    scope(command, strip_quotes(name)).map(|scope| (scope, key, value))
                }
                [key, value] if statement.in_block && !statement.opens => block
                    .filter(|(file, _)| *file == statement.file)
                    .map(|(_, scope)| (scope, key, value)),
                _ => {
                    if !statement.in_block || statement.opens {
                        block = None;
                    }
                    None
                }
            };
            let Some((scope, key, value)) = directive else {
                continue;
            };
            let key = key.to_ascii_lowercase();
            let lines = match scope {
                Scope::Input
                    if AIDS
                        .iter()
                        .flat_map(|aid| aid.options)
                        .any(|option| option.word == key) =>
                {
                    &mut options.inputs
                }
                Scope::Seat
                    if matches!(
                        key.as_str(),
                        "secondary_click" | "hover_click" | "locate_pointer"
                    ) =>
                {
                    &mut options.seats
                }
                _ => continue,
            };
            let origin = config.origin(statement.file, statement.line);
            lines.push(Line {
                key,
                value: strip_quotes(value).to_owned(),
                user_partial: config.files[statement.file].kind == Role::User,
                origin: Evidence::file(origin.path)
                    .at_line(origin.line)
                    .with_note(config.raw(statement.file, statement.line)),
            });
        }
        options
    }
}

#[cfg(test)]
mod tests {
    use doctor_core::testutil::TempTree;
    use doctor_core::{RootFs, Session};

    use super::*;

    #[test]
    fn keyboard_identifiers_and_named_seat_blocks_use_the_loaded_lines() {
        let tree = TempTree::new();
        tree.file(
            "/etc/regolith/sway/config",
            concat!(
                "input * sticky_keys enabled\n",
                "input type:keyboard slow_keys 100\n",
                "input \"1:2:A Keyboard\" {\n",
                "  bounce_keys 200\n",
                "}\n",
                "seat guest {\n",
                "  locate_pointer enabled\n",
                "}\n",
                "input type:keyboard xkb_layout gb\n",
            ),
        );
        let fs = RootFs::new(tree.root()).unwrap();
        let world = doctor_core::wm::World::read(&fs, None);
        let options = Options::from(&world.config(&fs, Session::Sway));
        let inputs: Vec<_> = options
            .inputs
            .iter()
            .map(|line| (line.key.as_str(), line.value.as_str(), line.origin.line))
            .collect();
        assert_eq!(
            inputs,
            [
                ("sticky_keys", "enabled", Some(1)),
                ("slow_keys", "100", Some(2)),
                ("bounce_keys", "200", Some(4))
            ]
        );
        assert_eq!(options.seats.len(), 1);
        assert_eq!(options.seats[0].key, "locate_pointer");
        assert_eq!(options.seats[0].origin.line, Some(7));
    }

    #[test]
    fn empty_selectors_and_unrelated_seat_options_are_ignored() {
        let tree = TempTree::new();
        tree.file(
            "/etc/regolith/sway/config",
            concat!(
                "input \"\" sticky_keys enabled\n",
                "seat \"\" hover_click enabled\n",
                "seat guest {\n",
                "  fallback true\n",
                "  locate_pointer enabled\n",
                "}\n",
            ),
        );
        let fs = RootFs::new(tree.root()).unwrap();
        let world = doctor_core::wm::World::read(&fs, None);
        let options = Options::from(&world.config(&fs, Session::Sway));
        assert!(options.inputs.is_empty());
        assert_eq!(options.seats.len(), 1);
        assert_eq!(options.seats[0].key, "locate_pointer");
        assert_eq!(options.seats[0].evidence().line, Some(5));
    }
}
