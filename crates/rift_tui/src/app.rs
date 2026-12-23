use std::collections::HashSet;

use futures::StreamExt;
use ratatui::{
    DefaultTerminal,
    crossterm::event::{EventStream, KeyCode, KeyEventKind, KeyModifiers},
    layout::{Constraint, Direction, Layout, Rect},
    style::{Modifier, Style},
    text, widgets,
};
use tokio::task::LocalSet;

use rift_core::{
    actions::{Action, perform_action},
    audio::{AudioRequest, AudioRequestKind, AudioResponse},
    buffer::instance::{HighlightType, TextAttributes},
    io::file_io::handle_file_event,
    lsp::{handle_lsp_message, types::DiagnosticSeverity},
    rendering::update_visible_lines,
    state::{CompletionMenu, EditorState, Mode},
};

use crate::util::color_from_rgb;

pub(crate) struct App {
    pub state: EditorState,
    audio: Option<rift_audio::RiftAudio>,
    capture_handle: Option<rift_audio::CaptureHandle>,
}

impl App {
    pub(crate) fn new(rt_handle: tokio::runtime::Handle) -> Self {
        let mut state = EditorState::new(rt_handle);
        state.post_initialization();

        let audio = if state.preferences.no_audio {
            None
        } else {
            let mut audio = rift_audio::RiftAudio::new();
            if let Err(err) = audio.open_output_stream() {
                tracing::warn!(%err, "Failed to initialize TTS output stream");
            }
            Some(audio)
        };

        Self {
            state,
            audio,
            capture_handle: None,
        }
    }

    fn perform_action(&mut self, action: Action) -> String {
        perform_action(action, &mut self.state).unwrap_or_default()
    }

    pub(crate) fn run(
        &mut self,
        rt: &tokio::runtime::Runtime,
        mut terminal: DefaultTerminal,
    ) -> anyhow::Result<()> {
        let local = LocalSet::new();
        local.block_on(rt, async {
            let mut event_stream = EventStream::new();

            loop {
                if self.state.quit {
                    break;
                }

                // Render if needed
                if self.state.update_view {
                    self.render(&mut terminal);
                }

                tokio::select! {
                    Some(req) = self.state.event_reciever.recv() => {
                        let result = self.perform_action(req.action);
                        if req.response_tx.send(result).is_err() {
                        tracing::warn!("RPC response receiver dropped");
                    }
                        self.state.update_view = true;
                    }
                    Some(async_result) = self.state.async_handle.receiver.recv() => {
                        (async_result.callback)(async_result.result, &mut self.state);
                        self.state.update_view = true;
                    }
                    Some(file_event) = self.state.file_event_receiver.recv() => {
                        handle_file_event(file_event, &mut self.state);
                        self.state.update_view = true;
                    }
                    Some(lsp_msg) = self.state.lsp_message_receiver.recv() => {
                        handle_lsp_message(lsp_msg, &mut self.state);
                        self.state.update_view = true;
                    }
                    Some(req) = self.state.audio_request_receiver.recv() => {
                        self.handle_audio_request(req);
                    }
                    Some(Ok(event)) = event_stream.next() => {
                        self.handle_crossterm_event(event);
                    }
                }
            }
        });

        Ok(())
    }

    fn handle_audio_request(&mut self, req: AudioRequest) {
        let AudioRequest { kind, response_tx } = req;
        let response = match kind {
            AudioRequestKind::StartCapture { device_id } => self.start_capture(device_id),
            AudioRequestKind::StopCapture => self.stop_capture(),
            AudioRequestKind::PlayAudio { bytes } => self.play_audio(bytes),
        };
        if response_tx.send(response).is_err() {
            tracing::warn!("Audio response receiver dropped");
        }
    }

    fn start_capture(&mut self, device_id: Option<String>) -> AudioResponse {
        let Some(audio) = self.audio.as_ref() else {
            return AudioResponse::Error("audio disabled".to_string());
        };
        if self.capture_handle.is_some() {
            return AudioResponse::Error("capture already in progress".to_string());
        }
        match audio.start_capture(device_id) {
            Ok(handle) => {
                self.capture_handle = Some(handle);
                AudioResponse::CaptureStarted
            }
            Err(err) => AudioResponse::Error(err.to_string()),
        }
    }

