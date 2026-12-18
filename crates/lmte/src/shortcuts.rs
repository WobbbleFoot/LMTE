//! The command, menu and shortcut tables (design doc, Open Question 2).
//!
//! Everything the menus, the formatting row and the keyboard can trigger is
//! listed here once. Window actions are registered from [`WINDOW_COMMANDS`]
//! and dispatched on [`Cmd`], so a command without a handler does not compile
//! and a shortcut or menu item naming an unknown action fails the tests.

/// Window-level commands (`win.<name>`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Cmd {
    NewTab,
    Open,
    Save,
    SaveAs,
    SaveAll,
    CloseTab,
    CloseWindow,
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    Find,
    FindNext,
    FindPrevious,
    /// Close the find bar (its close button).
    FindClose,
    Replace,
    GotoLine,
    SelectAll,
    TimeDate,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    /// Parameter: heading level, 0 = Paragraph (int32).
    Heading,
    /// Parameter: "bulleted" or "numbered" (string).
    List,
    Bold,
    Italic,
    Strikethrough,
    Link,
    Table,
    ClearFormatting,
    NextTab,
    PreviousTab,
    NextRegion,
    PreviousRegion,
    ActivateAtCaret,
    Settings,
}

/// The parameter type of a command's action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Param {
    None,
    Int32,
    Str,
}

impl Cmd {
    pub fn param(self) -> Param {
        match self {
            Cmd::Heading => Param::Int32,
            Cmd::List => Param::Str,
            _ => Param::None,
        }
    }

    /// Commands that edit the text with lmte-edit: only in Formatted view,
    /// on an editable tab, with formatting turned on.
    pub fn is_formatting(self) -> bool {
        matches!(
            self,
            Cmd::Heading
                | Cmd::List
                | Cmd::Bold
                | Cmd::Italic
                | Cmd::Strikethrough
                | Cmd::Link
                | Cmd::Table
                | Cmd::ClearFormatting
        )
    }
}

/// Every window action: name (without `win.`) and command.
pub const WINDOW_COMMANDS: &[(&str, Cmd)] = &[
    ("new-tab", Cmd::NewTab),
    ("open", Cmd::Open),
    ("save", Cmd::Save),
    ("save-as", Cmd::SaveAs),
    ("save-all", Cmd::SaveAll),
    ("close-tab", Cmd::CloseTab),
    ("close-window", Cmd::CloseWindow),
    ("undo", Cmd::Undo),
    ("redo", Cmd::Redo),
    ("cut", Cmd::Cut),
    ("copy", Cmd::Copy),
    ("paste", Cmd::Paste),
    ("find", Cmd::Find),
    ("find-next", Cmd::FindNext),
    ("find-previous", Cmd::FindPrevious),
    ("find-close", Cmd::FindClose),
    ("replace", Cmd::Replace),
    ("goto-line", Cmd::GotoLine),
    ("select-all", Cmd::SelectAll),
    ("time-date", Cmd::TimeDate),
    ("zoom-in", Cmd::ZoomIn),
    ("zoom-out", Cmd::ZoomOut),
    ("zoom-reset", Cmd::ZoomReset),
    ("heading", Cmd::Heading),
    ("list", Cmd::List),
    ("bold", Cmd::Bold),
    ("italic", Cmd::Italic),
    ("strikethrough", Cmd::Strikethrough),
    ("link", Cmd::Link),
    ("table", Cmd::Table),
    ("clear-formatting", Cmd::ClearFormatting),
    ("next-tab", Cmd::NextTab),
    ("previous-tab", Cmd::PreviousTab),
    ("next-region", Cmd::NextRegion),
    ("previous-region", Cmd::PreviousRegion),
    ("activate-at-caret", Cmd::ActivateAtCaret),
    ("settings", Cmd::Settings),
];

/// Application actions (`app.<name>`, created in app.rs). The last three
/// are boolean toggles backed by Settings.
#[cfg(test)]
pub const APP_ACTIONS: &[&str] = &["new-window", "quit", "formatted", "word-wrap", "status-bar"];

