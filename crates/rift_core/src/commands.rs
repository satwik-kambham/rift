//! User-facing command registry.
//!
//! Derives a unified listing of commands and their keybinds from the
//! keybind handler. Consumed by the keybind help (`?`), the command
//! palette (`:`), and the startup dashboard, so all three stay in sync
//! with the actual keybindings automatically.

use std::collections::{BTreeMap, HashMap};

use strum::{EnumMessage, IntoEnumIterator};

use crate::actions::Action;
use crate::keybinds::Keybind;
use crate::state::EditorState;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum CommandSection {
    Global,
    Editing,
    Buffer,
}

impl CommandSection {
    pub fn title(&self) -> &'static str {
        match self {
            CommandSection::Global => "Global",
            CommandSection::Editing => "Editing",
            CommandSection::Buffer => "Buffer-local",
        }
    }
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct CommandEntry {
    pub section: CommandSection,
    /// Human-readable key sequence, e.g. "Space Shift-F" or "g g".
    pub keys: String,
    /// Human-readable command name.
    pub label: String,
    /// Kebab-case action id, usable with `runAction`.
    pub action_id: String,
    /// Set for keybinds registered from RSL; the function to call directly.
    pub rsl_function_id: Option<String>,
    /// Raw RSL function name for RSL-registered keybinds (None for anonymous
    /// functions). Useful for matching commands by their script-level name.
    pub rsl_function_name: Option<String>,
    /// Display name of the buffer this keybind belongs to (buffer-local only).
    pub buffer_name: Option<String>,
    /// Whether this entry should be listed in the command palette.
    pub in_palette: bool,
}

/// Extracts the function id from an RSL-registered keybind action source,
/// which is wrapped as `runFunctionById("<id>")`.
fn extract_function_id(source: &str) -> Option<String> {
    source
        .strip_prefix("runFunctionById(\"")
        .and_then(|rest| rest.strip_suffix("\")"))
        .map(|id| id.to_string())
}

/// Converts a kebab-case action id into a readable label,
/// e.g. "save-current-buffer" -> "Save current buffer".
pub fn humanize_action_id(action_id: &str) -> String {
    let spaced = action_id.replace('-', " ");
    let mut chars = spaced.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => spaced,
    }
}

/// Converts an RSL function name into a readable label,
/// e.g. "createFuzzyFileFinder" -> "Fuzzy File Finder".
pub fn prettify_function_name(name: &str) -> String {
    let stripped = name.strip_prefix("create").unwrap_or(name);
    let stripped = if stripped.is_empty() { name } else { stripped };
    let chars: Vec<char> = stripped.chars().collect();
    let mut words: Vec<String> = Vec::new();
    let mut current = String::new();
    for (i, c) in chars.iter().enumerate() {
        if c.is_uppercase() && i > 0 {
            let prev = chars[i - 1];
            let next_is_lower = chars
                .get(i + 1)
                .map(|next| next.is_lowercase())
                .unwrap_or(false);
            if prev.is_lowercase() || (prev.is_uppercase() && next_is_lower) {
                words.push(std::mem::take(&mut current));
            }
        }
        current.push(*c);
    }
    if !current.is_empty() {
        words.push(current);
    }
    let joined = words.join(" ");
    let mut chars = joined.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => joined,
    }
}

/// Converts a raw keybind sequence into a readable form,
/// e.g. "space s-f" -> "Space Shift-F", "c-c" -> "Ctrl-C", "g g" -> "g g".
pub fn humanize_sequence(sequence: &str) -> String {
    sequence
        .split(' ')
        .map(humanize_token)
        .collect::<Vec<_>>()
        .join(" ")
}

fn humanize_token(token: &str) -> String {
    let mut rest = token;
    let mut modifiers: Vec<&str> = Vec::new();
    loop {
        if let Some(stripped) = rest.strip_prefix("c-") {
            modifiers.push("Ctrl");
            rest = stripped;
        } else if let Some(stripped) = rest.strip_prefix("m-") {
            modifiers.push("Alt");
            rest = stripped;
        } else if let Some(stripped) = rest.strip_prefix("s-") {
            modifiers.push("Shift");
            rest = stripped;
        } else {
            break;
        }
    }

    let base = match rest {
        "space" => "Space".to_string(),
        "escape" => "Esc".to_string(),
        "enter" => "Enter".to_string(),
        "backspace" => "Backspace".to_string(),
        "tab" => "Tab".to_string(),
        "delete" => "Del".to_string(),
        "home" => "Home".to_string(),
        "end" => "End".to_string(),
        "up" => "Up".to_string(),
        "down" => "Down".to_string(),
        "left" => "Left".to_string(),
        "right" => "Right".to_string(),
        "pageup" => "PageUp".to_string(),
        "pagedown" => "PageDown".to_string(),
        other => {
            let is_function_key = other.len() > 1
                && other.starts_with('f')
                && other[1..].chars().all(|c| c.is_ascii_digit());
            if (other.chars().count() == 1 && !modifiers.is_empty()) || is_function_key {
                other.to_uppercase()
            } else {
                other.to_string()
            }
        }
    };

    if modifiers.is_empty() {
        base
    } else {
        format!("{}-{}", modifiers.join("-"), base)
    }
}