    fn stop_capture(&mut self) -> AudioResponse {
        let Some(mut handle) = self.capture_handle.take() else {
            return AudioResponse::Error("no capture in progress".to_string());
        };
        match handle.stop() {
            Ok(bytes) => AudioResponse::Captured(bytes),
            Err(err) => AudioResponse::Error(err.to_string()),
        }
    }

    fn play_audio(&mut self, bytes: Vec<u8>) -> AudioResponse {
        let Some(audio) = self.audio.as_ref() else {
            return AudioResponse::Error("audio disabled".to_string());
        };
        match audio.play_audio(bytes) {
            Ok(()) => AudioResponse::Played,
            Err(err) => AudioResponse::Error(err.to_string()),
        }
    }

    fn handle_crossterm_event(&mut self, event: crossterm::event::Event) {
        if let crossterm::event::Event::Key(key) = event {
            self.state.update_view = true;
            if key.kind == KeyEventKind::Press {
                if !(self.state.completion_menu.active
                    && (key.code == KeyCode::Tab || key.code == KeyCode::Enter))
                {
                    let keybind = match key.code {
                        KeyCode::Backspace => "Backspace",
                        KeyCode::Enter => "Enter",
                        KeyCode::Left => "Left",
                        KeyCode::Right => "Right",
                        KeyCode::Up => "Up",
                        KeyCode::Down => "Down",
                        KeyCode::Home => "Home",
                        KeyCode::End => "End",
                        KeyCode::PageUp => "PageUp",
                        KeyCode::PageDown => "PageDown",
                        KeyCode::Tab => "Tab",
                        KeyCode::Delete => "Delete",
                        KeyCode::Insert => "Insert",
                        KeyCode::F(n) => match n {
                            1 => "F1",
                            2 => "F2",
                            3 => "F3",
                            4 => "F4",
                            5 => "F5",
                            6 => "F6",
                            7 => "F7",
                            8 => "F8",
                            9 => "F9",
                            10 => "F10",
                            11 => "F11",
                            12 => "F12",
                            _ => "",
                        },
                        KeyCode::Char(c) => {
                            if c == ' ' {
                                "Space"
                            } else if c.is_ascii() {
                                &c.to_string()
                            } else {
                                ""
                            }
                        }
                        KeyCode::Esc => "Escape",
                        _ => "",
                    };
                    let mut modifiers_set = HashSet::new();
                    if key.modifiers.contains(KeyModifiers::ALT) {
                        modifiers_set.insert("m".to_string());
                    } else if key.modifiers.contains(KeyModifiers::CONTROL) {
                        modifiers_set.insert("c".to_string());
                    } else if key.modifiers.contains(KeyModifiers::SHIFT) {
                        modifiers_set.insert("s".to_string());
                    }

                    if let Some(action) = self.state.keybind_handler.handle_input(
                        self.state.buffer_idx,
                        self.state.is_active_buffer_special(),
                        self.state.mode.clone(),
                        keybind.to_string(),
                        modifiers_set,
                    ) {
                        perform_action(action, &mut self.state);
                    }
                }

                if self.state.completion_menu.active {
                    if key.code == KeyCode::Esc {
                        self.state.completion_menu.close();
                        self.state.signature_information.content = String::new();
                    } else if key.code == KeyCode::Tab {
                        self.state.completion_menu.select_next();
                    } else if key.code == KeyCode::Enter {
                        let completion_item = self.state.completion_menu.select();
                        CompletionMenu::on_select(completion_item, &mut self.state);
                        self.state.signature_information.content = String::new();
                    }
                }
            }
        }
    }