#[cfg(test)]
pub fn window_command(name: &str) -> Option<Cmd> {
    WINDOW_COMMANDS
        .iter()
        .find(|(n, _)| *n == name)
        .map(|&(_, c)| c)
}

/// How a shortcut is installed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Install {
    /// `GtkApplication` accelerators: shown next to the menu item.
    App,
    /// A capture-phase shortcut controller on each window, so the text view
    /// can never swallow the key first (Ctrl+Tab moves focus and Ctrl+Enter
    /// inserts a line in a plain GtkTextView). Not shown in menus.
    Capture,
}

#[derive(Clone, Copy, Debug)]
pub struct Binding {
    /// Detailed action name (`win.save`, `app.quit`).
    pub action: &'static str,
    /// GTK accelerator strings; the first one is the one menus show.
    pub accels: &'static [&'static str],
    pub install: Install,
}

const fn app(action: &'static str, accels: &'static [&'static str]) -> Binding {
    Binding {
        action,
        accels,
        install: Install::App,
    }
}

const fn capture(action: &'static str, accels: &'static [&'static str]) -> Binding {
    Binding {
        action,
        accels,
        install: Install::Capture,
    }
}

/// Every keyboard shortcut. F10 (open the menu) is GtkWindow's own binding
/// for the window's PopoverMenuBar and needs no entry.
pub const BINDINGS: &[Binding] = &[
    // File
    app("win.new-tab", &["<Control>n"]),
    app("app.new-window", &["<Control><Shift>n"]),
    app("win.open", &["<Control>o"]),
    app("win.save", &["<Control>s"]),
    app("win.save-as", &["<Control><Shift>s"]),
    app("win.save-all", &["<Control><Alt>s"]),
    app("win.close-tab", &["<Control>w"]),
    app("win.close-window", &["<Control><Shift>w"]),
    app("app.quit", &["<Control>q"]),
    // Edit
    app("win.undo", &["<Control>z"]),
    app("win.redo", &["<Control>y", "<Control><Shift>z"]),
    app("win.cut", &["<Control>x"]),
    app("win.copy", &["<Control>c"]),
    app("win.paste", &["<Control>v"]),
    app("win.find", &["<Control>f"]),
    app("win.find-next", &["F3"]),
    app("win.find-previous", &["<Shift>F3"]),
    app("win.replace", &["<Control>h"]),
    app("win.goto-line", &["<Control>g"]),
    app("win.select-all", &["<Control>a"]),
    app("win.time-date", &["F5"]),
    // View
    app(
        "win.zoom-in",
        &["<Control>plus", "<Control>equal", "<Control>KP_Add"],
    ),
    app("win.zoom-out", &["<Control>minus", "<Control>KP_Subtract"]),
    app("win.zoom-reset", &["<Control>0", "<Control>KP_0"]),
    // Formatting
    app("win.bold", &["<Control>b"]),
    app("win.italic", &["<Control>i"]),
    app("win.link", &["<Control>k"]),
    // LMTE additions
    capture("win.next-tab", &["<Control>Tab", "<Control>KP_Tab"]),
    capture(
        "win.previous-tab",
        &["<Control><Shift>Tab", "<Control><Shift>ISO_Left_Tab"],
    ),
    capture("win.next-region", &["F6"]),
    capture("win.previous-region", &["<Shift>F6"]),
    capture(
        "win.activate-at-caret",
        &["<Control>Return", "<Control>KP_Enter"],
    ),
];

/// The shortcut a menu item shows for `action` through the menu model's
/// `accel` attribute: only for capture-phase shortcuts, which are not
/// GtkApplication accelerators, so GTK cannot find them on its own.
pub fn menu_accel_hint(action: &str) -> Option<&'static str> {
    BINDINGS
        .iter()
        .find(|b| b.action == action && b.install == Install::Capture)
        .and_then(|b| b.accels.first().copied())
}

pub fn accels_for(action: &str) -> &'static [&'static str] {
    BINDINGS
        .iter()
        .find(|b| b.action == action)
        .map(|b| b.accels)
        .unwrap_or(&[])
}

