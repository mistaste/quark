use crate::CreatePreset;

/// User-facing commands shared by the native menu, keyboard action bindings,
/// and the Windows in-window menu.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Command {
    Open,
    Create,
    CreateFolder,
    CreateFast,
    CreateFolderFast,
    CreateExperimentalFast,
    CreateFolderExperimentalFast,
    CreateStore,
    CreateFolderStore,
    CreateMixed,
    Find,
    Cut,
    Copy,
    Paste,
    SelectAll,
    Cancel,
    CloseArchive,
    Close,
    Quit,
    Minimize,
    Zoom,
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct CommandState {
    pub(crate) probe: bool,
    pub(crate) dialog: bool,
    pub(crate) writing: bool,
    pub(crate) opening: bool,
    pub(crate) archive: bool,
    pub(crate) archive_visible: bool,
    pub(crate) pending_write: bool,
    pub(crate) search_visible: bool,
    pub(crate) search_focused: bool,
    pub(crate) search_has_text: bool,
    pub(crate) search_has_selection: bool,
    pub(crate) cancellable: bool,
}

impl CommandState {
    pub(crate) fn allows(self, command: Command) -> bool {
        let file_ready = !self.probe && !self.dialog && !self.writing;
        let search_ready = !self.probe && !self.dialog && self.search_visible && !self.opening;
        let editing = search_ready && self.search_focused;
        match command {
            Command::Open => file_ready,
            Command::Create
            | Command::CreateFolder
            | Command::CreateFast
            | Command::CreateFolderFast
            | Command::CreateExperimentalFast
            | Command::CreateFolderExperimentalFast
            | Command::CreateStore
            | Command::CreateFolderStore
            | Command::CreateMixed => file_ready && !self.opening,
            Command::Find => search_ready,
            Command::Copy | Command::Cut => editing && self.search_has_selection,
            Command::Paste => editing,
            Command::SelectAll => editing && self.search_has_text,
            Command::Cancel => self.cancellable && !self.dialog,
            Command::CloseArchive => {
                file_ready
                    && !self.opening
                    && !self.pending_write
                    && self.archive
                    && self.archive_visible
            }
            Command::Close | Command::Quit => !self.writing && !self.dialog,
            Command::Minimize | Command::Zoom => !self.dialog,
        }
    }

    #[cfg(test)]
    pub(crate) fn accepts_drop(self, count: usize) -> bool {
        count == 1 && self.allows(Command::Open)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum MenuGroup {
    App,
    File,
    Edit,
    Window,
}

impl MenuGroup {
    pub(crate) const ALL: [Self; 4] = [Self::App, Self::File, Self::Edit, Self::Window];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::App => "Quark",
            Self::File => crate::i18n::tr(crate::i18n::Key::K233),
            Self::Edit => crate::i18n::tr(crate::i18n::Key::K328),
            Self::Window => crate::i18n::tr(crate::i18n::Key::K329),
        }
    }

    pub(crate) fn commands(self) -> &'static [Command] {
        match self {
            Self::App => &[Command::Quit],
            Self::File => &[
                Command::Open,
                Command::Create,
                Command::CreateFolder,
                Command::CreateFast,
                Command::CreateFolderFast,
                Command::CreateExperimentalFast,
                Command::CreateFolderExperimentalFast,
                Command::CreateStore,
                Command::CreateFolderStore,
                Command::CreateMixed,
                Command::Cancel,
                Command::CloseArchive,
                Command::Close,
            ],
            Self::Edit => &[
                Command::Cut,
                Command::Copy,
                Command::Paste,
                Command::SelectAll,
                Command::Find,
            ],
            Self::Window => &[Command::Minimize, Command::Zoom],
        }
    }
}

impl Command {
    pub(crate) fn create_preset(self) -> Option<CreatePreset> {
        match self {
            Self::Create | Self::CreateFolder => Some(CreatePreset::Standard),
            Self::CreateFast | Self::CreateFolderFast => Some(CreatePreset::Fast),
            Self::CreateExperimentalFast | Self::CreateFolderExperimentalFast => {
                Some(CreatePreset::ExperimentalFast)
            }
            Self::CreateStore | Self::CreateFolderStore => Some(CreatePreset::Store),
            _ => None,
        }
    }