fn entry_from_keybind(
    keybind: &Keybind,
    section: CommandSection,
    buffer_name: Option<String>,
) -> CommandEntry {
    let action_id = keybind.action.to_string();
    let mut rsl_function_id = None;
    let mut rsl_function_name = None;
    let (label, described) = match &keybind.action {
        Action::RunSource(source) => {
            rsl_function_id = extract_function_id(source);
            rsl_function_name = keybind.label.clone();
            let label = match &rsl_function_name {
                Some(name) => prettify_function_name(name),
                // Anonymous RSL functions have no name to display.
                None => "RSL command".to_string(),
            };
            (label, true)
        }
        action => match action.get_message() {
            Some(message) => (message.to_string(), true),
            None => (humanize_action_id(&action_id), false),
        },
    };

    // Buffer-local keybinds only work inside their own buffer, so they are
    // listed in the keybind help but excluded from the command palette.
    let in_palette = section != CommandSection::Buffer && described;

    CommandEntry {
        section,
        keys: humanize_sequence(&keybind.sequence),
        label,
        action_id,
        rsl_function_id,
        rsl_function_name,
        buffer_name,
        in_palette,
    }
}

/// Builds the full command listing from the current editor state.
pub fn command_entries(state: &EditorState) -> Vec<CommandEntry> {
    let buffer_names: HashMap<u32, String> = state
        .buffers
        .iter()
        .map(|(id, buffer)| {
            (
                *id,
                buffer
                    .display_name
                    .clone()
                    .unwrap_or_else(|| id.to_string()),
            )
        })
        .collect();
    command_entries_from_handler(&state.keybind_handler, &buffer_names)
}

/// Builds the full command listing from a keybind handler and a map of
/// buffer id to display name.
pub fn command_entries_from_handler(
    handler: &crate::keybinds::KeybindHandler,
    buffer_names: &HashMap<u32, String>,
) -> Vec<CommandEntry> {
    let mut entries = Vec::new();

    for keybind in &handler.global_keybinds {
        entries.push(entry_from_keybind(keybind, CommandSection::Global, None));
    }
    for keybind in &handler.editing_keybinds {
        entries.push(entry_from_keybind(keybind, CommandSection::Editing, None));
    }

    let mut buffer_ids: Vec<u32> = handler.buffer_keybinds.keys().copied().collect();
    buffer_ids.sort_unstable();
    for buffer_id in buffer_ids {
        let buffer_name = buffer_names
            .get(&buffer_id)
            .cloned()
            .unwrap_or_else(|| buffer_id.to_string());
        if let Some(keybinds) = handler.buffer_keybinds.get(&buffer_id) {
            for keybind in keybinds {
                entries.push(entry_from_keybind(
                    keybind,
                    CommandSection::Buffer,
                    Some(buffer_name.clone()),
                ));
            }
        }
    }

    entries
}

/// Builds the command palette listing: all palette-visible keybound commands
/// (deduplicated, with merged key sequences) plus described actions that
/// have no keybind.
pub fn palette_entries(state: &EditorState) -> Vec<CommandEntry> {
    palette_entries_from(command_entries(state))
}

/// Builds the command palette listing from a full command listing.
pub fn palette_entries_from(entries: Vec<CommandEntry>) -> Vec<CommandEntry> {
    let mut palette: Vec<CommandEntry> = Vec::new();

    for entry in entries.into_iter().filter(|e| e.in_palette) {
        if let Some(existing) = palette.iter_mut().find(|existing| {
            existing.action_id == entry.action_id
                && existing.rsl_function_id == entry.rsl_function_id
        }) {
            if !existing.keys.is_empty() && !entry.keys.is_empty() {
                existing.keys = format!("{}, {}", existing.keys, entry.keys);
            }
        } else {
            palette.push(entry);
        }
    }

    for action in Action::iter() {
        let Some(message) = action.get_message() else {
            continue;
        };
        let action_id = action.to_string();
        if palette.iter().any(|entry| entry.action_id == action_id) {
            continue;
        }
        palette.push(CommandEntry {
            section: CommandSection::Global,
            keys: String::new(),
            label: message.to_string(),
            action_id,
            rsl_function_id: None,
            rsl_function_name: None,
            buffer_name: None,
            in_palette: true,
        });
    }

    palette
}