/// A menu entry: label (with `_` mnemonic) and detailed action.
#[derive(Clone, Copy, Debug)]
pub struct MenuItem {
    pub label: &'static str,
    pub action: &'static str,
    /// Hide the item while its action is disabled (Formatted view when the
    /// Formatting setting is off).
    pub hide_when_disabled: bool,
}

const fn item(label: &'static str, action: &'static str) -> MenuItem {
    MenuItem {
        label,
        action,
        hide_when_disabled: false,
    }
}

/// A top-level menu: label and its sections.
pub struct Menu {
    pub label: &'static str,
    pub sections: &'static [&'static [MenuItem]],
    /// Optional submenu sections after the plain sections: (label, items).
    pub submenus: &'static [(usize, &'static str, &'static [MenuItem])],
}

pub const FILE_MENU: Menu = Menu {
    label: "_File",
    sections: &[
        &[
            item("New _tab", "win.new-tab"),
            item("New _window", "app.new-window"),
            item("_Open…", "win.open"),
        ],
        &[
            item("_Save", "win.save"),
            item("Save _as…", "win.save-as"),
            item("Save a_ll", "win.save-all"),
        ],
        &[
            item("_Close tab", "win.close-tab"),
            item("Close win_dow", "win.close-window"),
            item("E_xit", "app.quit"),
        ],
    ],
    submenus: &[],
};

pub const EDIT_MENU: Menu = Menu {
    label: "_Edit",
    sections: &[
        &[item("_Undo", "win.undo"), item("_Redo", "win.redo")],
        &[
            item("Cu_t", "win.cut"),
            item("_Copy", "win.copy"),
            item("_Paste", "win.paste"),
        ],
        &[
            item("_Find…", "win.find"),
            item("Find _next", "win.find-next"),
            item("Find pre_vious", "win.find-previous"),
            item("R_eplace…", "win.replace"),
            item("_Go to line…", "win.goto-line"),
        ],
        &[
            item("Select _all", "win.select-all"),
            item("Time/_Date", "win.time-date"),
        ],
        &[item("Open _link or toggle task", "win.activate-at-caret")],
    ],
    submenus: &[],
};

pub const VIEW_MENU: Menu = Menu {
    label: "_View",
    sections: &[
        &[
            item("_Status bar", "app.status-bar"),
            item("_Word wrap", "app.word-wrap"),
            MenuItem {
                label: "_Formatted view",
                action: "app.formatted",
                hide_when_disabled: true,
            },
        ],
        // The keyboard paths out of the text (Tab types a tab there), shown
        // here so their keys can be found (WCAG 2.1.2).
        &[
            item("Next _tab", "win.next-tab"),
            item("Previous ta_b", "win.previous-tab"),
            item("Next _region", "win.next-region"),
            item("Pr_evious region", "win.previous-region"),
        ],
    ],
    // The Zoom submenu goes first, as in Notepad.
    submenus: &[(
        0,
        "_Zoom",
        &[
            item("Zoom _in", "win.zoom-in"),
            item("Zoom _out", "win.zoom-out"),
            item("_Restore default zoom", "win.zoom-reset"),
        ],
    )],
};

pub const MENUS: [&Menu; 3] = [&FILE_MENU, &EDIT_MENU, &VIEW_MENU];

pub const HEADING_ITEMS: [(&str, i32); 7] = [
    ("Paragraph", 0),
    ("Heading 1", 1),
    ("Heading 2", 2),
    ("Heading 3", 3),
    ("Heading 4", 4),
    ("Heading 5", 5),
    ("Heading 6", 6),
];