    pub(crate) fn id(self) -> &'static str {
        match self {
            Self::Open => "menu-open",
            Self::Create => "menu-create",
            Self::CreateFolder => "menu-create-folder",
            Self::CreateFast => "menu-create-fast",
            Self::CreateFolderFast => "menu-create-folder-fast",
            Self::CreateExperimentalFast => "menu-create-experimental-fast",
            Self::CreateFolderExperimentalFast => "menu-create-folder-experimental-fast",
            Self::CreateStore => "menu-create-store",
            Self::CreateFolderStore => "menu-create-folder-store",
            Self::CreateMixed => "menu-create-mixed",
            Self::Find => "menu-find",
            Self::Cut => "menu-cut",
            Self::Copy => "menu-copy",
            Self::Paste => "menu-paste",
            Self::SelectAll => "menu-select-all",
            Self::Cancel => "menu-cancel",
            Self::CloseArchive => "menu-close-archive",
            Self::Close => "menu-close",
            Self::Quit => "menu-quit",
            Self::Minimize => "menu-minimize",
            Self::Zoom => "menu-zoom",
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Open => crate::i18n::tr(crate::i18n::Key::K330),
            Self::Create => crate::i18n::tr(crate::i18n::Key::K331),
            Self::CreateFolder => crate::i18n::tr(crate::i18n::Key::K430),
            Self::CreateFast => crate::i18n::tr(crate::i18n::Key::K332),
            Self::CreateFolderFast => crate::i18n::tr(crate::i18n::Key::K333),
            Self::CreateExperimentalFast => crate::i18n::tr(crate::i18n::Key::K334),
            Self::CreateFolderExperimentalFast => crate::i18n::tr(crate::i18n::Key::K335),
            Self::CreateStore => crate::i18n::tr(crate::i18n::Key::K336),
            Self::CreateFolderStore => crate::i18n::tr(crate::i18n::Key::K337),
            Self::CreateMixed => crate::i18n::tr(crate::i18n::Key::K338),
            Self::Find => crate::i18n::tr(crate::i18n::Key::K339),
            Self::Cut => crate::i18n::tr(crate::i18n::Key::K340),
            Self::Copy => crate::i18n::tr(crate::i18n::Key::K341),
            Self::Paste => crate::i18n::tr(crate::i18n::Key::K342),
            Self::SelectAll => crate::i18n::tr(crate::i18n::Key::K343),
            Self::Cancel => crate::i18n::tr(crate::i18n::Key::K344),
            Self::CloseArchive => crate::i18n::tr(crate::i18n::Key::K345),
            Self::Close => crate::i18n::tr(crate::i18n::Key::K346),
            Self::Quit => crate::i18n::tr(crate::i18n::Key::K347),
            Self::Minimize => crate::i18n::tr(crate::i18n::Key::K348),
            Self::Zoom => crate::i18n::tr(crate::i18n::Key::K349),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn active_write_keeps_close_quit_and_new_outputs_disabled() {
        let state = CommandState {
            writing: true,
            archive: true,
            cancellable: true,
            ..Default::default()
        };
        for blocked in [
            Command::Open,
            Command::Create,
            Command::CreateFolder,
            Command::CreateFast,
            Command::CreateFolderFast,
            Command::CreateExperimentalFast,
            Command::CreateFolderExperimentalFast,
            Command::CreateStore,
            Command::CreateFolderStore,
            Command::CreateMixed,
            Command::Close,
            Command::Quit,
        ] {
            assert!(!state.allows(blocked));
        }
        assert!(!state.accepts_drop(1));
        assert!(state.allows(Command::Cancel));
        let settled = CommandState {
            writing: false,
            cancellable: false,
            ..state
        };
        assert!(settled.allows(Command::Close));
        assert!(settled.allows(Command::Quit));
        assert!(!settled.allows(Command::Cancel));
    }

    #[test]
    fn file_picker_and_probe_do_not_open_unexpected_input() {
        let ready = CommandState::default();
        assert!(ready.accepts_drop(1));
        assert!(!ready.accepts_drop(0));
        assert!(!ready.accepts_drop(2));
        for state in [
            CommandState {
                dialog: true,
                ..ready
            },
            CommandState {
                probe: true,
                ..ready
            },
        ] {
            assert!(!state.accepts_drop(1));
            assert!(!state.allows(Command::Create));
        }
        let opening = CommandState {
            opening: true,
            ..ready
        };
        assert!(opening.allows(Command::Open));
        assert!(!opening.allows(Command::CreateFolder));
    }

    #[test]
    fn mixed_creation_has_its_own_explicit_command_and_same_gate() {
        let ready = CommandState::default();
        assert!(ready.allows(Command::CreateMixed));
        assert_eq!(Command::CreateMixed.create_preset(), None);
        assert!(MenuGroup::File.commands().contains(&Command::CreateMixed));
        for state in [
            CommandState {
                dialog: true,
                ..ready
            },
            CommandState {
                writing: true,
                ..ready
            },
            CommandState {
                opening: true,
                ..ready
            },
            CommandState {
                probe: true,
                ..ready
            },
        ] {
            assert!(!state.allows(Command::CreateMixed));
        }
    }

    #[test]
    fn creation_presets_are_explicit_and_use_the_same_command_gate() {
        let ready = CommandState::default();
        for (standard, fast, store) in [
            (Command::Create, Command::CreateFast, Command::CreateStore),
            (
                Command::CreateFolder,
                Command::CreateFolderFast,
                Command::CreateFolderStore,
            ),
        ] {
            assert_eq!(standard.create_preset(), Some(CreatePreset::Standard));
            assert_eq!(fast.create_preset(), Some(CreatePreset::Fast));
            assert_eq!(store.create_preset(), Some(CreatePreset::Store));
            assert!(ready.allows(standard));
            assert!(ready.allows(fast));
            assert!(ready.allows(store));
            assert!(MenuGroup::File.commands().contains(&fast));
            assert!(MenuGroup::File.commands().contains(&store));
            for state in [
                CommandState {
                    dialog: true,
                    ..ready
                },
                CommandState {
                    probe: true,
                    ..ready
                },
                CommandState {
                    opening: true,
                    ..ready
                },
                CommandState {
                    writing: true,
                    ..ready
                },
            ] {
                assert!(!state.allows(standard));
                assert!(!state.allows(fast));
                assert!(!state.allows(store));
            }
        }
        assert_eq!(Command::Open.create_preset(), None);
    }

    #[test]
    fn experimental_fast_is_explicit_and_uses_the_same_gate() {
        let ready = CommandState::default();
        for command in [
            Command::CreateExperimentalFast,
            Command::CreateFolderExperimentalFast,
        ] {
            assert_eq!(
                command.create_preset(),
                Some(CreatePreset::ExperimentalFast)
            );
            assert!(command.label().contains("Experimental Fast"));
            assert!(command.label().contains("speed/size vary"));
            assert!(MenuGroup::File.commands().contains(&command));
            assert!(ready.allows(command));
            for state in [
                CommandState {
                    dialog: true,
                    ..ready
                },
                CommandState {
                    probe: true,
                    ..ready
                },
                CommandState {
                    opening: true,
                    ..ready
                },
                CommandState {
                    writing: true,
                    ..ready
                },
            ] {
                assert!(!state.allows(command));
            }
        }
        assert_eq!(
            Command::Create.create_preset(),
            Some(CreatePreset::Standard)
        );
        assert_eq!(
            Command::CreateFast.create_preset(),
            Some(CreatePreset::Fast)
        );
    }

    #[test]
    fn edit_commands_are_scoped_to_search_not_archive_selection() {
        let state = CommandState {
            archive: true,
            search_visible: true,
            search_has_text: true,
            search_has_selection: true,
            ..Default::default()
        };
        assert!(state.allows(Command::Find));
        for command in [
            Command::Cut,
            Command::Copy,
            Command::Paste,
            Command::SelectAll,
        ] {
            assert!(!state.allows(command));
            assert!(CommandState {
                search_focused: true,
                ..state
            }
            .allows(command));
        }
        let empty = CommandState {
            search_focused: true,
            search_has_text: false,
            search_has_selection: false,
            ..state
        };
        assert!(!empty.allows(Command::Cut));
        assert!(!empty.allows(Command::Copy));
        assert!(!empty.allows(Command::SelectAll));
        assert!(empty.allows(Command::Paste));
    }

    #[test]
    fn local_visible_search_keeps_shortcuts_without_an_open_archive() {
        let state = CommandState {
            search_visible: true,
            search_focused: true,
            search_has_text: true,
            search_has_selection: true,
            ..Default::default()
        };
        for command in [
            Command::Find,
            Command::Cut,
            Command::Copy,
            Command::Paste,
            Command::SelectAll,
        ] {
            assert!(state.allows(command));
            assert!(!CommandState {
                search_visible: false,
                ..state
            }
            .allows(command));
            assert!(!CommandState {
                dialog: true,
                ..state
            }
            .allows(command));
        }
    }

    #[test]
    fn close_archive_is_only_the_visible_idle_active_session() {
        let ready = CommandState {
            archive: true,
            archive_visible: true,
            ..Default::default()
        };
        assert!(ready.allows(Command::CloseArchive));
        assert!(MenuGroup::File.commands().contains(&Command::CloseArchive));
        assert_ne!(Command::CloseArchive.id(), Command::Close.id());
        for blocked in [
            CommandState {
                archive: false,
                ..ready
            },
            CommandState {
                archive_visible: false,
                ..ready
            },
            CommandState {
                probe: true,
                ..ready
            },
            CommandState {
                dialog: true,
                ..ready
            },
            CommandState {
                writing: true,
                ..ready
            },
            CommandState {
                opening: true,
                ..ready
            },
            CommandState {
                pending_write: true,
                ..ready
            },
        ] {
            assert!(!blocked.allows(Command::CloseArchive));
        }
    }

    #[test]
    fn menu_groups_have_unique_commands_and_names() {
        let mut ids = std::collections::BTreeSet::new();
        for group in MenuGroup::ALL {
            assert!(!group.label().is_empty());
            for command in group.commands() {
                assert!(ids.insert(command.id()));
                assert!(!command.label().is_empty());
            }
        }
        assert_eq!(ids.len(), 21);
    }
}
