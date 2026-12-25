//! The effective sources, dialog, user commands and post-logout runner.

use doctor_core::gsettings::{Origin, SessionInfo, Settings, sessions};
use doctor_core::gvariant::Value;
use doctor_core::installed::PackageSystem;
use doctor_core::session::apps::{self, Verdict};
use doctor_core::session::settings::Layer;
use doctor_core::session::{Inputs, SessionModel, Spec, join};
use doctor_core::wm::vars::Table;
use doctor_core::wm::{Binding, Config, Model, Origin as WmOrigin, Wm, World, base_name};
use doctor_core::xres::session::Resolved as Resources;
use doctor_core::{CheckError, Context, Evidence, FileKind, Session, dpkg, os_release, rpmdb};

use crate::input::gate;
use crate::power::{
    powerd_problem,
    units::{PACKAGE_DIR, Unit},
};
use crate::session::input_methods::marker;
use crate::session::services::units::Resolver;
use crate::settings::{FLASHBACK, origin_evidence};
use crate::wm::files::{dropped_partials, same_name_files};

use super::command::{Action, Command, Program, programs};

const POWERD: &str = "/usr/bin/regolith-powerd";
const DIALOG_MARK: &[u8] = b"org.gnome.SessionManager.EndSessionDialog";
pub(super) const DIALOG_KEY: &str = "end-session-dialog";
const MEDIA: &str = "org.gnome.settings-daemon.plugins.media-keys";
const EXIT_TARGET: &str = "gnome-session-shutdown.target";
pub(super) const POST: &str = "regolith-post-logout.service";

pub(super) struct EndSession {
    pub(super) sessions: Vec<SessionExit>,
    pub(super) requesters: Vec<(String, Evidence)>,
    pub(super) script: Option<Script>,
    pub(super) builtin: bool,
}