pub const LIST_BULLETED: &str = "bulleted";
pub const LIST_NUMBERED: &str = "numbered";
pub const LIST_ITEMS: [(&str, &str); 2] = [
    ("Bulleted list", LIST_BULLETED),
    ("Numbered list", LIST_NUMBERED),
];

/// "Ctrl+Shift+S" for tooltips, from a GTK accelerator string.
pub fn accel_display(accel: &str) -> String {
    let mut mods = Vec::new();
    let mut rest = accel;
    while let Some(stripped) = rest.strip_prefix('<') {
        let Some(end) = stripped.find('>') else {
            break;
        };
        mods.push(match &stripped[..end] {
            "Control" | "Primary" | "Ctrl" => "Ctrl",
            "Shift" => "Shift",
            "Alt" => "Alt",
            other => other,
        });
        rest = &stripped[end + 1..];
    }
    let key = match rest {
        "plus" => "+".to_owned(),
        "minus" => "-".to_owned(),
        "equal" => "=".to_owned(),
        "Return" => "Enter".to_owned(),
        k if k.chars().count() == 1 => k.to_uppercase(),
        k => k.to_owned(),
    };
    mods.push(&key);
    mods.join("+")
}

/// Tooltip text: "Bold (Ctrl+B)", or the label alone without a shortcut.
pub fn tooltip(label: &str, action: &str) -> String {
    match accels_for(action).first() {
        Some(a) => format!("{label} ({})", accel_display(a)),
        None => label.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{HashMap, HashSet};

    fn known_action(detailed: &str) -> bool {
        if let Some(name) = detailed.strip_prefix("win.") {
            window_command(name).is_some()
        } else if let Some(name) = detailed.strip_prefix("app.") {
            APP_ACTIONS.contains(&name)
        } else {
            false
        }
    }

    /// Parses `<Mod>...key` into (sorted modifiers, lowercased key) or None.
    fn parse_accel(accel: &str) -> Option<(Vec<String>, String)> {
        const MODS: [&str; 3] = ["Control", "Shift", "Alt"];
        let mut mods = Vec::new();
        let mut rest = accel;
        while let Some(stripped) = rest.strip_prefix('<') {
            let end = stripped.find('>')?;
            let m = &stripped[..end];
            if !MODS.contains(&m) {
                return None;
            }
            mods.push(m.to_owned());
            rest = &stripped[end + 1..];
        }
        let key_ok = matches!(
            rest,
            "plus"
                | "minus"
                | "equal"
                | "Tab"
                | "ISO_Left_Tab"
                | "KP_Tab"
                | "Return"
                | "KP_Enter"
                | "KP_Add"
                | "KP_Subtract"
                | "KP_0"
        ) || (rest.len() == 1
            && rest
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()))
            || (rest.starts_with('F')
                && rest[1..].parse::<u8>().is_ok_and(|n| (1..=12).contains(&n)));
        if !key_ok {
            return None;
        }
        let n = mods.len();
        mods.sort();
        mods.dedup();
        if mods.len() != n {
            return None;
        }
        Some((mods, rest.to_ascii_lowercase()))
    }

    #[test]
    fn command_names_are_unique_and_round_trip() {
        let mut names = HashSet::new();
        let mut cmds = HashSet::new();
        for &(name, cmd) in WINDOW_COMMANDS {
            assert!(names.insert(name), "duplicate action name {name}");
            assert!(cmds.insert(cmd), "command {cmd:?} listed twice");
            assert_eq!(window_command(name), Some(cmd));
        }
        assert_eq!(window_command("nope"), None);
        assert_eq!(window_command(""), None);
    }

    #[test]
    fn every_binding_and_menu_item_names_a_real_action() {
        for b in BINDINGS {
            assert!(known_action(b.action), "binding for unknown {}", b.action);
            assert!(!b.accels.is_empty(), "{} has no accelerator", b.action);
        }
        for menu in MENUS {
            let all = menu
                .sections
                .iter()
                .flat_map(|s| s.iter())
                .chain(menu.submenus.iter().flat_map(|(_, _, s)| s.iter()));
            for it in all {
                assert!(
                    known_action(it.action),
                    "menu item for unknown {}",
                    it.action
                );
                assert!(it.label.contains('_'), "{} has no mnemonic", it.label);
            }
        }
        for (_, level) in HEADING_ITEMS {
            assert!((0..=6).contains(&level));
        }
    }

    #[test]
    fn accelerators_parse_and_never_collide() {
        let mut owner: HashMap<(Vec<String>, String), &str> = HashMap::new();
        let mut actions = HashSet::new();
        for b in BINDINGS {
            assert!(actions.insert(b.action), "{} bound twice", b.action);
            for a in b.accels {
                let key = parse_accel(a).unwrap_or_else(|| panic!("bad accelerator {a:?}"));
                if let Some(prev) = owner.insert(key, b.action) {
                    panic!("{a:?} is bound to both {prev} and {}", b.action);
                }
            }
        }
    }

    /// The working list from the design doc's Open Question 2, plus the
    /// LMTE additions. Each entry: action, its primary accelerator.
    #[test]
    fn open_question_2_shortcut_list_is_complete() {
        let expected: &[(&str, &str)] = &[
            ("win.new-tab", "<Control>n"),
            ("app.new-window", "<Control><Shift>n"),
            ("win.open", "<Control>o"),
            ("win.save", "<Control>s"),
            ("win.save-as", "<Control><Shift>s"),
            ("win.save-all", "<Control><Alt>s"),
            ("win.close-tab", "<Control>w"),
            ("win.close-window", "<Control><Shift>w"),
            ("app.quit", "<Control>q"),
            ("win.undo", "<Control>z"),
            ("win.redo", "<Control>y"),
            ("win.cut", "<Control>x"),
            ("win.copy", "<Control>c"),
            ("win.paste", "<Control>v"),
            ("win.find", "<Control>f"),
            ("win.replace", "<Control>h"),
            ("win.goto-line", "<Control>g"),
            ("win.select-all", "<Control>a"),
            ("win.time-date", "F5"),
            ("win.zoom-in", "<Control>plus"),
            ("win.zoom-out", "<Control>minus"),
            ("win.zoom-reset", "<Control>0"),
            ("win.bold", "<Control>b"),
            ("win.italic", "<Control>i"),
            ("win.link", "<Control>k"),
            ("win.activate-at-caret", "<Control>Return"),
            ("win.next-region", "F6"),
            ("win.previous-region", "<Shift>F6"),
            ("win.next-tab", "<Control>Tab"),
            ("win.previous-tab", "<Control><Shift>Tab"),
        ];
        for &(action, accel) in expected {
            assert_eq!(
                accels_for(action).first().copied(),
                Some(accel),
                "{action} should be on {accel}"
            );
        }
        // Keys a GtkTextView handles itself must win from the capture phase.
        for action in [
            "win.next-tab",
            "win.previous-tab",
            "win.activate-at-caret",
            "win.next-region",
            "win.previous-region",
        ] {
            let b = BINDINGS.iter().find(|b| b.action == action).unwrap();
            assert_eq!(b.install, Install::Capture, "{action}");
        }
    }

    #[test]
    fn menus_cover_the_notepad_items() {
        let in_menu = |action: &str| {
            MENUS.iter().any(|m| {
                m.sections
                    .iter()
                    .flat_map(|s| s.iter())
                    .chain(m.submenus.iter().flat_map(|(_, _, s)| s.iter()))
                    .any(|i| i.action == action)
            })
        };
        for action in [
            "win.new-tab",
            "app.new-window",
            "win.open",
            "win.save",
            "win.save-as",
            "win.save-all",
            "win.close-tab",
            "win.close-window",
            "app.quit",
            "win.undo",
            "win.redo",
            "win.cut",
            "win.copy",
            "win.paste",
            "win.find",
            "win.replace",
            "win.goto-line",
            "win.select-all",
            "win.time-date",
            "win.zoom-in",
            "win.zoom-out",
            "win.zoom-reset",
            "app.status-bar",
            "app.word-wrap",
            "app.formatted",
        ] {
            assert!(in_menu(action), "{action} is missing from the menus");
        }
    }

    /// Every capture-phase shortcut is listed in a menu, and its key is shown
    /// there (README and menus are the only places these keys appear).
    #[test]
    fn capture_shortcuts_are_shown_in_the_menus() {
        let menu_actions: Vec<&str> = MENUS
            .iter()
            .flat_map(|m| {
                m.sections
                    .iter()
                    .flat_map(|s| s.iter())
                    .chain(m.submenus.iter().flat_map(|(_, _, s)| s.iter()))
            })
            .map(|i| i.action)
            .collect();
        for b in BINDINGS.iter().filter(|b| b.install == Install::Capture) {
            assert!(
                menu_actions.contains(&b.action),
                "{} is in no menu",
                b.action
            );
            assert_eq!(menu_accel_hint(b.action), b.accels.first().copied());
        }
        assert_eq!(menu_accel_hint("win.next-region"), Some("F6"));
        assert_eq!(menu_accel_hint("win.previous-region"), Some("<Shift>F6"));
        assert_eq!(menu_accel_hint("win.next-tab"), Some("<Control>Tab"));
        assert_eq!(
            menu_accel_hint("win.activate-at-caret"),
            Some("<Control>Return")
        );
        // GtkApplication accelerators are shown by GTK itself.
        assert_eq!(menu_accel_hint("win.save"), None);
        assert_eq!(menu_accel_hint("nope"), None);
        // The hint is a valid GTK accelerator (needs a display).
        gtk4::test_synced(|| {
            for b in BINDINGS.iter().filter(|b| b.install == Install::Capture) {
                let hint = menu_accel_hint(b.action).unwrap();
                assert!(gtk4::accelerator_parse(hint).is_some(), "{hint}");
            }
        });
    }

    #[test]
    fn mnemonics_are_unique_within_each_menu() {
        for menu in MENUS {
            let mut seen = HashSet::new();
            let items = menu
                .sections
                .iter()
                .flat_map(|s| s.iter().map(|i| i.label))
                .chain(menu.submenus.iter().map(|(_, l, _)| *l));
            for label in items {
                let key = label
                    .split_once('_')
                    .and_then(|(_, rest)| rest.chars().next())
                    .unwrap()
                    .to_ascii_lowercase();
                assert!(seen.insert(key), "{label}: _{key} twice in {}", menu.label);
            }
        }
    }

    #[test]
    fn formatting_commands() {
        let formatting: Vec<Cmd> = WINDOW_COMMANDS
            .iter()
            .map(|&(_, c)| c)
            .filter(|c| c.is_formatting())
            .collect();
        assert_eq!(formatting.len(), 8);
        assert_eq!(Cmd::Heading.param(), Param::Int32);
        assert_eq!(Cmd::List.param(), Param::Str);
        assert_eq!(Cmd::Bold.param(), Param::None);
    }

    #[test]
    fn accelerator_display() {
        assert_eq!(accel_display("<Control>b"), "Ctrl+B");
        assert_eq!(accel_display("<Control><Shift>s"), "Ctrl+Shift+S");
        assert_eq!(accel_display("<Control><Alt>s"), "Ctrl+Alt+S");
        assert_eq!(accel_display("<Control>plus"), "Ctrl++");
        assert_eq!(accel_display("<Control>Return"), "Ctrl+Enter");
        assert_eq!(accel_display("F5"), "F5");
        assert_eq!(accel_display("<Shift>F6"), "Shift+F6");
        assert_eq!(tooltip("Bold", "win.bold"), "Bold (Ctrl+B)");
        assert_eq!(tooltip("Insert link", "win.link"), "Insert link (Ctrl+K)");
        assert_eq!(
            tooltip("Strikethrough", "win.strikethrough"),
            "Strikethrough"
        );
    }
}
