use crate::actions::Action;
use crate::state::Mode;

use std::collections::{HashMap, HashSet};
use std::str::FromStr;

/// Dynamic keybind definition with keybind chaining
///
/// Format:
/// ACTION_ID MODE Modifier-Key Key ...
///
/// Case agnostic
///
/// MODE - ALL, NOR, INS
///
/// Modifier - C (Control), M (Alt), S (Shift)
pub struct Keybind {
    pub action: Action,
    pub mode: HashSet<Mode>,
    pub sequence: String,
    pub definition: String,
    /// Display name for RSL-registered keybinds (the bound function's name).
    /// None for native keybinds and anonymous RSL functions.
    pub label: Option<String>,
}

impl Keybind {
    pub fn from_definition(definition: &str) -> Self {
        let parsed_definition = definition.to_lowercase();
        let (action_id, parsed_definition) = parsed_definition.split_once(" ").unwrap();
        let (mode, sequence) = parsed_definition.split_once(" ").unwrap();

        let action = Action::from_str(action_id).expect(action_id);

        let mode = match mode {
            "all" => HashSet::from([Mode::Normal, Mode::Insert]),
            "nor" => HashSet::from([Mode::Normal]),
            "ins" => HashSet::from([Mode::Insert]),
            _ => HashSet::from([Mode::Normal, Mode::Insert]),
        };

        Self {
            action,
            mode,
            sequence: sequence.to_string(),
            definition: definition.to_string(),
            label: None,
        }
    }

    pub fn from_definition_with_action(
        definition: &str,
        action: Action,
        label: Option<String>,
    ) -> Self {
        let parsed_definition = definition.to_lowercase();
        let (mode, sequence) = parsed_definition.split_once(" ").unwrap();

        let mode = match mode {
            "all" => HashSet::from([Mode::Normal, Mode::Insert]),
            "nor" => HashSet::from([Mode::Normal]),
            "ins" => HashSet::from([Mode::Insert]),
            _ => HashSet::from([Mode::Normal, Mode::Insert]),
        };

        Self {
            action,
            mode,
            sequence: sequence.to_string(),
            definition: definition.to_string(),
            label,
        }
    }
}

pub struct KeybindHandler {
    pub running_sequence: String,
    pub global_keybinds: Vec<Keybind>,
    pub editing_keybinds: Vec<Keybind>,
    pub buffer_keybinds: HashMap<u32, Vec<Keybind>>,
}

impl KeybindHandler {
    pub fn new(global_keybinds: Vec<&str>, editing_keybinds: Vec<&str>) -> Self {
        Self {
            running_sequence: "".to_string(),
            global_keybinds: global_keybinds
                .iter()
                .map(|definition| Keybind::from_definition(definition))
                .collect(),
            editing_keybinds: editing_keybinds
                .iter()
                .map(|definition| Keybind::from_definition(definition))
                .collect(),
            buffer_keybinds: HashMap::new(),
        }
    }

    pub fn register_global_keybind(
        &mut self,
        definition: &str,
        function_id: &str,
        display_name: &str,
    ) {
        let label = if display_name.is_empty() {
            None
        } else {
            Some(display_name.to_string())
        };
        self.global_keybinds
            .push(Keybind::from_definition_with_action(
                definition,
                Action::RunSource(format!("runFunctionById(\"{}\")", function_id)),
                label,
            ));
    }

    pub fn register_buffer_keybind(
        &mut self,
        buffer_id: u32,
        definition: &str,
        function_id: &str,
        display_name: &str,
    ) {
        let label = if display_name.is_empty() {
            None
        } else {
            Some(display_name.to_string())
        };
        self.buffer_keybinds.entry(buffer_id).or_default().push(
            Keybind::from_definition_with_action(
                definition,
                Action::RunSource(format!("runFunctionById(\"{}\")", function_id)),
                label,
            ),
        );
    }