    fn render(&mut self, terminal: &mut DefaultTerminal) {
        let _ = terminal.draw(|frame| {
            let show_gutter = !matches!(self.state.is_active_buffer_special(), Some(true));
            let gutter_width = if show_gutter {
                if let Some(buffer_idx) = self.state.buffer_idx {
                    let (buffer, _) = self.state.get_buffer_by_id(buffer_idx);
                    let line_count = buffer.get_num_lines().max(1);
                    let digits = line_count.to_string().len();
                    ((digits + 2).max(3)) as u16
                } else {
                    0
                }
            } else {
                0
            };
            let v_layout = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Fill(1), Constraint::Length(1)])
                .split(frame.area());
            let h_layout = Layout::default()
                .direction(Direction::Horizontal)
                .constraints(if show_gutter {
                    vec![Constraint::Length(gutter_width), Constraint::Fill(1)]
                } else {
                    vec![Constraint::Length(0), Constraint::Fill(1)]
                })
                .split(v_layout[0]);

            let viewport_rows = h_layout[1].height as usize;
            let viewport_columns = h_layout[1].width as usize;

            // Update if resized
            if self
                .state
                .set_viewport_size(viewport_rows, viewport_columns)
            {
                self.state.update_view = true;
                if self.state.init_rsl_complete {
                    let _ = self.perform_action(Action::RunSource(format!(
                        "onViewportSizeChanged({}, {})",
                        viewport_rows, viewport_columns
                    )));
                }
            }

            if let Some(buffer_idx) = self.state.buffer_idx {
                // Compute view if updated
                if self.state.update_view {
                    self.state.relative_cursor = update_visible_lines(
                        &mut self.state,
                        viewport_rows,
                        viewport_columns,
                        false,
                    );
                    self.state.update_view = false;
                }

                // Render text
                let mut lines = vec![];
                for line in &self.state.highlighted_text {
                    let mut line_widget = vec![];
                    for token in line {
                        let mut style = Style::new();
                        let attributes = token.1;

                        if let Some(highlight_type) = attributes.resolve_highlight() {
                            match highlight_type {
                                HighlightType::None => {
                                    style = style.fg(color_from_rgb(
                                        self.state.preferences.theme.highlight_none,
                                    ));
                                }
                                HighlightType::White => {
                                    style = style.fg(color_from_rgb(
                                        self.state.preferences.theme.highlight_white,
                                    ));
                                }
                                HighlightType::Red => {
                                    style = style.fg(color_from_rgb(
                                        self.state.preferences.theme.highlight_red,
                                    ));
                                }
                                HighlightType::Orange => {
                                    style = style.fg(color_from_rgb(
                                        self.state.preferences.theme.highlight_orange,
                                    ));
                                }
                                HighlightType::Blue => {
                                    style = style.fg(color_from_rgb(
                                        self.state.preferences.theme.highlight_blue,
                                    ));
                                }
                                HighlightType::Green => {
                                    style = style.fg(color_from_rgb(
                                        self.state.preferences.theme.highlight_green,
                                    ));
                                }
                                HighlightType::Purple => {
                                    style = style.fg(color_from_rgb(
                                        self.state.preferences.theme.highlight_purple,
                                    ));
                                }
                                HighlightType::Yellow => {
                                    style = style.fg(color_from_rgb(
                                        self.state.preferences.theme.highlight_yellow,
                                    ));
                                }
                                HighlightType::Gray => {
                                    style = style.fg(color_from_rgb(
                                        self.state.preferences.theme.highlight_gray,
                                    ));
                                }
                                HighlightType::Turquoise => {
                                    style = style.fg(color_from_rgb(
                                        self.state.preferences.theme.highlight_turquoise,
                                    ));
                                }
                            }
                        }

                        if attributes.has_diagnostic() {
                            if attributes.contains(TextAttributes::VIRTUAL) {
                                style = style.fg(color_from_rgb(
                                    match attributes.resolve_diagnostic_severity() {
                                        Some(DiagnosticSeverity::Error) => {
                                            self.state.preferences.theme.highlight_red
                                        }
                                        Some(DiagnosticSeverity::Warning) => {
                                            self.state.preferences.theme.highlight_yellow
                                        }
                                        Some(DiagnosticSeverity::Information) => {
                                            self.state.preferences.theme.highlight_blue
                                        }
                                        _ => self.state.preferences.theme.highlight_gray,
                                    },
                                ));
                            } else {
                                style = style.add_modifier(Modifier::UNDERLINED);
                            }
                        } else if attributes.contains(TextAttributes::UNDERLINE) {
                            style = style.add_modifier(Modifier::UNDERLINED);
                        }

                        if attributes.contains(TextAttributes::SELECT) {
                            style =
                                style.bg(color_from_rgb(self.state.preferences.theme.selection_bg));
                        }

                        if attributes.contains(TextAttributes::CURSOR) {
                            if matches!(self.state.mode, Mode::Normal) {
                                style = style.fg(color_from_rgb(
                                    self.state.preferences.theme.cursor_normal_mode_fg,
                                ));
                                style = style.bg(color_from_rgb(
                                    self.state.preferences.theme.cursor_normal_mode_bg,
                                ));
                            } else {
                                style = style.fg(color_from_rgb(
                                    self.state.preferences.theme.cursor_insert_mode_fg,
                                ));
                                style = style.bg(color_from_rgb(
                                    self.state.preferences.theme.cursor_insert_mode_bg,
                                ));
                            }
                        }
                        line_widget.push(text::Span::styled(&token.0, style));
                    }
                    lines.push(text::Line::from(line_widget));
                }

                let editor_style =
                    Style::new().bg(color_from_rgb(self.state.preferences.theme.editor_bg));
                let editor_text =
                    widgets::Paragraph::new(text::Text::from(lines)).style(editor_style);
                frame.render_widget(editor_text, h_layout[1]);

                if show_gutter {
                    // Render gutter
                    let mut gutter_lines = vec![];
                    for (idx, gutter_line) in self.state.gutter_info.iter().enumerate() {
                        let gutter_value = if gutter_line.wrapped {
                            ".  ".to_string()
                        } else {
                            format!("{}  ", gutter_line.start.row + 1)
                        };
                        if idx == self.state.relative_cursor.row {
                            gutter_lines.push(
                                text::Line::styled(
                                    gutter_value,
                                    Style::new()
                                        .fg(color_from_rgb(
                                            self.state.preferences.theme.gutter_text_current_line,
                                        ))
                                        .bg(color_from_rgb(
                                            self.state.preferences.theme.gutter_current_line_bg,
                                        )),
                                )
                                .alignment(ratatui::layout::Alignment::Right),
                            );
                        } else {
                            gutter_lines.push(
                                text::Line::styled(
                                    gutter_value,
                                    Style::new().fg(color_from_rgb(
                                        self.state.preferences.theme.gutter_text,
                                    )),
                                )
                                .alignment(ratatui::layout::Alignment::Right),
                            );
                        }
                    }
                    let gutter_style = Style::new()
                        .bg(color_from_rgb(self.state.preferences.theme.gutter_bg))
                        .fg(color_from_rgb(self.state.preferences.theme.gutter_text));
                    let gutter_text = widgets::Paragraph::new(text::Text::from(gutter_lines))
                        .style(gutter_style)
                        .alignment(ratatui::layout::Alignment::Right);
                    frame.render_widget(gutter_text, h_layout[0]);
                }

                // Render status line
                let status_mode_style = Style::default()
                    .fg(color_from_rgb(self.state.preferences.theme.status_bar_bg))
                    .bg(color_from_rgb(if matches!(self.state.mode, Mode::Normal) {
                        self.state.preferences.theme.status_bar_normal_mode_fg
                    } else {
                        self.state.preferences.theme.status_bar_insert_mode_fg
                    }));
                let status_bar_style = Style::new()
                    .bg(color_from_rgb(self.state.preferences.theme.status_bar_bg))
                    .fg(color_from_rgb(self.state.preferences.theme.ui_text));
                let (buffer, instance) = self.state.get_buffer_by_id(buffer_idx);
                let file_label = buffer
                    .display_name
                    .clone()
                    .unwrap_or(buffer_idx.to_string());
                let mut left_spans = vec![text::Span::styled(
                    format!(" {:#?} ", self.state.mode),
                    status_mode_style,
                )];
                if self.state.audio_recording {
                    left_spans.push(text::Span::styled(
                        " ⏺ REC ".to_string(),
                        Style::default().fg(color_from_rgb(self.state.preferences.theme.error)),
                    ));
                }
                let left_file = format!(" {} ", file_label);
                left_spans.push(left_file.into());

                let cursor_label = format!(
                    " {}:{} ",
                    instance.cursor.row + 1,
                    instance.cursor.column + 1,
                );
                let modified_label = format!(" {} ", if buffer.modified { "U" } else { "" });
                let keybind_label = format!(" {} ", self.state.keybind_handler.running_sequence);
                let log_label = format!(
                    " {} ",
                    self.state.log_messages.last().unwrap_or(&String::new())
                );
                let hint_label = if self.state.keybind_handler.running_sequence.is_empty() {
                    " ? help  : commands "
                } else {
                    ""
                };
                let right_len = hint_label.chars().count()
                    + cursor_label.chars().count()
                    + modified_label.chars().count()
                    + keybind_label.chars().count()
                    + log_label.chars().count();
                let status_area_width = v_layout[1].width as usize;
                let max_right = status_area_width.saturating_sub(10).max(1);
                let right_width = right_len.min(max_right).min(status_area_width) as u16;
                let status_layout = Layout::default()
                    .direction(Direction::Horizontal)
                    .constraints([Constraint::Min(1), Constraint::Length(right_width)])
                    .split(v_layout[1]);
                let left_status =
                    widgets::Paragraph::new(text::Line::from(left_spans)).style(status_bar_style);
                let mut right_spans = vec![];
                if !hint_label.is_empty() {
                    right_spans.push(text::Span::styled(
                        hint_label,
                        Style::default().add_modifier(Modifier::DIM),
                    ));
                }
                right_spans.push(cursor_label.into());
                right_spans.push(modified_label.into());
                right_spans.push(keybind_label.into());
                right_spans.push(log_label.into());
                let right_status = widgets::Paragraph::new(text::Line::from(right_spans))
                    .style(status_bar_style)
                    .alignment(ratatui::layout::Alignment::Right);
                frame.render_widget(left_status, status_layout[0]);
                frame.render_widget(right_status, status_layout[1]);
            }

            // Diagnostics are now rendered inline via virtual spans

            // Render signature information
            if self.state.signature_information.should_render()
                && self.state.relative_cursor.row > 1
                && self.state.relative_cursor.row < self.state.viewport_rows().saturating_sub(1)
            {
                let popup_area = Rect {
                    x: self.state.relative_cursor.column as u16 + h_layout[1].x + 1,
                    y: self.state.relative_cursor.row as u16 + h_layout[1].y - 1,
                    width: (self.state.signature_information.content.len() as u16).min(
                        frame.area().width
                            - self.state.relative_cursor.column as u16
                            - h_layout[1].x
                            - 3,
                    ),
                    height: 1,
                };
                let signature_block = widgets::Block::default().style(
                    Style::new()
                        .bg(color_from_rgb(self.state.preferences.theme.modal_bg))
                        .fg(color_from_rgb(self.state.preferences.theme.modal_text)),
                );

                let signature_information =
                    widgets::Paragraph::new(self.state.signature_information.content.clone())
                        .block(signature_block);
                frame.render_widget(widgets::Clear, popup_area);
                frame.render_widget(signature_information, popup_area);
            }

            // Render Completion Items
            if self.state.completion_menu.active {
                let offset_y = if viewport_rows - self.state.completion_menu.max_items - 1
                    < self.state.relative_cursor.row
                {
                    self.state.completion_menu.max_items as u16
                } else {
                    0
                };
                let popup_area = Rect {
                    x: (self.state.relative_cursor.column as u16 + h_layout[1].x + 1)
                        .min(frame.area().width - 35),
                    y: self.state.relative_cursor.row as u16 + h_layout[1].y + 1 - offset_y,
                    width: 30,
                    height: self.state.completion_menu.max_items as u16,
                };
                let completion_list_block = widgets::Block::default().style(
                    Style::new()
                        .bg(color_from_rgb(self.state.preferences.theme.modal_bg))
                        .fg(color_from_rgb(self.state.preferences.theme.modal_text)),
                );

                let completion_list = self
                    .state
                    .completion_menu
                    .items
                    .iter()
                    .map(|item| item.label.clone())
                    .collect::<widgets::List>()
                    .highlight_style(
                        Style::new().fg(color_from_rgb(self.state.preferences.theme.modal_primary)),
                    )
                    .block(completion_list_block);
                frame.render_widget(widgets::Clear, popup_area);
                let mut list_state = widgets::ListState::default();
                list_state.select(self.state.completion_menu.selection);
                frame.render_stateful_widget(completion_list, popup_area, &mut list_state);
            }
        });
    }
}