fn format_section(out: &mut String, title: &str, items: &[&CommandEntry]) {
    if items.is_empty() {
        return;
    }
    out.push_str(title);
    out.push('\n');
    let width = items
        .iter()
        .map(|entry| entry.keys.chars().count())
        .max()
        .unwrap_or(0)
        .min(24);
    for entry in items {
        out.push_str(&format!(
            "  {:width$}  {}\n",
            entry.keys,
            entry.label,
            width = width
        ));
    }
    out.push('\n');
}

/// Renders the full keybind help text, grouped by section.
pub fn format_help(entries: &[CommandEntry]) -> String {
    let mut out = String::new();

    for section in [CommandSection::Global, CommandSection::Editing] {
        let items: Vec<&CommandEntry> = entries
            .iter()
            .filter(|entry| entry.section == section)
            .collect();
        format_section(&mut out, section.title(), &items);
    }

    let mut by_buffer: BTreeMap<&str, Vec<&CommandEntry>> = BTreeMap::new();
    for entry in entries
        .iter()
        .filter(|entry| entry.section == CommandSection::Buffer)
    {
        by_buffer
            .entry(entry.buffer_name.as_deref().unwrap_or("unknown"))
            .or_default()
            .push(entry);
    }
    for (buffer_name, items) in &by_buffer {
        format_section(&mut out, &format!("Buffer-local: {}", buffer_name), items);
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keybinds::KeybindHandler;

    #[test]
    fn humanizes_key_sequences() {
        assert_eq!(humanize_sequence("space q"), "Space q");
        assert_eq!(humanize_sequence("space s-f"), "Space Shift-F");
        assert_eq!(humanize_sequence("c-c"), "Ctrl-C");
        assert_eq!(humanize_sequence("s-s"), "Shift-S");
        assert_eq!(humanize_sequence("c-up"), "Ctrl-Up");
        assert_eq!(humanize_sequence("s-down"), "Shift-Down");
        assert_eq!(humanize_sequence("g g"), "g g");
        assert_eq!(humanize_sequence("escape"), "Esc");
        assert_eq!(humanize_sequence("?"), "?");
        assert_eq!(humanize_sequence("+"), "+");
        assert_eq!(humanize_sequence("s-home"), "Shift-Home");
        assert_eq!(humanize_sequence("pageup"), "PageUp");
    }

    #[test]
    fn humanizes_action_ids() {
        assert_eq!(
            humanize_action_id("save-current-buffer"),
            "Save current buffer"
        );
        assert_eq!(humanize_action_id("move-cursor-down"), "Move cursor down");
        assert_eq!(humanize_action_id("quit"), "Quit");
    }

    #[test]
    fn prettifies_function_names() {
        assert_eq!(
            prettify_function_name("createFuzzyFileFinder"),
            "Fuzzy File Finder"
        );
        assert_eq!(
            prettify_function_name("createFileExplorer"),
            "File Explorer"
        );
        assert_eq!(
            prettify_function_name("createSwitchBuffer"),
            "Switch Buffer"
        );
        assert_eq!(prettify_function_name("createLLMChat"), "LLM Chat");
        assert_eq!(
            prettify_function_name("commandDispatcherNext"),
            "Command Dispatcher Next"
        );
    }

    #[test]
    fn maps_default_keybinds_into_entries() {
        let handler = KeybindHandler::default();
        let entries = command_entries_from_handler(&handler, &HashMap::new());

        let quit = entries
            .iter()
            .find(|entry| entry.action_id == "quit")
            .expect("quit entry");
        assert_eq!(quit.section, CommandSection::Global);
        assert_eq!(quit.keys, "Space q");
        assert_eq!(quit.label, "Quit Rift");
        assert!(quit.in_palette);

        let save = entries
            .iter()
            .find(|entry| entry.action_id == "save-current-buffer")
            .expect("save entry");
        assert_eq!(save.section, CommandSection::Editing);
        assert_eq!(save.keys, "Shift-S");
        assert_eq!(save.label, "Save current buffer");
        assert!(save.in_palette);

        // Movement actions have no description: listed in help via the
        // humanized action id, but excluded from the palette.
        let movement = entries
            .iter()
            .find(|entry| entry.action_id == "move-cursor-down")
            .expect("movement entry");
        assert_eq!(movement.label, "Move cursor down");
        assert!(!movement.in_palette);

        // Every default keybind is represented.
        let keybind_count = handler.global_keybinds.len() + handler.editing_keybinds.len();
        assert_eq!(entries.len(), keybind_count);
    }

    #[test]
    fn maps_rsl_registered_keybinds() {
        let mut handler = KeybindHandler::default();
        // Function ids are UUIDs at runtime; the display name is resolved
        // from the RSL environment at registration time.
        handler.register_global_keybind("nor space f", "uuid-fuzzy", "createFuzzyFileFinder");
        handler.register_buffer_keybind(7, "ins escape", "uuid-close", "infoModalClose");
        handler.register_buffer_keybind(7, "ins space", "uuid-anon", "");

        let mut buffer_names = HashMap::new();
        buffer_names.insert(7, "Info".to_string());

        let entries = command_entries_from_handler(&handler, &buffer_names);

        let global = entries
            .iter()
            .find(|entry| entry.rsl_function_id.as_deref() == Some("uuid-fuzzy"))
            .expect("rsl global entry");
        assert_eq!(global.section, CommandSection::Global);
        assert_eq!(global.keys, "Space f");
        assert_eq!(global.label, "Fuzzy File Finder");
        assert_eq!(
            global.rsl_function_name.as_deref(),
            Some("createFuzzyFileFinder")
        );
        assert!(global.in_palette);

        let buffer_local = entries
            .iter()
            .find(|entry| entry.rsl_function_id.as_deref() == Some("uuid-close"))
            .expect("rsl buffer entry");
        assert_eq!(buffer_local.section, CommandSection::Buffer);
        assert_eq!(buffer_local.buffer_name.as_deref(), Some("Info"));
        assert_eq!(buffer_local.label, "Info Modal Close");
        assert!(!buffer_local.in_palette);

        // Anonymous RSL functions have no name; fall back to a generic label.
        let anonymous = entries
            .iter()
            .find(|entry| entry.rsl_function_id.as_deref() == Some("uuid-anon"))
            .expect("anonymous rsl entry");
        assert_eq!(anonymous.label, "RSL command");
        assert_eq!(anonymous.rsl_function_name, None);
    }

    #[test]
    fn palette_excludes_internal_and_buffer_local_entries() {
        let mut handler = KeybindHandler::default();
        handler.register_buffer_keybind(7, "ins escape", "uuid-close", "infoModalClose");
        let mut buffer_names = HashMap::new();
        buffer_names.insert(7, "Info".to_string());

        let entries = command_entries_from_handler(&handler, &buffer_names);
        let palette = palette_entries_from(entries);

        let action_ids: Vec<&str> = palette
            .iter()
            .map(|entry| entry.action_id.as_str())
            .collect();

        // Described but unbound actions are included.
        assert!(action_ids.contains(&"close-current-buffer"));
        assert!(action_ids.contains(&"lsp-signature-help"));
        // Internal actions are excluded.
        assert!(!action_ids.contains(&"get-workspace-dir"));
        assert!(!action_ids.contains(&"run-source"));
        assert!(!action_ids.contains(&"set-buffer-content"));
        // Buffer-local keybinds are excluded.
        assert!(
            !palette
                .iter()
                .any(|entry| entry.section == CommandSection::Buffer)
        );
        // No duplicate commands.
        let mut deduped = action_ids.clone();
        deduped.sort_unstable();
        deduped.dedup();
        assert_eq!(deduped.len(), action_ids.len());
    }

    #[test]
    fn help_output_groups_sections() {
        let mut handler = KeybindHandler::default();
        handler.register_buffer_keybind(7, "ins escape", "uuid-close", "infoModalClose");
        let mut buffer_names = HashMap::new();
        buffer_names.insert(7, "Info".to_string());

        let entries = command_entries_from_handler(&handler, &buffer_names);
        let help = format_help(&entries);

        assert!(help.contains("Global\n"));
        assert!(help.contains("Editing\n"));
        assert!(help.contains("Buffer-local: Info\n"));
        assert!(help.contains("Space q"));
        assert!(help.contains("Quit Rift"));
        assert!(help.contains("Shift-S"));
        assert!(help.contains("Save current buffer"));
    }
}