    pub fn handle_input(
        &mut self,
        active_buffer_id: Option<u32>,
        is_special_buffer: Option<bool>,
        mode: Mode,
        key: String,
        modifiers: HashSet<String>,
    ) -> Option<Action> {
        let mut input = key.clone().to_lowercase();
        if !modifiers.is_empty() {
            if !(modifiers.contains("s")
                && "<>?:\"{}|~!@#$%^&*()_+".chars().any(|c| key.contains(c)))
            {
                input.insert(0, '-');
            }
            if modifiers.contains("c") {
                input.insert(0, 'c');
            }
            if modifiers.contains("m") {
                input.insert(0, 'm');
            }
            if modifiers.contains("s") && !"<>?:\"{}|~!@#$%^&*()_+".chars().any(|c| key.contains(c))
            {
                input.insert(0, 's');
            }
        }
        if !self.running_sequence.is_empty() {
            self.running_sequence.push(' ')
        };
        self.running_sequence.push_str(&input);

        if let Some(buffer_id) = active_buffer_id {
            if is_special_buffer.unwrap_or(false) {
                if let Some(buffer_keybinds) = self.buffer_keybinds.get(&buffer_id) {
                    if let Some(keybind) = buffer_keybinds.iter().find(|keybind| {
                        keybind.mode.contains(&mode) && keybind.sequence == self.running_sequence
                    }) {
                        self.running_sequence = "".to_string();
                        return Some(keybind.action.clone());
                    } else if buffer_keybinds.iter().any(|keybind| {
                        keybind.mode.contains(&mode)
                            && keybind
                                .sequence
                                .starts_with(&(self.running_sequence.clone() + " "))
                    }) {
                        return None;
                    }
                }
                if matches!(mode, Mode::Insert) && key.is_ascii() && key.len() == 1 {
                    self.running_sequence = "".to_string();
                    return Some(Action::InsertBufferInput(key));
                }
            } else if let Some(keybind) = self.editing_keybinds.iter().find(|keybind| {
                keybind.mode.contains(&mode) && keybind.sequence == self.running_sequence
            }) {
                self.running_sequence = "".to_string();
                return Some(keybind.action.clone());
            } else if self.editing_keybinds.iter().any(|keybind| {
                keybind.mode.contains(&mode)
                    && keybind
                        .sequence
                        .starts_with(&(self.running_sequence.clone() + " "))
            }) {
                return None;
            } else if matches!(mode, Mode::Insert) && key.is_ascii() && key.len() == 1 {
                self.running_sequence = "".to_string();
                return Some(Action::InsertTextAtCursorAndTriggerCompletion(key));
            }
        }

        if let Some(keybind) = self.global_keybinds.iter().find(|keybind| {
            keybind.mode.contains(&mode) && keybind.sequence == self.running_sequence
        }) {
            self.running_sequence = "".to_string();
            return Some(keybind.action.clone());
        } else if self.global_keybinds.iter().any(|keybind| {
            keybind.mode.contains(&mode)
                && keybind
                    .sequence
                    .starts_with(&(self.running_sequence.clone() + " "))
        }) {
            return None;
        }

        self.running_sequence = "".to_string();
        None
    }
}

impl Default for KeybindHandler {
    fn default() -> Self {
        Self::new(
            vec![
                "quit nor space q",
                "enter-insert-mode nor i",
                "quit-insert-mode all escape",
                "increase-font-size nor +",
                "decrease-font-size nor -",
                "scroll-up nor c-up",
                "scroll-down nor c-down",
                "workspace-diagnostics nor space d",
                "cycle-previous-buffer nor ,",
                "cycle-next-buffer nor .",
                "search-workspace nor space /",
                "open-command-dispatcher nor :",
                "keybind-help nor ?",
                "run-current-buffer nor space r",
            ],
            vec![
                "insert-new-line-at-cursor ins enter",
                "move-cursor-down all down",
                "extend-cursor-down all s-down",
                "move-cursor-up all up",
                "extend-cursor-up all s-up",
                "move-cursor-left all left",
                "extend-cursor-left all s-left",
                "move-cursor-right all right",
                "extend-cursor-right all s-right",
                "move-cursor-line-start all home",
                "extend-cursor-line-start all s-home",
                "move-cursor-line-end all end",
                "extend-cursor-line-end all s-end",
                "delete-previous-character ins backspace",
                "delete-next-character ins delete",
                "insert-space ins space",
                "add-tab ins tab",
                "move-cursor-down nor j",
                "extend-cursor-down nor s-j",
                "move-cursor-up nor k",
                "extend-cursor-up nor s-k",
                "move-cursor-left nor h",
                "extend-cursor-left nor s-h",
                "move-cursor-right nor l",
                "extend-cursor-right nor s-l",
                "add-new-line-below-and-enter-insert-mode nor o",
                "delete-selection nor d",
                "delete-selection-and-enter-insert-mode nor c",
                "select-and-extend-current-line nor x",
                "select-buffer nor g a",
                "select-till-end-of-word nor w",
                "extend-select-till-end-of-word nor s-w",
                "go-to-buffer-start nor g g",
                "go-to-buffer-end nor g e",
                "format-current-buffer nor s",
                "save-current-buffer nor s-s",
                "undo nor u",
                "redo nor s-u",
                "add-indent nor >",
                "remove-indent nor <",
                "toggle-comment nor c-c",
                "unselect nor ;",
                "lsp-hover nor z",
                "lsp-completion nor s-z",
                "go-to-definition nor g d",
                "go-to-references nor g r",
                "copy-to-register nor y",
                "copy-to-clipboard nor s-y",
                "paste-from-register nor p",
                "paste-from-clipboard nor s-p",
                "set-search-query-from-selection-or-prompt nor /",
                "find-next-with-query nor n",
                "insert-transcription nor t i",
                "stop-transcription nor t s",
                "tts-buffer nor t t",
                "add-test-virtual-spans nor space v",
                "add-test-multiline-virtual-span nor space m",
                "clear-virtual-spans nor space s-v",
            ],
        )
    }
}