pub(super) struct SessionExit {
    pub(super) session: Session,
    pub(super) dialog: Dialog,
    pub(super) bindings: Vec<Source>,
    user_commands: Vec<Source>,
    pub(super) desktop_requests: Vec<Source>,
    pub(super) ipc_entries: Vec<PromptSource>,
    pub(super) accelerators: Vec<PromptSource>,
    pub(super) prompt_cause: Option<(&'static str, Evidence)>,
    pub(super) exit_marker: Option<Evidence>,
    pub(super) main_unit: String,
    pub(super) post_problem: Option<(&'static str, Evidence)>,
}

pub(super) enum Dialog {
    Answers,
    Missing(Evidence),
    NoFlashback,
}

pub(super) struct Source {
    pub(super) label: String,
    pub(super) evidence: Vec<Evidence>,
    pub(super) command: Command,
    pub(super) kind: SourceKind,
    user: bool,
}

pub(super) enum SourceKind {
    Binding,
    Exec,
    Definition,
    Resource(String),
    Other,
}

pub(super) struct PromptSource {
    pub(super) action: Action,
    pub(super) source: Source,
    pub(super) defined: bool,
    pub(super) reports_undefined: bool,
}

pub(super) enum Script {
    Old(String),
    Current {
        path: String,
        interpreter: Option<String>,
        lines: Vec<Vec<Program>>,
    },
}

fn prompt(
    table: &Table,
    action: Action,
    text: &str,
    label: String,
    evidence: Evidence,
    reports_undefined: bool,
) -> PromptSource {
    let variable = action.variable();
    let (command, used) = table.expand_and_uses_sway(text);
    PromptSource {
        action,
        defined: used.iter().any(|name| variable.starts_with(name)),
        reports_undefined,
        source: Source {
            label,
            evidence: vec![evidence],
            command: Command::shell(&command),
            kind: SourceKind::Other,
            user: false,
        },
    }
}

impl EndSession {
    pub(super) fn load(cx: &Context) -> Result<Self, CheckError> {
        let mut model = Self {
            sessions: Vec::new(),
            requesters: Vec::new(),
            script: None,
            builtin: false,
        };
        let infos = sessions(&cx.fs)?;
        if !infos.iter().any(|info| info.installed) {
            return Ok(model);
        }
        let inputs = Inputs::read(cx)?;
        model.builtin = os_release::read(&cx.fs)?.is_some_and(|release| {
            matches!(release.get("VERSION_CODENAME"), Some("jammy" | "bookworm"))
        });
        let world = World::from_packages(&cx.fs, inputs.home.as_deref(), &inputs.packages);
        let settings = Settings::load(&cx.fs, inputs.home.as_deref())?;
        let units = Resolver::new(&cx.fs, inputs.home.as_deref());
        model.requesters = requesters(&inputs)?;
        if !model.builtin {
            model.script = Script::load(&inputs)?;
        }
        for info in infos.into_iter().filter(|info| info.installed) {
            let spec = Spec::of(info.session).expect("Regolith session");
            let launcher = SessionModel::build(&inputs, spec)?;
            let config = world.config(&cx.fs, info.session);
            let (main_unit, mut on_success) =
                units.effective_list(&format!("{}.service", spec.name), "OnSuccess")?;
            let mut session = SessionExit {
                session: info.session,
                dialog: dialog(&inputs, &settings, &info)?,
                bindings: Vec::new(),
                user_commands: Vec::new(),
                desktop_requests: Vec::new(),
                ipc_entries: Vec::new(),
                accelerators: Vec::new(),
                prompt_cause: None,
                exit_marker: on_success.remove(EXIT_TARGET),
                main_unit,
                post_problem: None,
            };
            if matches!(model.script, Some(Script::Current { .. })) {
                session.post_problem = post_problem(&units, spec)?;
            }
            session.read_commands(&world, &config);
            let table = &config.variables_in_force;
            session.read_apps(&inputs, &launcher, table)?;
            if session.session == Session::Sway {
                session.read_accelerators(&inputs, &settings, &info, table)?;
                if session
                    .ipc_entries
                    .iter()
                    .chain(&session.accelerators)
                    .any(|source| source.reports_undefined && !source.defined)
                {
                    session.prompt_cause = prompt_cause(cx, &world, &config);
                }
            }
            model.sessions.push(session);
        }
        Ok(model)
    }
}

impl SessionExit {
    fn read_commands(&mut self, world: &World, config: &Config) {
        let Some(resources) = &config.resources else {
            return;
        };
        let wm = Wm::of(self.session);
        for (index, binding) in config.bindings.iter().enumerate() {
            if !binding_wins(config, binding, index, wm) {
                continue;
            }
            self.bindings.push(Source {
                label: format!("the {} binding", binding.key),
                evidence: binding_evidence(config, binding),
                command: Command::binding(&binding.command, wm),
                kind: SourceKind::Binding,
                user: world.in_home(&binding.origin.path),
            });
        }
        for exec in &config.execs {
            if !world.in_home(&exec.origin.path) {
                continue;
            }
            let command = config
                .startup
                .iter()
                .find(|start| start.file == exec.file && start.line == exec.line)
                .map_or(exec.command.as_str(), |start| start.command.as_str());
            self.user_commands.push(Source {
                label: "an exec line".to_owned(),
                evidence: vec![wm_evidence(&exec.origin)],
                command: Command::exec(command),
                kind: SourceKind::Exec,
                user: true,
            });
        }
        for variable in &config.variables {
            if !world.in_home(&variable.origin.path) {
                continue;
            }
            if let Some(resource) = &variable.resource {
                if resource.source.is_some()
                    && resources
                        .lookup(resource.key.as_bytes())
                        .is_some_and(|entry| {
                            user_resource(world, resources, &entry.definition.path)
                        })
                    && resource.key.starts_with("wm.program.")
                {
                    // The resource line is the command's source in this case.
                    continue;
                }
            }
            self.user_commands.push(Source {
                label: format!("the {}{} definition", '$', variable.name),
                evidence: vec![wm_evidence(&variable.origin)],
                command: Command::shell(&variable.value),
                kind: SourceKind::Definition,
                user: true,
            });
        }
        for entry in resources.db.entries() {
            let value = &entry.definition;
            let Ok(name) = std::str::from_utf8(&value.name) else {
                continue;
            };
            if !name.starts_with("wm.program.") || !user_resource(world, resources, &value.path) {
                continue;
            }
            let text = String::from_utf8_lossy(&value.value);
            let expanded = match wm {
                Wm::I3 => config.variables_in_force.expand_i3(&text),
                Wm::Sway => config.variables_in_force.expand_sway(&text),
            };
            let mut evidence = Evidence::file(&value.path).at_line(value.line);
            evidence.layer = Some(Layer::User.to_string());
            self.user_commands.push(Source {
                label: name.to_owned(),
                evidence: vec![evidence],
                command: Command::shell(&expanded),
                kind: SourceKind::Resource(name.to_owned()),
                user: true,
            });
        }
    }

    pub(super) fn user_sources(&self) -> impl Iterator<Item = &Source> {
        self.bindings
            .iter()
            .filter(|source| source.user)
            .chain(&self.user_commands)
    }

    fn read_apps(
        &mut self,
        inputs: &Inputs,
        launcher: &SessionModel,
        table: &Table,
    ) -> Result<(), CheckError> {
        for app in apps::evaluate(inputs, launcher)? {
            if app.verdict != Verdict::Listed {
                continue;
            }
            let Some(exec) = app.entry.keys.get("Exec") else {
                continue;
            };
            let Some(value) = app.entry.keys.string("Exec") else {
                continue;
            };
            let command = Command::shell(&value);
            let label = app.id;
            let evidence = Evidence::file(app.entry.path).at_line(exec.line);
            if self.session == Session::I3 {
                if command.direct_requests().any(|request| request.prompts()) {
                    self.desktop_requests.push(Source {
                        label,
                        evidence: vec![evidence],
                        command,
                        kind: SourceKind::Other,
                        user: false,
                    });
                }
            } else if let Some((action, text)) = command.ipc_prompt() {
                let named = Action::ALL
                    .into_iter()
                    .any(|action| label == format!("{}-wayland.desktop", action.key()));
                self.ipc_entries
                    .push(prompt(table, action, &text, label, evidence, named));
            }
        }
        Ok(())
    }

    fn read_accelerators(
        &mut self,
        inputs: &Inputs,
        settings: &Settings,
        info: &SessionInfo,
        table: &Table,
    ) -> Result<(), CheckError> {
        if !gate::mirrors_accelerators(inputs)? {
            return Ok(());
        }
        for action in Action::ALL {
            let key = action.key();
            let evidence = match setting(settings, info, MEDIA, key) {
                Some(value)
                    if value
                        .value
                        .as_strs()
                        .is_some_and(|keys| keys.iter().any(|key| !key.is_empty())) =>
                {
                    setting_evidence(
                        &value.origin,
                        format!("{MEDIA} {key} = {}", value.value.print()),
                    )
                }
                _ => continue,
            };
            self.accelerators.push(prompt(
                table,
                action,
                &action.variable(),
                format!("the {key} accelerator"),
                evidence,
                true,
            ));
        }
        Ok(())
    }
}

fn binding_wins(config: &Config, binding: &Binding, at: usize, wm: Wm) -> bool {
    match wm {
        Wm::I3 => binding.same_as.is_none(),
        Wm::Sway => !config.bindings[at + 1..]
            .iter()
            .any(|later| later.same_key(binding, wm)),
    }
}

fn wm_evidence(origin: &WmOrigin) -> Evidence {
    Evidence::file(&origin.path).at_line(origin.line)
}

fn binding_evidence(config: &Config, binding: &Binding) -> Vec<Evidence> {
    let mut evidence = vec![wm_evidence(&binding.origin)];
    let traced = config
        .statements
        .iter()
        .find(|statement| statement.file == binding.file && statement.line == binding.line);
    let definitions = binding
        .uses
        .iter()
        .copied()
        .chain(traced.into_iter().flat_map(|statement| {
            statement
                .substitutions
                .iter()
                .map(|source| source.definition)
        }));
    for index in definitions {
        if let Some(source) = config.variables[index]
            .resource
            .as_ref()
            .and_then(|resource| resource.source.as_ref())
        {
            let item = wm_evidence(source);
            if !evidence.contains(&item) {
                evidence.push(item);
            }
        }
    }
    evidence
}

fn user_resource(world: &World, resources: &Resources, path: &str) -> bool {
    resources
        .layers
        .layer_of(path)
        .map_or_else(|| world.in_home(path), |layer| layer == Layer::User)
}

fn prompt_cause(cx: &Context, world: &World, config: &Config) -> Option<(&'static str, Evidence)> {
    if let Some(root) = config.root.as_ref().filter(|root| root.user) {
        if !dropped_partials(cx, world, config).is_empty() {
            return Some((
                "CFG-004: the user's root configuration omits shipped partials",
                Evidence::file(&root.path),
            ));
        }
    }
    if config.model != Some(Model::Replacement) {
        return None;
    }
    let name = "55_session_keybindings";
    let replacement = same_name_files(config)
        .into_iter()
        .map(|i| &config.files[i])
        .find(|file| file.replaces.iter().any(|path| base_name(path) == name));
    if let Some(file) = replacement {
        return Some((
            "CFG-002: the user replacement for 55_session_keybindings omits the definition",
            Evidence::file(&file.path),
        ));
    }
    config
        .switch_offs
        .iter()
        .find(|file| file.replaces.iter().any(|path| base_name(path) == name))
        .map(|file| {
            (
                "CFG-002: the user switched off 55_session_keybindings",
                Evidence::file(&file.path),
            )
        })
}

fn setting(
    settings: &Settings,
    info: &SessionInfo,
    schema: &str,
    key: &str,
) -> Option<doctor_core::gsettings::Resolved> {
    let (schema, key) = settings.key(schema, key)?;
    Some(settings.resolve(schema, schema.path.as_deref()?, key, &info.desktops))
}

fn setting_evidence(origin: &Origin, note: impl Into<String>) -> Evidence {
    let mut evidence = origin_evidence(origin, note);
    evidence.layer = Some(
        match origin {
            Origin::User { .. } => "user dconf",
            Origin::Database { .. } => "system dconf",
            Origin::Override { .. } => "schema override",
            Origin::Default { .. } => "schema default",
        }
        .to_owned(),
    );
    evidence
}

fn dialog(inputs: &Inputs, settings: &Settings, info: &SessionInfo) -> Result<Dialog, CheckError> {
    if info.session == Session::I3 {
        if !info.requires("gnome-flashback") {
            return Ok(Dialog::NoFlashback);
        }
        return Ok(match setting(settings, info, FLASHBACK, DIALOG_KEY) {
            Some(value) if value.value == Value::Bool(false) => Dialog::Missing(setting_evidence(
                &value.origin,
                format!("{FLASHBACK} {DIALOG_KEY} = false"),
            )),
            _ => Dialog::Answers,
        });
    }
    if let Some(evidence) = powerd_problem(inputs)? {
        return Ok(Dialog::Missing(evidence));
    }
    Ok(if marker(&inputs.fs, POWERD, DIALOG_MARK)? == Some(true) {
        Dialog::Answers
    } else {
        Dialog::Missing(
            Evidence::file(POWERD).with_note("This build lacks the EndSessionDialog marker"),
        )
    })
}

fn requesters(inputs: &Inputs) -> Result<Vec<(String, Evidence)>, CheckError> {
    let database = match inputs.system {
        PackageSystem::Dpkg => dpkg::STATUS,
        PackageSystem::Rpm => rpmdb::locate(&inputs.fs)?.unwrap_or(rpmdb::PATHS[0]),
    };
    let mut requesters = Vec::new();
    for name in ["update-notifier", "update-manager", "gnome-software"] {
        if let Some(package) = inputs
            .packages
            .iter()
            .find(|p| p.name == name && p.is_installed())
        {
            let mut evidence = Evidence::file(database);
            evidence.package = Some(package.name.clone());
            if inputs.system == PackageSystem::Dpkg {
                evidence.line = Some(package.line);
            }
            requesters.push((package.name.clone(), evidence));
        }
    }
    Ok(requesters)
}

fn post_problem(
    units: &Resolver<'_>,
    spec: &Spec,
) -> Result<Option<(&'static str, Evidence)>, CheckError> {
    let path = match units.find(POST)? {
        Unit::Absent => return Ok(Some(("missing", Evidence::file(join(PACKAGE_DIR, POST))))),
        Unit::Masked(path) => return Ok(Some(("masked", Evidence::file(path)))),
        Unit::Real { path, .. } => path,
    };
    let target = format!("{}.target", spec.name);
    Ok((!units.wants_directly(&target, POST)?).then(|| {
        (
            "not wanted",
            Evidence::file(path).with_note(format!("{target} does not want {POST}")),
        )
    }))
}

impl Script {
    fn load(inputs: &Inputs) -> Result<Option<Self>, CheckError> {
        let Some(path) = inputs.in_home(".config/regolith3/logout") else {
            return Ok(None);
        };
        if inputs.fs.kind(&path)? == FileKind::File {
            if let Some(text) = inputs.fs.read_to_string(&path)? {
                return Ok(Some(Self::Current {
                    path,
                    interpreter: text.lines().next().and_then(interpreter),
                    lines: text.lines().map(programs).collect(),
                }));
            }
        }
        let old = inputs
            .in_home(".config/regolith2/logout")
            .expect("home available");
        Ok((inputs.fs.kind(&old)? == FileKind::File).then_some(Self::Old(old)))
    }
}

fn interpreter(line: &str) -> Option<String> {
    let words = doctor_core::program::split_words(line.strip_prefix("#!")?);
    let mut words = words.iter().map(|word| base_name(word));
    let program = match words.next()? {
        "env" => words.find(|word| !word.starts_with('-') && !word.contains('='))?,
        program => program,
    };
    (!matches!(program, "bash" | "dash" | "sh")).then(|| program.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use doctor_core::RootFs;
    use doctor_core::testutil::TempTree;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn shell_shebangs_agree_with_the_logout_runner() {
        for header in [
            "",
            "#! /usr/bin/sh",
            "#!/usr/bin/env bash",
            "#!/usr/bin/dash",
        ] {
            assert_eq!(interpreter(header), None, "{header}");
        }
        assert_eq!(
            interpreter("#!/usr/bin/env -S LANG=C perl -w").as_deref(),
            Some("perl")
        );
    }

    #[test]
    fn dialog_model_reads_the_flashback_value_and_the_powerd_executable() {
        let tree = TempTree::new();
        const SCHEMA: &str = "/usr/share/glib-2.0/schemas/local-flashback.gschema.xml";
        const OVERRIDE: &str = "/usr/share/glib-2.0/schemas/41-flashback.gschema.override";
        tree.file(
            "/usr/share/gnome-session/sessions/regolith-x11.session",
            "[GNOME Session]\nRequiredComponents=gnome-flashback;\n",
        )
        .file("/usr/share/glib-2.0/schemas/gschemas.compiled", "")
        .file(
            SCHEMA,
            r#"<schemalist><schema id="org.gnome.gnome-flashback" path="/org/gnome/gnome-flashback/"><key name="end-session-dialog" type="b"><default>true</default></key></schema></schemalist>"#,
        )
        .file(
            dpkg::STATUS,
            "Package: regolith-powerd\nStatus: install ok installed\nVersion: 0.11.2\n",
        )
        .file(
            "/usr/lib/systemd/user/regolith-init-powerd.service",
            "[Service]\nExecStart=/usr/bin/regolith-powerd\n",
        )
        .link(
            "/usr/lib/systemd/user/regolith-wayland.target.wants/regolith-init-powerd.service",
            "../regolith-init-powerd.service",
        )
        .file(POWERD, DIALOG_MARK);
        let fs = RootFs::new(tree.root()).unwrap();
        let inputs = Inputs::read(&Context::new(fs.clone())).unwrap();
        let infos = sessions(&fs).unwrap();
        let settings = Settings::load(&fs, None).unwrap();
        assert!(matches!(
            dialog(&inputs, &settings, &infos[0]).unwrap(),
            Dialog::Answers
        ));
        assert!(matches!(
            dialog(&inputs, &settings, &infos[1]).unwrap(),
            Dialog::Missing(_)
        ));

        tree.file(
            OVERRIDE,
            "[org.gnome.gnome-flashback]\nend-session-dialog=false\n",
        );
        std::fs::set_permissions(tree.path(POWERD), std::fs::Permissions::from_mode(0o755))
            .unwrap();
        let settings = Settings::load(&fs, None).unwrap();
        assert!(matches!(
            dialog(&inputs, &settings, &infos[0]).unwrap(),
            Dialog::Missing(evidence) if evidence.path.as_deref() == Some(OVERRIDE)
                && evidence.line == Some(2)
        ));
        assert!(matches!(
            dialog(&inputs, &settings, &infos[1]).unwrap(),
            Dialog::Answers
        ));
        tree.file(POWERD, "build without the dialog");
        assert!(matches!(
            dialog(&inputs, &settings, &infos[1]).unwrap(),
            Dialog::Missing(evidence) if evidence.path.as_deref() == Some(POWERD)
        ));
    }
}
