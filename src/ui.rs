//! The window: twelve key buttons with stop and previous/next song, and a side panel with
//! the setlist, sound controls and MIDI settings with learn. Reads and changes the shared
//! controller; never talks to audio or MIDI directly.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use eframe::egui::{
    self, Align, Align2, Button, Color32, ComboBox, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Frame,
    Layout, Margin, RichText, ScrollArea, Sense, Shadow, Slider, Stroke, StrokeKind, TextEdit, Ui, Vec2,
};

use crate::controller::{PadController, SharedController, lock_controller};
use crate::i18n::{Language, Texts};
use crate::settings::{
    ChordVoicing, KEY_COUNT, KEY_LABELS, MidiMappableControl, NoteMode, SONG_SOUND_SLIDERS, SetlistSong, Settings,
    SliderControl, SongSound, SoundPreset,
};
use crate::synth::SynthTarget;
use crate::{RepaintRequest, audio_output, led_feedback, midi_input};

const SETTINGS_STORAGE_KEY: &str = "settings";
const MIDI_ACTIVITY_BLINK: Duration = Duration::from_millis(120);

const BACKGROUND: Color32 = Color32::from_rgb(13, 15, 19);
const SURFACE: Color32 = Color32::from_rgb(21, 24, 33);
const SURFACE_RAISED: Color32 = Color32::from_rgb(29, 33, 43);
const BORDER: Color32 = Color32::from_rgb(40, 45, 56);
const BORDER_STRONG: Color32 = Color32::from_rgb(58, 64, 77);
const TEXT: Color32 = Color32::from_rgb(235, 231, 223);
const TEXT_MUTED: Color32 = Color32::from_rgb(143, 149, 163);
const ACCENT: Color32 = Color32::from_rgb(240, 180, 90);
const ACCENT_STRONG: Color32 = Color32::from_rgb(255, 205, 130);
const ACCENT_GLOW: Color32 = Color32::from_rgba_unmultiplied_const(240, 180, 90, 70);
const ACCENT_SOFT: Color32 = Color32::from_rgba_unmultiplied_const(240, 180, 90, 36);
const STOP_RED: Color32 = Color32::from_rgb(236, 122, 108);
const LED_OFF: Color32 = Color32::from_rgb(58, 64, 76);

const SIDE_PANEL_WIDTH: f32 = 372.0;
const KEY_GAP: f32 = 12.0;
const LARGEST_KEY_SIZE: f32 = 150.0;
const KEY_CORNER_RADIUS: u8 = 16;
/// Room for the song title, the sound and the next song next to the large key name.
const NOW_PLAYING_HEIGHT: f32 = 104.0;
/// Large enough to read from behind a keyboard during a service.
const SONG_TITLE_SIZE: f32 = 32.0;
const SONG_ROW_HEIGHT: f32 = 46.0;
const STOP_BUTTON_HEIGHT: f32 = 54.0;
const STAGE_SECTION_GAP: f32 = 22.0;
const EMPHASIS_FAMILY: &str = "emphasis";
const FLAT_SIGN: char = '♭';
/// Used where no font with ♭ is installed.
const FLAT_SIGN_FALLBACK: &str = "b";

#[derive(Clone, Copy)]
enum FontRole {
    Body,
    Emphasis,
    /// Only used for glyphs the other fonts lack, such as ♭.
    Symbols,
}

/// The platform's own fonts where they exist: a native look, and a ♭ that egui's built-in font lacks.
fn system_font_files() -> Vec<(&'static str, PathBuf, FontRole)> {
    if cfg!(target_os = "windows") {
        let fonts_directory =
            std::env::var_os("WINDIR").map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from).join("Fonts");
        vec![
            ("Segoe UI", fonts_directory.join("segoeui.ttf"), FontRole::Body),
            ("Segoe UI Semibold", fonts_directory.join("seguisb.ttf"), FontRole::Emphasis),
            ("Segoe UI Symbol", fonts_directory.join("seguisym.ttf"), FontRole::Symbols),
        ]
    } else if cfg!(target_os = "macos") {
        vec![("Apple Symbols", PathBuf::from("/System/Library/Fonts/Apple Symbols.ttf"), FontRole::Symbols)]
    } else {
        Vec::new()
    }
}

/// Returns the flat sign to show: ♭ when a font has it, otherwise a plain "b".
fn install_fonts(egui_context: &egui::Context) -> &'static str {
    let mut font_definitions = FontDefinitions::default();
    let built_in_fonts = font_definitions.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    let mut body_fonts = Vec::new();
    let mut emphasis_fonts = Vec::new();
    let mut symbol_fonts = Vec::new();
    for (font_name, font_path, font_role) in system_font_files() {
        let Ok(font_bytes) = std::fs::read(&font_path) else {
            continue;
        };
        font_definitions.font_data.insert(font_name.to_string(), Arc::new(FontData::from_owned(font_bytes)));
        match font_role {
            FontRole::Body => body_fonts.push(font_name.to_string()),
            FontRole::Emphasis => emphasis_fonts.push(font_name.to_string()),
            FontRole::Symbols => symbol_fonts.push(font_name.to_string()),
        }
    }
    let proportional_fonts: Vec<String> =
        body_fonts.into_iter().chain(built_in_fonts).chain(symbol_fonts.iter().cloned()).collect();
    let emphasis_family_fonts: Vec<String> =
        emphasis_fonts.into_iter().chain(proportional_fonts.iter().cloned()).collect();
    font_definitions.families.insert(FontFamily::Proportional, proportional_fonts);
    font_definitions.families.insert(FontFamily::Name(EMPHASIS_FAMILY.into()), emphasis_family_fonts);
    egui_context.set_fonts(font_definitions);
    if symbol_fonts.is_empty() { FLAT_SIGN_FALLBACK } else { "♭" }
}

fn emphasis_font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(EMPHASIS_FAMILY.into()))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
enum SidePanelTab {
    #[default]
    Setlist,
    Sound,
    Midi,
}

/// Editing is a separate mode, so nothing in the setlist changes by accident during a service.
#[derive(Default)]
struct SetlistEditorState {
    is_editing: bool,
    is_confirming_deletion: bool,
}

/// What the window remembers between frames that is not a setting.
struct WindowState {
    /// What is typed in each CC field while it has focus.
    controller_number_texts: BTreeMap<MidiMappableControl, String>,
    flat_sign: &'static str,
    side_panel_tab: SidePanelTab,
    setlist_editor: SetlistEditorState,
}

impl WindowState {
    fn new(flat_sign: &'static str) -> Self {
        Self {
            controller_number_texts: BTreeMap::new(),
            flat_sign,
            side_panel_tab: SidePanelTab::default(),
            setlist_editor: SetlistEditorState::default(),
        }
    }
}

pub struct WorshipPadsApp {
    controller: SharedController,
    window_state: WindowState,
}

impl WorshipPadsApp {
    pub fn new(creation_context: &eframe::CreationContext<'_>) -> Self {
        apply_theme(&creation_context.egui_ctx);
        let flat_sign = install_fonts(&creation_context.egui_ctx);
        let settings = creation_context
            .storage
            .and_then(|storage| eframe::get_value::<Settings>(storage, SETTINGS_STORAGE_KEY))
            .unwrap_or_default()
            .sanitized();
        let synth_target = Arc::new(Mutex::new(SynthTarget::default()));
        let controller = Arc::new(Mutex::new(PadController::new(settings, synth_target.clone())));

        let egui_context = creation_context.egui_ctx.clone();
        let repaint_request: RepaintRequest = Arc::new(move || egui_context.request_repaint());
        audio_output::spawn_audio_supervisor(controller.clone(), synth_target, repaint_request.clone());
        midi_input::spawn_midi_watcher(controller.clone(), repaint_request);
        led_feedback::spawn_led_feedback(controller.clone());

        Self { controller, window_state: WindowState::new(flat_sign) }
    }
}

fn key_display_name(key_name: &str, flat_sign: &str) -> String {
    key_name.replace(FLAT_SIGN, flat_sign)
}

fn describe_song_sound(song_sound: &SongSound, language: Language) -> String {
    let slider_descriptions: Vec<String> = SONG_SOUND_SLIDERS
        .into_iter()
        .map(|slider_control| {
            let slider_value = slider_control.format_value(song_sound.slider_value(slider_control), language);
            format!("{} {slider_value}", slider_control.label(language))
        })
        .collect();
    format!("{} · {}", song_sound.sound_preset.label(language), slider_descriptions.join(" · "))
}

/// The key as written in a setlist: D, Dm, Dsus2.
fn song_key_name(setlist_song: &SetlistSong, flat_sign: &str) -> String {
    let key_name = key_display_name(KEY_LABELS[usize::from(setlist_song.pitch_class % KEY_COUNT)].0, flat_sign);
    format!("{key_name}{}", setlist_song.chord_voicing.key_suffix())
}

impl eframe::App for WorshipPadsApp {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let shared_controller = self.controller.clone();
        let mut controller = lock_controller(&shared_controller);
        show_main_window(ui, &mut controller, &mut self.window_state);
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, SETTINGS_STORAGE_KEY, lock_controller(&self.controller).settings());
    }

    fn auto_save_interval(&self) -> Duration {
        Duration::from_secs(3)
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        BACKGROUND.to_normalized_gamma_f32()
    }
}

/// The whole window. Kept apart from `WorshipPadsApp` so it can also be drawn without audio or MIDI,
/// for the layout tests and the screenshots in the README.
fn show_main_window(ui: &mut Ui, controller: &mut PadController, window_state: &mut WindowState) {
    handle_shortcuts(ui.ctx(), controller);
    let texts = controller.language().texts();

    egui::Panel::top("header")
        .frame(Frame::new().fill(BACKGROUND).inner_margin(Margin { left: 24, right: 24, top: 16, bottom: 10 }))
        .show_separator_line(false)
        .show(ui, |header_ui| show_header(header_ui, controller));

    egui::Panel::right("side_panels")
        .exact_size(SIDE_PANEL_WIDTH)
        .resizable(false)
        .show_separator_line(false)
        .frame(Frame::new().fill(BACKGROUND).inner_margin(Margin { left: 0, right: 16, top: 0, bottom: 16 }))
        .show(ui, |side_ui| {
            let tab_options = [
                (SidePanelTab::Setlist, texts.tab_setlist),
                (SidePanelTab::Sound, texts.tab_sound),
                (SidePanelTab::Midi, texts.tab_midi),
            ];
            if let Some(chosen_tab) = show_segmented_control(side_ui, &tab_options, window_state.side_panel_tab) {
                window_state.side_panel_tab = chosen_tab;
            }
            side_ui.add_space(8.0);
            ScrollArea::vertical().id_salt(window_state.side_panel_tab).auto_shrink(false).show(side_ui, |scroll_ui| {
                match window_state.side_panel_tab {
                    SidePanelTab::Setlist => {
                        show_setlist_panel(
                            scroll_ui,
                            controller,
                            &mut window_state.setlist_editor,
                            window_state.flat_sign,
                        );
                    }
                    SidePanelTab::Sound => show_sound_panel(scroll_ui, controller),
                    SidePanelTab::Midi => show_midi_panel(
                        scroll_ui,
                        controller,
                        &mut window_state.controller_number_texts,
                        window_state.flat_sign,
                    ),
                }
            });
        });

    egui::CentralPanel::no_frame()
        .frame(Frame::new().fill(BACKGROUND).inner_margin(Margin { left: 24, right: 24, top: 0, bottom: 24 }))
        .show(ui, |stage_ui| show_stage(stage_ui, controller, window_state.flat_sign));

    // Keep redrawing briefly so the MIDI activity light can switch off again.
    if let Some(midi_activity) = controller.last_midi_activity() {
        let time_since_message = midi_activity.received_at.elapsed();
        if time_since_message < MIDI_ACTIVITY_BLINK {
            ui.ctx().request_repaint_after(MIDI_ACTIVITY_BLINK - time_since_message);
        }
    }
}

fn apply_theme(egui_context: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = BACKGROUND;
    visuals.window_fill = SURFACE;
    visuals.extreme_bg_color = BACKGROUND;
    visuals.faint_bg_color = SURFACE_RAISED;
    visuals.override_text_color = Some(TEXT);
    // Also the filled part of every slider.
    visuals.selection.bg_fill = ACCENT;
    visuals.selection.stroke = Stroke::new(1.0, BACKGROUND);
    visuals.slider_trailing_fill = true;
    visuals.handle_shape = egui::style::HandleShape::Circle;
    visuals.window_corner_radius = CornerRadius::same(10);
    visuals.menu_corner_radius = CornerRadius::same(8);

    let widget_styles = [
        (&mut visuals.widgets.noninteractive, SURFACE, BORDER),
        (&mut visuals.widgets.inactive, SURFACE_RAISED, BORDER),
        (&mut visuals.widgets.hovered, SURFACE_RAISED, BORDER_STRONG),
        (&mut visuals.widgets.active, SURFACE_RAISED, ACCENT),
        (&mut visuals.widgets.open, SURFACE_RAISED, BORDER_STRONG),
    ];
    for (widget_visuals, fill_color, border_color) in widget_styles {
        widget_visuals.bg_fill = fill_color;
        widget_visuals.weak_bg_fill = fill_color;
        widget_visuals.bg_stroke = Stroke::new(1.0, border_color);
        widget_visuals.corner_radius = CornerRadius::same(7);
        widget_visuals.expansion = 0.0;
    }
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT_MUTED);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, TEXT);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, TEXT);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, ACCENT_STRONG);

    egui_context.set_theme(egui::Theme::Dark);
    egui_context.set_visuals_of(egui::Theme::Dark, visuals);
    egui_context.style_mut_of(egui::Theme::Dark, |style| {
        style.spacing.item_spacing = Vec2::new(8.0, 8.0);
        style.spacing.button_padding = Vec2::new(10.0, 5.0);
        style.spacing.interact_size.y = 30.0;
        for (text_style, font_size) in [
            (egui::TextStyle::Body, 15.0),
            (egui::TextStyle::Button, 14.0),
            (egui::TextStyle::Small, 12.0),
            (egui::TextStyle::Heading, 17.0),
        ] {
            if let Some(font_id) = style.text_styles.get_mut(&text_style) {
                font_id.size = font_size;
            }
        }
    });
}

fn handle_shortcuts(egui_context: &egui::Context, controller: &mut PadController) {
    let consume_key =
        |key: egui::Key| egui_context.input_mut(|input_state| input_state.consume_key(egui::Modifiers::NONE, key));
    if consume_key(egui::Key::Escape) {
        controller.cancel_learning();
    }
    if egui_context.egui_wants_keyboard_input() {
        return;
    }
    // Consumed before any widget sees them, so a focused key button is not played again by the same space bar.
    if consume_key(egui::Key::Space) {
        controller.toggle_playing();
    }
    // Bluetooth page-turner pedals send PageDown/PageUp or the arrow keys. Arrows stay with a focused slider.
    let has_focused_widget = egui_context.memory(|memory| memory.focused().is_some());
    if consume_key(egui::Key::PageDown) || (!has_focused_widget && consume_key(egui::Key::ArrowRight)) {
        controller.play_next_song();
    }
    if consume_key(egui::Key::PageUp) || (!has_focused_widget && consume_key(egui::Key::ArrowLeft)) {
        controller.play_previous_song();
    }
}

// Header

fn show_header(ui: &mut Ui, controller: &mut PadController) {
    let language = controller.language();
    ui.horizontal(|header_row| {
        let (mark_rect, _) = header_row.allocate_exact_size(Vec2::splat(18.0), Sense::hover());
        header_row.painter().add(
            Shadow { offset: [0, 0], blur: 12, spread: 0, color: ACCENT_GLOW }
                .as_shape(mark_rect, CornerRadius::same(9)),
        );
        header_row.painter().circle_filled(mark_rect.center(), 9.0, ACCENT);
        header_row.label(RichText::new("Worship Pads").font(emphasis_font(17.0)).color(TEXT));

        header_row.with_layout(Layout::right_to_left(Align::Center), |status_row| {
            let connected_inputs: Vec<&str> = controller
                .midi_inputs()
                .iter()
                .filter(|midi_input| midi_input.is_connected)
                .map(|midi_input| midi_input.name.as_str())
                .collect();
            let midi_status = match connected_inputs.as_slice() {
                [] => language.texts().no_midi_device.to_string(),
                [single_input_name] => format!("MIDI: {single_input_name}"),
                multiple_inputs => language.midi_device_count(multiple_inputs.len()),
            };
            status_row.label(RichText::new(midi_status).size(13.0).color(TEXT_MUTED));
            show_activity_light(status_row, controller);
            status_row.add_space(16.0);
            show_language_choice(status_row, controller);
        });
    });
}

fn show_language_choice(ui: &mut Ui, controller: &mut PadController) {
    let chosen_language = controller.settings().language;
    let automatic_label = format!(
        "{} ({})",
        controller.language().texts().language_automatic,
        controller.system_language().native_name()
    );
    let selected_text =
        chosen_language.map_or_else(|| automatic_label.clone(), |language| language.native_name().to_string());
    let mut language_choice: Option<Option<Language>> = None;
    let language_choice_response = ComboBox::from_id_salt("language")
        .width(170.0)
        .selected_text(RichText::new(selected_text).size(13.0))
        .show_ui(ui, |options_ui| {
            if options_ui.selectable_label(chosen_language.is_none(), automatic_label).clicked() {
                language_choice = Some(None);
            }
            for language in Language::ALL {
                if options_ui.selectable_label(chosen_language == Some(language), language.native_name()).clicked() {
                    language_choice = Some(Some(language));
                }
            }
        });
    name_for_screen_readers(
        &language_choice_response.response,
        egui::Role::ComboBox,
        controller.language().texts().language,
    );
    if let Some(language) = language_choice {
        controller.select_language(language);
    }
}

fn show_activity_light(ui: &mut Ui, controller: &PadController) {
    let is_blinking = controller
        .last_midi_activity()
        .is_some_and(|midi_activity| midi_activity.received_at.elapsed() < MIDI_ACTIVITY_BLINK);
    let (light_rect, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
    if is_blinking {
        ui.painter().add(
            Shadow { offset: [0, 0], blur: 8, spread: 0, color: ACCENT_GLOW }
                .as_shape(light_rect, CornerRadius::same(5)),
        );
    }
    ui.painter().circle_filled(light_rect.center(), 4.0, if is_blinking { ACCENT_STRONG } else { LED_OFF });
}

// Stage: what is playing, the twelve keys and stop

fn show_stage(ui: &mut Ui, controller: &mut PadController, flat_sign: &str) {
    let texts = controller.language().texts();
    let available_width = ui.available_width();
    let column_count: usize = if available_width < 520.0 { 4 } else { 6 };
    let row_count = usize::from(KEY_COUNT) / column_count;
    let key_size =
        ((available_width - KEY_GAP * (column_count - 1) as f32) / column_count as f32).min(LARGEST_KEY_SIZE);
    let grid_width = key_size * column_count as f32 + KEY_GAP * (column_count - 1) as f32;
    let grid_height = key_size * row_count as f32 + KEY_GAP * (row_count - 1) as f32;
    let content_height = NOW_PLAYING_HEIGHT + STAGE_SECTION_GAP + grid_height + STAGE_SECTION_GAP + STOP_BUTTON_HEIGHT;
    ui.add_space(((ui.available_height() - content_height) / 2.0).max(0.0));

    show_now_playing(ui, controller, flat_sign);
    ui.add_space(STAGE_SECTION_GAP - ui.spacing().item_spacing.y);

    let learning_pitch_class = match controller.learning_control() {
        Some(MidiMappableControl::Key(pitch_class)) => Some(pitch_class),
        _ => None,
    };
    for row_index in 0..row_count {
        ui.horizontal(|key_row| {
            key_row.spacing_mut().item_spacing.x = KEY_GAP;
            for column_index in 0..column_count {
                let pitch_class = (row_index * column_count + column_index) as u8;
                let key_button_state = KeyButtonState {
                    pitch_class,
                    is_playing: controller.playing_pitch_class() == Some(pitch_class),
                    is_learning: learning_pitch_class == Some(pitch_class),
                    controller_number: controller.key_controller_number(pitch_class),
                };
                if show_key_button(key_row, &key_button_state, key_size, flat_sign, texts).clicked() {
                    // While key buttons are being learned, clicking a key picks which one to learn next.
                    if learning_pitch_class.is_some() {
                        controller.toggle_learning(MidiMappableControl::Key(pitch_class));
                    } else {
                        controller.toggle_key(pitch_class);
                    }
                }
            }
        });
        if row_index + 1 < row_count {
            ui.add_space(KEY_GAP - ui.spacing().item_spacing.y);
        }
    }
    ui.add_space(STAGE_SECTION_GAP - ui.spacing().item_spacing.y);

    let play_stop_button = if controller.playing_pitch_class().is_some() {
        StageButton { label: "Stop", hint: texts.space_key.to_string(), accent_color: STOP_RED, is_enabled: true }
    } else {
        // Shows which key Play brings back, so nobody restarts the wrong pad.
        let resume_pitch_class = controller.resume_pitch_class();
        let hint = resume_pitch_class.map_or_else(
            || texts.space_key.to_string(),
            |pitch_class| {
                let key_name = key_display_name(KEY_LABELS[usize::from(pitch_class)].0, flat_sign);
                format!("{key_name} · {}", texts.space_key)
            },
        );
        StageButton { label: "Play", hint, accent_color: ACCENT_STRONG, is_enabled: resume_pitch_class.is_some() }
    };
    let song_count = controller.settings().active_setlist().songs.len();
    if song_count == 0 {
        if show_stage_button(ui, grid_width, &play_stop_button).clicked() {
            controller.toggle_playing();
        }
        return;
    }

    let song_button_width = (grid_width / 4.0).min(150.0);
    let play_stop_button_width = grid_width - 2.0 * (song_button_width + KEY_GAP);
    let previous_button = StageButton {
        label: texts.previous,
        hint: "←".to_string(),
        accent_color: TEXT,
        is_enabled: controller.current_song_index().is_none_or(|current_index| current_index > 0),
    };
    let next_button = StageButton {
        label: texts.next,
        hint: "→".to_string(),
        accent_color: TEXT,
        is_enabled: controller.next_song().is_some(),
    };
    ui.horizontal(|button_row| {
        button_row.spacing_mut().item_spacing.x = KEY_GAP;
        if show_stage_button(button_row, song_button_width, &previous_button).clicked() {
            controller.play_previous_song();
        }
        if show_stage_button(button_row, play_stop_button_width, &play_stop_button).clicked() {
            controller.toggle_playing();
        }
        if show_stage_button(button_row, song_button_width, &next_button).clicked() {
            controller.play_next_song();
        }
    });
}

fn show_now_playing(ui: &mut Ui, controller: &PadController, flat_sign: &str) {
    let settings = controller.settings();
    let language = controller.language();
    ui.allocate_ui_with_layout(
        Vec2::new(ui.available_width(), NOW_PLAYING_HEIGHT),
        Layout::left_to_right(Align::Max),
        |now_playing_row| {
            now_playing_row.set_min_height(NOW_PLAYING_HEIGHT);
            now_playing_row.spacing_mut().item_spacing.x = 16.0;
            if let Some(pitch_class) = controller.playing_pitch_class() {
                let key_name = key_display_name(KEY_LABELS[usize::from(pitch_class)].0, flat_sign);
                now_playing_row.label(RichText::new(key_name).font(emphasis_font(60.0)).color(ACCENT_STRONG));
            }
            now_playing_row.vertical(|details_column| {
                details_column.spacing_mut().item_spacing.y = 2.0;
                if controller.playing_pitch_class().is_some() {
                    if let Some(sounding_song) = controller.sounding_song() {
                        details_column.add(
                            egui::Label::new(
                                RichText::new(&sounding_song.title).font(emphasis_font(SONG_TITLE_SIZE)).color(TEXT),
                            )
                            .truncate(),
                        );
                    }
                    let sound_text = format!(
                        "{} · {}",
                        settings.sound_preset.label(language),
                        settings.chord_voicing.label(language)
                    );
                    details_column.label(RichText::new(sound_text).size(14.0).color(TEXT_MUTED));
                } else {
                    details_column
                        .label(RichText::new(language.texts().choose_key_or_song).size(15.0).color(TEXT_MUTED));
                }
                if let Some(next_song) = controller.next_song() {
                    let next_song_text = language.next_song(&next_song.title, &song_key_name(next_song, flat_sign));
                    details_column
                        .add(egui::Label::new(RichText::new(next_song_text).size(13.0).color(TEXT_MUTED)).truncate());
                }
            });
        },
    );
}

struct StageButton {
    label: &'static str,
    hint: String,
    accent_color: Color32,
    is_enabled: bool,
}

/// The large buttons under the keys: easy to hit on a touch screen or in a hurry.
fn show_stage_button(ui: &mut Ui, button_width: f32, stage_button: &StageButton) -> egui::Response {
    let sense = if stage_button.is_enabled { Sense::click() } else { Sense::hover() };
    let (button_rect, button_response) = ui.allocate_exact_size(Vec2::new(button_width, STOP_BUTTON_HEIGHT), sense);
    button_response
        .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, stage_button.is_enabled, stage_button.label));

    let painter = ui.painter();
    let corner_radius = CornerRadius::same(KEY_CORNER_RADIUS);
    let is_hovered = stage_button.is_enabled && button_response.hovered();
    let border_color = if is_hovered { stage_button.accent_color } else { BORDER };
    let fill_color = if is_hovered { SURFACE_RAISED } else { SURFACE };
    painter.rect(button_rect, corner_radius, fill_color, Stroke::new(1.0, border_color), StrokeKind::Inside);
    if button_response.has_focus() {
        painter.rect_stroke(button_rect.expand(3.0), corner_radius, Stroke::new(2.0, ACCENT), StrokeKind::Outside);
    }

    let text_opacity = if stage_button.is_enabled { 1.0 } else { 0.4 };
    let label_galley = painter.layout_no_wrap(
        stage_button.label.to_string(),
        emphasis_font(16.0),
        stage_button.accent_color.gamma_multiply(text_opacity),
    );
    let hint_galley = painter.layout_no_wrap(
        stage_button.hint.clone(),
        FontId::proportional(12.0),
        TEXT_MUTED.gamma_multiply(text_opacity),
    );
    let hint_gap = 10.0;
    let total_width = label_galley.size().x + hint_gap + hint_galley.size().x;
    let text_left = button_rect.center().x - total_width / 2.0;
    let label_position = egui::pos2(text_left, button_rect.center().y - label_galley.size().y / 2.0);
    let hint_position =
        egui::pos2(text_left + label_galley.size().x + hint_gap, button_rect.center().y - hint_galley.size().y / 2.0);
    painter.galley(label_position, label_galley, stage_button.accent_color);
    painter.galley(hint_position, hint_galley, TEXT_MUTED);
    button_response
}

struct KeyButtonState {
    pitch_class: u8,
    is_playing: bool,
    is_learning: bool,
    controller_number: Option<u8>,
}

fn show_key_button(
    ui: &mut Ui,
    key_button_state: &KeyButtonState,
    key_size: f32,
    flat_sign: &str,
    texts: &Texts,
) -> egui::Response {
    let is_playing = key_button_state.is_playing;
    let (key_rect, key_response) = ui.allocate_exact_size(Vec2::splat(key_size), Sense::click());
    let (key_label, alternative_key_label) = KEY_LABELS[usize::from(key_button_state.pitch_class)];
    let key_name = key_display_name(key_label, flat_sign);
    let alternative_key_name = key_display_name(alternative_key_label, flat_sign);
    let accessible_name =
        if alternative_key_name.is_empty() { key_name.clone() } else { format!("{key_name} / {alternative_key_name}") };
    key_response
        .widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, is_playing, accessible_name.clone()));

    let painter = ui.painter();
    let corner_radius = CornerRadius::same(KEY_CORNER_RADIUS);
    let (fill_color, border_stroke, name_color) = if is_playing {
        (Color32::from_rgb(46, 38, 28), Stroke::new(1.5, ACCENT), ACCENT_STRONG)
    } else if key_button_state.is_learning {
        (SURFACE, Stroke::new(2.0, ACCENT_STRONG), TEXT)
    } else if key_response.hovered() {
        (SURFACE_RAISED, Stroke::new(1.0, BORDER_STRONG), TEXT)
    } else {
        (SURFACE, Stroke::new(1.0, BORDER), TEXT)
    };
    if is_playing {
        painter
            .add(Shadow { offset: [0, 0], blur: 32, spread: 2, color: ACCENT_GLOW }.as_shape(key_rect, corner_radius));
    }
    let pressed_rect = if key_response.is_pointer_button_down_on() { key_rect.shrink(2.0) } else { key_rect };
    painter.rect(pressed_rect, corner_radius, fill_color, border_stroke, StrokeKind::Inside);
    if key_response.has_focus() {
        painter.rect_stroke(key_rect.expand(3.0), corner_radius, Stroke::new(2.0, ACCENT), StrokeKind::Outside);
    }

    let name_size = (key_size * 0.24).clamp(20.0, 34.0);
    let center = pressed_rect.center();
    if alternative_key_name.is_empty() {
        painter.text(center, Align2::CENTER_CENTER, &key_name, emphasis_font(name_size), name_color);
    } else {
        painter.text(
            center - Vec2::new(0.0, name_size * 0.3),
            Align2::CENTER_CENTER,
            &key_name,
            emphasis_font(name_size),
            name_color,
        );
        painter.text(
            center + Vec2::new(0.0, name_size * 0.6),
            Align2::CENTER_CENTER,
            &alternative_key_name,
            FontId::proportional(13.0),
            TEXT_MUTED,
        );
    }

    let corner_text = if key_button_state.is_learning {
        Some((texts.press_button.to_string(), ACCENT_STRONG))
    } else {
        key_button_state.controller_number.map(|controller_number| (format!("CC {controller_number}"), TEXT_MUTED))
    };
    if let Some((corner_label, corner_color)) = corner_text {
        painter.text(
            pressed_rect.center_bottom() - Vec2::new(0.0, 10.0),
            Align2::CENTER_BOTTOM,
            corner_label,
            FontId::proportional(11.0),
            corner_color,
        );
    }
    key_response
}

// Side panels

fn panel_frame() -> Frame {
    Frame::new()
        .fill(SURFACE)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(CornerRadius::same(16))
        .inner_margin(Margin::same(18))
}

fn field_label(ui: &mut Ui, label: &str) -> egui::Response {
    ui.label(RichText::new(label).size(12.0).color(TEXT_MUTED))
}

/// The name a screen reader announces, for widgets whose visible label is not linked to them.
fn name_for_screen_readers(widget_response: &egui::Response, role: egui::Role, accessible_name: &str) {
    widget_response.widget_info(|| egui::WidgetInfo::labeled(role, widget_response.enabled(), accessible_name));
}

/// Widgets truncate their text to the space that is still available, not to the width they are given.
/// Next to other widgets in a row, that space has to be limited explicitly.
fn show_within_width<R>(ui: &mut Ui, width: f32, add_contents: impl FnOnce(&mut Ui) -> R) -> R {
    ui.allocate_ui_with_layout(
        Vec2::new(width, ui.spacing().interact_size.y),
        Layout::left_to_right(Align::Center),
        |limited_ui| {
            limited_ui.set_max_width(width);
            add_contents(limited_ui)
        },
    )
    .inner
}

// Setlist

fn show_setlist_panel(
    ui: &mut Ui,
    controller: &mut PadController,
    setlist_editor: &mut SetlistEditorState,
    flat_sign: &str,
) {
    let texts = controller.language().texts();
    panel_frame().show(ui, |panel_ui| {
        panel_ui.set_width(panel_ui.available_width());
        panel_ui.horizontal(|chooser_row| {
            let edit_button_width = 92.0;
            let chooser_width =
                chooser_row.available_width() - edit_button_width - chooser_row.spacing().item_spacing.x;
            show_setlist_chooser(chooser_row, controller, chooser_width);
            let edit_button_text = if setlist_editor.is_editing { texts.done } else { texts.edit };
            let edit_button =
                small_button(edit_button_text, setlist_editor.is_editing).min_size(Vec2::new(edit_button_width, 30.0));
            if chooser_row.add(edit_button).clicked() {
                setlist_editor.is_editing = !setlist_editor.is_editing;
                setlist_editor.is_confirming_deletion = false;
            }
        });
        panel_ui.add_space(6.0);
        if setlist_editor.is_editing {
            show_setlist_editor(panel_ui, controller, setlist_editor, flat_sign);
        } else {
            show_song_list(panel_ui, controller, flat_sign);
        }
    });
}

fn show_setlist_chooser(ui: &mut Ui, controller: &mut PadController, chooser_width: f32) {
    let active_setlist_index = controller.settings().active_setlist_index;
    let texts_for_names = controller.language().texts();
    let untitled_setlist = texts_for_names.untitled_setlist;
    let setlist_names: Vec<String> = controller
        .settings()
        .setlists
        .iter()
        .map(|setlist| if setlist.name.trim().is_empty() { untitled_setlist.to_string() } else { setlist.name.clone() })
        .collect();
    let mut chosen_setlist_index = None;
    show_within_width(ui, chooser_width, |chooser_ui| {
        let setlist_choice_response = ComboBox::from_id_salt("active_setlist")
            .width(chooser_width)
            .selected_text(setlist_names[active_setlist_index].clone())
            .truncate()
            .show_ui(chooser_ui, |options_ui| {
                for (setlist_index, setlist_name) in setlist_names.iter().enumerate() {
                    if options_ui.selectable_label(setlist_index == active_setlist_index, setlist_name).clicked() {
                        chosen_setlist_index = Some(setlist_index);
                    }
                }
            });
        name_for_screen_readers(&setlist_choice_response.response, egui::Role::ComboBox, texts_for_names.tab_setlist);
    });
    if let Some(setlist_index) = chosen_setlist_index {
        controller.select_setlist(setlist_index);
    }
}

fn show_song_list(ui: &mut Ui, controller: &mut PadController, flat_sign: &str) {
    let language = controller.language();
    let setlist_songs = controller.settings().active_setlist().songs.clone();
    if setlist_songs.is_empty() {
        ui.label(RichText::new(language.texts().no_songs_yet).size(13.0).color(TEXT_MUTED));
        return;
    }
    let current_song_index = controller.current_song_index();
    let sounding_song_index = controller.sounding_song().and(current_song_index);
    let mut clicked_song_index = None;
    ui.spacing_mut().item_spacing.y = 4.0;
    for (song_index, setlist_song) in setlist_songs.iter().enumerate() {
        let song_row_state = SongRowState {
            song_number: song_index + 1,
            is_current: current_song_index == Some(song_index),
            is_sounding: sounding_song_index == Some(song_index),
        };
        if show_song_row(ui, setlist_song, &song_row_state, flat_sign, language).clicked() {
            clicked_song_index = Some(song_index);
        }
    }
    if let Some(song_index) = clicked_song_index {
        controller.play_song(song_index);
    }
    ui.add_space(8.0);
    show_song_sound_box(ui, controller);
}

/// For the song that is sounding: whether it has its own sound, whether that was changed live,
/// and the button to keep the change. Returns whether anything was shown.
fn show_song_sound_box(ui: &mut Ui, controller: &mut PadController) -> bool {
    let (Some(song_index), Some(sounding_song)) = (controller.current_song_index(), controller.sounding_song()) else {
        return false;
    };
    let texts = controller.language().texts();
    let song_title = sounding_song.title.clone();
    let has_own_sound = sounding_song.sound.is_some();
    let has_unsaved_change = controller.has_unsaved_sound_change();
    Frame::new().fill(BACKGROUND).corner_radius(CornerRadius::same(10)).inner_margin(Margin::same(10)).show(
        ui,
        |sound_box| {
            sound_box.set_width(sound_box.available_width());
            sound_box.add(egui::Label::new(RichText::new(&song_title).size(13.0).color(TEXT)).truncate());
            let (status_text, status_color) = match (has_own_sound, has_unsaved_change) {
                (false, _) => (texts.status_no_own_sound, TEXT_MUTED),
                (true, true) => (texts.status_sound_changed, ACCENT_STRONG),
                (true, false) => (texts.status_own_sound, TEXT_MUTED),
            };
            sound_box.label(RichText::new(status_text).size(12.0).color(status_color));
            sound_box.horizontal(|sound_buttons| {
                let can_save = !has_own_sound || has_unsaved_change;
                let save_button = small_button(texts.save_sound_to_song, has_unsaved_change);
                if sound_buttons.add_enabled(can_save, save_button).clicked() {
                    controller.save_sound_to_song(song_index);
                }
                if has_own_sound && sound_buttons.add(small_button(texts.clear_own_sound, false)).clicked() {
                    controller.clear_song_sound(song_index);
                }
            });
        },
    );
    true
}

struct SongRowState {
    song_number: usize,
    is_current: bool,
    is_sounding: bool,
}

fn show_song_row(
    ui: &mut Ui,
    setlist_song: &SetlistSong,
    song_row_state: &SongRowState,
    flat_sign: &str,
    language: Language,
) -> egui::Response {
    let (row_rect, row_response) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), SONG_ROW_HEIGHT), Sense::click());
    let key_name = song_key_name(setlist_song, flat_sign);
    let accessible_name = format!("{}. {}, {key_name}", song_row_state.song_number, setlist_song.title);
    row_response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, true, song_row_state.is_current, accessible_name.clone())
    });

    let painter = ui.painter();
    let corner_radius = CornerRadius::same(10);
    let fill_color = if song_row_state.is_sounding {
        Color32::from_rgb(46, 38, 28)
    } else if song_row_state.is_current || row_response.hovered() {
        SURFACE_RAISED
    } else {
        Color32::TRANSPARENT
    };
    let border_stroke = if song_row_state.is_sounding {
        Stroke::new(1.5, ACCENT)
    } else if song_row_state.is_current {
        Stroke::new(1.0, BORDER_STRONG)
    } else {
        Stroke::NONE
    };
    painter.rect(row_rect, corner_radius, fill_color, border_stroke, StrokeKind::Inside);
    if row_response.has_focus() {
        painter.rect_stroke(row_rect.expand(2.0), corner_radius, Stroke::new(2.0, ACCENT), StrokeKind::Outside);
    }

    let text_center_y = row_rect.center().y;
    let number_left = row_rect.left() + 12.0;
    painter.text(
        egui::pos2(number_left, text_center_y),
        Align2::LEFT_CENTER,
        song_row_state.song_number.to_string(),
        FontId::proportional(13.0),
        TEXT_MUTED,
    );
    let key_color = if song_row_state.is_sounding { ACCENT_STRONG } else { TEXT };
    let key_rect = painter.text(
        egui::pos2(row_rect.right() - 14.0, text_center_y),
        Align2::RIGHT_CENTER,
        &key_name,
        emphasis_font(16.0),
        key_color,
    );
    let title_right = match &setlist_song.sound {
        Some(song_sound) => {
            let preset_rect = painter.text(
                egui::pos2(key_rect.left() - 10.0, text_center_y),
                Align2::RIGHT_CENTER,
                song_sound.sound_preset.label(language),
                FontId::proportional(12.0),
                TEXT_MUTED,
            );
            preset_rect.left()
        }
        None => key_rect.left(),
    };
    let title_left = number_left + 26.0;
    let title_width = (title_right - 12.0 - title_left).max(0.0);
    let mut title_layout = egui::text::LayoutJob::simple_singleline(
        setlist_song.title.clone(),
        FontId::proportional(15.0),
        if song_row_state.is_sounding { ACCENT_STRONG } else { TEXT },
    );
    title_layout.wrap = egui::text::TextWrapping::truncate_at_width(title_width);
    let title_galley = painter.layout_job(title_layout);
    let title_position = egui::pos2(title_left, text_center_y - title_galley.size().y / 2.0);
    painter.galley(title_position, title_galley, TEXT);
    row_response
}

enum SongEdit {
    Update(SetlistSong),
    MoveUp,
    MoveDown,
    Remove,
    SaveSound,
    ClearSound,
}

fn show_setlist_editor(
    ui: &mut Ui,
    controller: &mut PadController,
    setlist_editor: &mut SetlistEditorState,
    flat_sign: &str,
) {
    let language = controller.language();
    let texts = language.texts();
    field_label(ui, texts.setlist_name);
    let mut setlist_name = controller.settings().active_setlist().name.clone();
    let name_response = ui.add(
        TextEdit::singleline(&mut setlist_name)
            .id_salt(("setlist_name", controller.settings().active_setlist_index))
            .desired_width(f32::INFINITY)
            .char_limit(60),
    );
    name_for_screen_readers(&name_response, egui::Role::TextInput, texts.setlist_name);
    if name_response.changed() {
        controller.rename_active_setlist(setlist_name);
    }
    ui.add_space(6.0);

    // One edit per frame is applied after the loop, so indexes never refer to a song that just moved.
    let setlist_songs = controller.settings().active_setlist().songs.clone();
    let mut pending_song_edit: Option<(usize, SongEdit)> = None;
    for (song_index, setlist_song) in setlist_songs.iter().enumerate() {
        let song_position = SongPosition { song_index, song_count: setlist_songs.len() };
        if let Some(song_edit) = show_song_editor(ui, song_position, setlist_song, flat_sign, language) {
            pending_song_edit.get_or_insert((song_index, song_edit));
        }
    }
    match pending_song_edit {
        Some((song_index, SongEdit::Update(updated_song))) => controller.update_song(song_index, updated_song),
        Some((song_index, SongEdit::MoveUp)) => controller.move_song(song_index, false),
        Some((song_index, SongEdit::MoveDown)) => controller.move_song(song_index, true),
        Some((song_index, SongEdit::Remove)) => controller.remove_song(song_index),
        Some((song_index, SongEdit::SaveSound)) => controller.save_sound_to_song(song_index),
        Some((song_index, SongEdit::ClearSound)) => controller.clear_song_sound(song_index),
        None => {}
    }

    let add_song_button = small_button(texts.add_song, true).min_size(Vec2::new(ui.available_width(), 32.0));
    if ui.add(add_song_button).clicked() {
        controller.add_song();
    }
    ui.label(RichText::new(texts.new_song_hint).size(12.0).color(TEXT_MUTED));
    ui.add_space(10.0);

    ui.horizontal(|setlist_buttons| {
        if setlist_buttons.add(small_button(texts.new_setlist, false)).clicked() {
            controller.add_setlist();
            setlist_editor.is_confirming_deletion = false;
        }
        if controller.settings().setlists.len() > 1 {
            let delete_text =
                if setlist_editor.is_confirming_deletion { texts.confirm_delete } else { texts.delete_setlist };
            let delete_button =
                small_button(delete_text, setlist_editor.is_confirming_deletion).min_size(Vec2::new(150.0, 28.0));
            if setlist_buttons.add(delete_button).clicked() {
                if setlist_editor.is_confirming_deletion {
                    controller.delete_active_setlist();
                }
                setlist_editor.is_confirming_deletion = !setlist_editor.is_confirming_deletion;
            }
        }
    });
}

#[derive(Clone, Copy)]
struct SongPosition {
    song_index: usize,
    song_count: usize,
}

fn show_song_editor(
    ui: &mut Ui,
    song_position: SongPosition,
    setlist_song: &SetlistSong,
    flat_sign: &str,
    language: Language,
) -> Option<SongEdit> {
    let SongPosition { song_index, song_count } = song_position;
    let texts = language.texts();
    let mut song_edit = None;
    let mut edited_song = setlist_song.clone();
    Frame::new().fill(BACKGROUND).corner_radius(CornerRadius::same(10)).inner_margin(Margin::same(8)).show(
        ui,
        |song_frame| {
            song_frame.set_width(song_frame.available_width());
            // Buttons are placed from the right at whatever width they need; the title takes exactly what is left,
            // so the row can never grow wider than the panel.
            song_frame.allocate_ui_with_layout(
                Vec2::new(song_frame.available_width(), 30.0),
                Layout::right_to_left(Align::Center),
                |title_row| {
                    let icon_button_size = Vec2::new(28.0, 28.0);
                    if title_row.add(small_button("✕", false).min_size(icon_button_size)).clicked() {
                        song_edit = Some(SongEdit::Remove);
                    }
                    let can_move_down = song_index + 1 < song_count;
                    if title_row
                        .add_enabled(can_move_down, small_button("▼", false).min_size(icon_button_size))
                        .clicked()
                    {
                        song_edit = Some(SongEdit::MoveDown);
                    }
                    if title_row
                        .add_enabled(song_index > 0, small_button("▲", false).min_size(icon_button_size))
                        .clicked()
                    {
                        song_edit = Some(SongEdit::MoveUp);
                    }
                    let title_response = title_row.add(
                        TextEdit::singleline(&mut edited_song.title)
                            .id_salt(("song_title", song_index))
                            .desired_width(title_row.available_width())
                            .char_limit(60),
                    );
                    name_for_screen_readers(&title_response, egui::Role::TextInput, texts.song_title);
                },
            );
            song_frame.horizontal(|chord_row| {
                let key_choice_width = 84.0;
                let song_key_response = ComboBox::from_id_salt(("song_key", song_index))
                    .width(key_choice_width)
                    .selected_text(key_display_name(KEY_LABELS[usize::from(edited_song.pitch_class)].0, flat_sign))
                    .show_ui(chord_row, |options_ui| {
                        for pitch_class in 0..KEY_COUNT {
                            let key_name = key_display_name(KEY_LABELS[usize::from(pitch_class)].0, flat_sign);
                            options_ui.selectable_value(&mut edited_song.pitch_class, pitch_class, key_name);
                        }
                    });
                name_for_screen_readers(&song_key_response.response, egui::Role::ComboBox, texts.key);
                let song_voicing_response = ComboBox::from_id_salt(("song_voicing", song_index))
                    .width(chord_row.available_width())
                    .selected_text(edited_song.chord_voicing.label(language))
                    .show_ui(chord_row, |options_ui| {
                        for chord_voicing in ChordVoicing::ALL {
                            let voicing_label = chord_voicing.label(language);
                            options_ui.selectable_value(&mut edited_song.chord_voicing, chord_voicing, voicing_label);
                        }
                    });
                name_for_screen_readers(&song_voicing_response.response, egui::Role::ComboBox, texts.chord);
            });
            song_frame.horizontal(|sound_row| {
                match &edited_song.sound {
                    Some(song_sound) => {
                        let sound_text = language.own_sound(song_sound.sound_preset.label(language));
                        sound_row
                            .label(RichText::new(sound_text).size(12.0).color(TEXT))
                            .on_hover_text(describe_song_sound(song_sound, language));
                    }
                    None => {
                        sound_row.label(RichText::new(texts.no_own_sound).size(12.0).color(TEXT_MUTED));
                    }
                }
                sound_row.with_layout(Layout::right_to_left(Align::Center), |sound_buttons| {
                    let compact_button_size = Vec2::new(0.0, 26.0);
                    if edited_song.sound.is_some()
                        && sound_buttons.add(small_button(texts.clear, false).min_size(compact_button_size)).clicked()
                    {
                        song_edit = Some(SongEdit::ClearSound);
                    }
                    let save_button = small_button(texts.save_current_sound, false).min_size(compact_button_size);
                    if sound_buttons.add(save_button).on_hover_text(texts.save_current_sound_tooltip).clicked() {
                        song_edit = Some(SongEdit::SaveSound);
                    }
                });
            });
        },
    );
    if song_edit.is_none() && edited_song != *setlist_song {
        song_edit = Some(SongEdit::Update(edited_song));
    }
    song_edit
}

// Sound and MIDI

fn show_sound_panel(ui: &mut Ui, controller: &mut PadController) {
    let language = controller.language();
    let texts = language.texts();
    panel_frame().show(ui, |panel_ui| {
        panel_ui.set_width(panel_ui.available_width());
        if show_song_sound_box(panel_ui, controller) {
            panel_ui.add_space(6.0);
        }

        field_label(panel_ui, texts.sound_preset);
        let preset_options = SoundPreset::ALL.map(|sound_preset| (sound_preset, sound_preset.label(language)));
        if let Some(chosen_preset) =
            show_segmented_control(panel_ui, &preset_options, controller.settings().sound_preset)
        {
            controller.select_sound_preset(chosen_preset);
        }
        panel_ui.add_space(6.0);

        field_label(panel_ui, texts.chord);
        let voicing_options = ChordVoicing::ALL.map(|chord_voicing| (chord_voicing, chord_voicing.label(language)));
        if let Some(chosen_voicing) =
            show_segmented_control(panel_ui, &voicing_options, controller.settings().chord_voicing)
        {
            controller.select_chord_voicing(chosen_voicing);
        }
        panel_ui.add_space(6.0);

        for slider_control in SliderControl::ALL {
            show_slider_row(panel_ui, controller, slider_control);
        }
        panel_ui.add_space(6.0);

        show_audio_output_choice(panel_ui, controller);
    });
}

fn show_segmented_control<OptionValue: Copy + PartialEq>(
    ui: &mut Ui,
    options: &[(OptionValue, &str)],
    selected_value: OptionValue,
) -> Option<OptionValue> {
    let mut chosen_value = None;
    Frame::new()
        .fill(BACKGROUND)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::same(3))
        .show(ui, |segment_frame| {
            segment_frame.horizontal(|segment_row| {
                segment_row.spacing_mut().item_spacing.x = 3.0;
                let segment_width =
                    (segment_row.available_width() - 3.0 * (options.len() - 1) as f32) / options.len() as f32;
                for (option_value, option_label) in options {
                    let is_selected = *option_value == selected_value;
                    let segment_text = RichText::new(*option_label).size(13.0).color(if is_selected {
                        ACCENT_STRONG
                    } else {
                        TEXT_MUTED
                    });
                    let segment_button = Button::selectable(is_selected, segment_text)
                        .fill(if is_selected { SURFACE_RAISED } else { Color32::TRANSPARENT })
                        .stroke(if is_selected { Stroke::new(1.0, BORDER_STRONG) } else { Stroke::NONE })
                        .corner_radius(CornerRadius::same(7))
                        .min_size(Vec2::new(segment_width, 30.0));
                    if segment_row.add(segment_button).clicked() {
                        chosen_value = Some(*option_value);
                    }
                }
            });
        });
    chosen_value
}

fn show_slider_row(ui: &mut Ui, controller: &mut PadController, slider_control: SliderControl) {
    let language = controller.language();
    let mut slider_value = controller.settings().slider_value(slider_control);
    ui.vertical(|slider_column| {
        slider_column.spacing_mut().item_spacing.y = 0.0;
        let label_response = slider_column
            .horizontal(|label_row| {
                let label_response = label_row.label(RichText::new(slider_control.label(language)).size(13.0));
                label_row.with_layout(Layout::right_to_left(Align::Center), |value_row| {
                    let value_text = slider_control.format_value(slider_value, language);
                    value_row.label(RichText::new(value_text).size(13.0).color(TEXT_MUTED));
                    // The knob waits until it reaches this value; showing where it is tells which way to turn.
                    if let Some(knob_position) = controller.knob_awaiting_pickup(slider_control) {
                        let pickup_text = language.knob_at(&slider_control.format_value(knob_position, language));
                        value_row.label(RichText::new(pickup_text).size(12.0).color(ACCENT_STRONG));
                    }
                });
                label_response
            })
            .inner;
        slider_column.spacing_mut().slider_width = slider_column.available_width();
        let slider_range = slider_control.range();
        let slider_response = slider_column
            .add(
                Slider::new(&mut slider_value, slider_range.minimum..=slider_range.maximum)
                    .step_by(f64::from(slider_range.step))
                    .show_value(false)
                    .trailing_fill(true),
            )
            .labelled_by(label_response.id);
        if slider_response.changed() {
            controller.set_slider_value(slider_control, slider_value);
        }
    });
}

fn show_audio_output_choice(ui: &mut Ui, controller: &mut PadController) {
    let language = controller.language();
    let texts = language.texts();
    field_label(ui, texts.audio_output);
    let chosen_output_name = controller.settings().audio_output_name.clone();
    let available_output_names = controller.audio_output_names().to_vec();
    let selected_text = match &chosen_output_name {
        None => texts.system_default.to_string(),
        Some(output_name) if available_output_names.contains(output_name) => output_name.clone(),
        Some(output_name) => language.not_connected(output_name),
    };
    let mut newly_chosen_output: Option<Option<String>> = None;
    let audio_output_response = ComboBox::from_id_salt("audio_output")
        .width(ui.available_width())
        .selected_text(selected_text)
        .truncate()
        .show_ui(ui, |options_ui| {
            if options_ui.selectable_label(chosen_output_name.is_none(), texts.system_default).clicked() {
                newly_chosen_output = Some(None);
            }
            for output_name in &available_output_names {
                let is_chosen = chosen_output_name.as_ref() == Some(output_name);
                if options_ui.selectable_label(is_chosen, output_name).clicked() {
                    newly_chosen_output = Some(Some(output_name.clone()));
                }
            }
        });
    name_for_screen_readers(&audio_output_response.response, egui::Role::ComboBox, texts.audio_output);
    if let Some(output_choice) = newly_chosen_output {
        controller.select_audio_output(output_choice);
    }

    let audio_status = controller.audio_status();
    let (status_text, status_color) = match (&audio_status.device_name, &audio_status.problem) {
        (Some(device_name), _) => {
            (language.playing_through(device_name, audio_status.sample_rate as f32 / 1000.0), TEXT_MUTED)
        }
        (None, Some(problem)) => (language.no_sound_retrying(&problem.describe(language)), STOP_RED),
        (None, None) => (texts.audio_starting.to_string(), TEXT_MUTED),
    };
    ui.label(RichText::new(status_text).size(12.0).color(status_color));
}

fn show_midi_panel(
    ui: &mut Ui,
    controller: &mut PadController,
    controller_number_texts: &mut BTreeMap<MidiMappableControl, String>,
    flat_sign: &str,
) {
    let language = controller.language();
    let texts = language.texts();
    panel_frame().show(ui, |panel_ui| {
        panel_ui.set_width(panel_ui.available_width());

        show_midi_input_and_channel(panel_ui, controller);

        field_label(panel_ui, texts.notes);
        let current_note_mode = controller.settings().note_mode;
        let note_mode_response = ComboBox::from_id_salt("note_mode")
            .width(panel_ui.available_width())
            .selected_text(current_note_mode.label(language))
            .show_ui(panel_ui, |options_ui| {
                for note_mode in NoteMode::ALL {
                    let note_mode_label = note_mode.label(language);
                    if options_ui.selectable_label(note_mode == current_note_mode, note_mode_label).clicked() {
                        controller.select_note_mode(note_mode);
                    }
                }
            });
        name_for_screen_readers(&note_mode_response.response, egui::Role::ComboBox, texts.notes);
        panel_ui.add_space(6.0);

        show_mapping_grid(panel_ui, controller, controller_number_texts);
        panel_ui.add_space(6.0);
        show_key_learning(panel_ui, controller, flat_sign);
        panel_ui.add_space(4.0);

        panel_ui.label(RichText::new(texts.midi_help).size(12.0).color(TEXT_MUTED));

        Frame::new().fill(BACKGROUND).corner_radius(CornerRadius::same(10)).inner_margin(Margin::same(12)).show(
            panel_ui,
            |monitor_ui| {
                monitor_ui.set_width(monitor_ui.available_width());
                field_label(monitor_ui, texts.last_midi_message);
                let monitor_text = match controller.last_midi_activity() {
                    Some(midi_activity) if midi_activity.is_on_listened_channel => midi_activity.description.clone(),
                    Some(midi_activity) => language.ignored_other_channel(&midi_activity.description),
                    None => "–".to_string(),
                };
                monitor_ui.label(RichText::new(monitor_text).size(13.0));
            },
        );
    });
}

fn show_midi_input_and_channel(ui: &mut Ui, controller: &mut PadController) {
    let language = controller.language();
    let texts = language.texts();
    let chosen_input_name = controller.settings().midi_input_name.clone();
    let midi_inputs = controller.midi_inputs().to_vec();
    let chosen_channel = controller.settings().midi_channel;
    let channel_width = 96.0;
    let input_width = ui.available_width() - channel_width - ui.spacing().item_spacing.x;

    ui.horizontal(|labels_row| {
        // The input label takes the full width of the input choice, so "Channel" lines up above its own choice.
        labels_row.allocate_ui(Vec2::new(input_width, 16.0), |input_label_ui| {
            input_label_ui.set_min_width(input_width);
            field_label(input_label_ui, texts.midi_input)
        });
        field_label(labels_row, texts.midi_channel);
    });
    ui.horizontal(|choices_row| {
        let selected_input_text = match &chosen_input_name {
            None => texts.all_inputs.to_string(),
            Some(input_name) if midi_inputs.iter().any(|midi_input| &midi_input.name == input_name) => {
                input_name.clone()
            }
            Some(input_name) => language.not_connected(input_name),
        };
        show_within_width(choices_row, input_width, |input_ui| {
            let midi_input_response = ComboBox::from_id_salt("midi_input")
                .width(input_width)
                .selected_text(selected_input_text)
                .truncate()
                .show_ui(input_ui, |options_ui| {
                    if options_ui.selectable_label(chosen_input_name.is_none(), texts.all_inputs).clicked() {
                        controller.select_midi_input(None);
                    }
                    for midi_input in &midi_inputs {
                        let option_text = if midi_input.is_connected {
                            midi_input.name.clone()
                        } else {
                            language.in_use_by_other_program(&midi_input.name)
                        };
                        let is_chosen = chosen_input_name.as_ref() == Some(&midi_input.name);
                        if options_ui.selectable_label(is_chosen, option_text).clicked() {
                            controller.select_midi_input(Some(midi_input.name.clone()));
                        }
                    }
                });
            name_for_screen_readers(&midi_input_response.response, egui::Role::ComboBox, texts.midi_input);
        });

        let selected_channel_text =
            chosen_channel.map_or_else(|| texts.all_channels.to_string(), |channel| channel.to_string());
        let midi_channel_response = ComboBox::from_id_salt("midi_channel")
            .width(channel_width)
            .selected_text(selected_channel_text)
            .show_ui(choices_row, |options_ui| {
                if options_ui.selectable_label(chosen_channel.is_none(), texts.all_channels).clicked() {
                    controller.select_midi_channel(None);
                }
                for channel_number in 1..=16u8 {
                    if options_ui
                        .selectable_label(chosen_channel == Some(channel_number), channel_number.to_string())
                        .clicked()
                    {
                        controller.select_midi_channel(Some(channel_number));
                    }
                }
            });
        name_for_screen_readers(&midi_channel_response.response, egui::Role::ComboBox, texts.midi_channel);
    });
    ui.add_space(6.0);
}

/// A regular button uses the theme, so it has hover feedback and only looks dimmed when it is really disabled.
fn small_button(button_text: &str, is_highlighted: bool) -> Button<'_> {
    let minimum_size = Vec2::new(104.0, 28.0);
    if is_highlighted {
        Button::new(RichText::new(button_text).size(12.0).color(ACCENT_STRONG))
            .fill(ACCENT_SOFT)
            .stroke(Stroke::new(1.0, ACCENT))
            .min_size(minimum_size)
    } else {
        Button::new(RichText::new(button_text).size(12.0)).min_size(minimum_size)
    }
}

/// For controllers that only send CC, such as button rows and foot controllers.
fn show_key_learning(ui: &mut Ui, controller: &mut PadController, flat_sign: &str) {
    let language = controller.language();
    let texts = language.texts();
    field_label(ui, texts.keys_via_cc);
    match controller.learning_control() {
        Some(MidiMappableControl::Key(pitch_class)) => {
            let key_name = key_display_name(KEY_LABELS[usize::from(pitch_class)].0, flat_sign);
            let learning_text = language.press_button_for_key(&key_name, pitch_class + 1, KEY_COUNT);
            ui.label(RichText::new(learning_text).size(13.0).color(ACCENT_STRONG));
            ui.horizontal(|learning_buttons| {
                if learning_buttons.add(small_button(texts.skip, false)).clicked() {
                    controller.skip_learning_key();
                }
                if learning_buttons.add(small_button(texts.done, true)).clicked() {
                    controller.cancel_learning();
                }
            });
        }
        _ => {
            let learned_key_count =
                (0..KEY_COUNT).filter(|pitch_class| controller.key_controller_number(*pitch_class).is_some()).count();
            let summary_text = if learned_key_count == 0 {
                texts.keys_not_linked.to_string()
            } else {
                language.keys_linked(learned_key_count, KEY_COUNT)
            };
            ui.label(RichText::new(summary_text).size(12.0).color(TEXT_MUTED));
            ui.horizontal(|learning_buttons| {
                if learning_buttons.add(small_button(texts.learn_twelve_buttons, false)).clicked() {
                    controller.start_key_learning();
                }
                if learned_key_count > 0 && learning_buttons.add(small_button(texts.clear, false)).clicked() {
                    controller.clear_key_controller_numbers();
                }
            });
        }
    }
}

fn show_mapping_grid(
    ui: &mut Ui,
    controller: &mut PadController,
    controller_number_texts: &mut BTreeMap<MidiMappableControl, String>,
) {
    let language = controller.language();
    let texts = language.texts();
    egui::Grid::new("controller_mapping").num_columns(3).spacing(Vec2::new(8.0, 6.0)).show(ui, |mapping_grid| {
        field_label(mapping_grid, texts.control);
        field_label(mapping_grid, "CC");
        mapping_grid.label("");
        mapping_grid.end_row();

        for mappable_control in MidiMappableControl::mapping_table_controls() {
            let label_response = mapping_grid.label(RichText::new(mappable_control.label(language)).size(13.0));

            let assigned_number = controller.settings().controller_numbers.get(&mappable_control).copied();
            let typed_text = controller_number_texts.entry(mappable_control).or_default();
            let number_response =
                mapping_grid.add(TextEdit::singleline(typed_text).desired_width(56.0).char_limit(3).hint_text("–"));
            let number_response = number_response.labelled_by(label_response.id);
            if number_response.lost_focus() {
                match typed_text.trim().parse::<u8>() {
                    Ok(typed_number) => controller.assign_controller_number(mappable_control, typed_number),
                    Err(_) if typed_text.trim().is_empty() => controller.clear_controller_number(mappable_control),
                    Err(_) => {}
                }
            }
            if !number_response.has_focus() {
                *typed_text =
                    assigned_number.map(|controller_number| controller_number.to_string()).unwrap_or_default();
            }

            let is_learning = controller.learning_control() == Some(mappable_control);
            let learn_button = small_button(if is_learning { texts.waiting_for_cc } else { texts.learn }, is_learning);
            if mapping_grid.add(learn_button).clicked() {
                controller.toggle_learning(mappable_control);
            }
            mapping_grid.end_row();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::controller::{AudioStatus, MidiInputState};
    use crate::settings::{Setlist, SongSound};
    use egui_kittest::Harness;

    fn controller_with_long_setlist() -> PadController {
        let mut settings = Settings::default();
        settings.setlists[0] = Setlist {
            name: "Sunday morning service with a very long setlist name".to_string(),
            songs: vec![
                SetlistSong { title: "Test".to_string(), ..SetlistSong::default() },
                SetlistSong {
                    title: "A song with a title that is far too long for the panel".to_string(),
                    pitch_class: 10,
                    chord_voicing: ChordVoicing::Sus2,
                    sound: Some(SongSound::default()),
                },
                SetlistSong { title: "@".to_string(), pitch_class: 9, ..SetlistSong::default() },
            ],
        };
        PadController::new(settings, Arc::new(Mutex::new(SynthTarget::default())))
    }

    /// Lays out one side panel tab without a window, styled like the app, and returns
    /// how many points its content sticks out past the right edge of the panel.
    fn side_panel_overflow(mut show_tab: impl FnMut(&mut Ui, &mut PadController)) -> f32 {
        let egui_context = egui::Context::default();
        apply_theme(&egui_context);
        install_fonts(&egui_context);
        let mut controller = controller_with_long_setlist();
        let raw_input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(900.0, 2400.0))),
            ..Default::default()
        };
        let mut overflow = 0.0;
        // The first passes measure text and widgets; the last one is laid out as on screen.
        for _ in 0..3 {
            let mut frame_output = egui_context.run_ui(raw_input.clone(), |root_ui| {
                egui::Panel::right("side_panels")
                    .exact_size(SIDE_PANEL_WIDTH)
                    .resizable(false)
                    .frame(Frame::new().inner_margin(Margin { left: 0, right: 16, top: 0, bottom: 16 }))
                    .show(root_ui, |side_ui| {
                        let allowed_right = side_ui.max_rect().right();
                        show_tab(side_ui, &mut controller);
                        overflow = (side_ui.min_rect().right() - allowed_right).max(0.0);
                    });
            });
            // There is no renderer to upload the font textures to.
            frame_output.textures_delta.clear();
        }
        overflow
    }

    #[test]
    fn the_overflow_measurement_catches_a_widget_that_is_too_wide() {
        let overflow = side_panel_overflow(|side_ui, _| {
            side_ui.add_sized(Vec2::new(SIDE_PANEL_WIDTH + 40.0, 30.0), Button::new("too wide"));
        });
        assert!(overflow > 20.0, "overflow not detected: {overflow}");
    }

    #[test]
    fn the_setlist_editor_fits_in_the_side_panel() {
        let overflow = side_panel_overflow(|side_ui, controller| {
            let mut setlist_editor = SetlistEditorState { is_editing: true, is_confirming_deletion: false };
            show_setlist_panel(side_ui, controller, &mut setlist_editor, "♭");
        });
        assert!(overflow < 0.5, "setlist editor sticks out {overflow} points");
    }

    #[test]
    fn the_song_list_fits_in_the_side_panel() {
        let overflow = side_panel_overflow(|side_ui, controller| {
            controller.play_song(1);
            show_setlist_panel(side_ui, controller, &mut SetlistEditorState::default(), "♭");
        });
        assert!(overflow < 0.5, "song list sticks out {overflow} points");
    }

    #[test]
    fn the_sound_and_midi_tabs_fit_in_the_side_panel() {
        let sound_overflow = side_panel_overflow(|side_ui, controller| {
            controller.play_song(1);
            show_sound_panel(side_ui, controller);
        });
        assert!(sound_overflow < 0.5, "sound tab sticks out {sound_overflow} points");
        let midi_overflow = side_panel_overflow(|side_ui, controller| {
            show_midi_panel(side_ui, controller, &mut BTreeMap::new(), "♭");
        });
        assert!(midi_overflow < 0.5, "MIDI tab sticks out {midi_overflow} points");
    }

    struct ScreenshotState {
        controller: PadController,
        window_state: WindowState,
    }

    /// A believable service: a setlist, a connected controller and an audio interface.
    fn demo_controller(language: Language) -> PadController {
        let mut settings = Settings { language: Some(language), ..Settings::default() };
        let bright_sound = SongSound { sound_preset: SoundPreset::Bright, ..SongSound::default() };
        let soft_sound = SongSound { sound_preset: SoundPreset::Soft, ..SongSound::default() };
        let demo_song = |title: &str, pitch_class: u8, chord_voicing: ChordVoicing, sound: Option<SongSound>| {
            SetlistSong { title: title.to_string(), pitch_class, chord_voicing, sound }
        };
        settings.setlists[0] = Setlist {
            name: "Sunday Morning".to_string(),
            songs: vec![
                demo_song("Call to Worship", 7, ChordVoicing::Open, None),
                demo_song("Way Maker", 4, ChordVoicing::Major, Some(bright_sound)),
                demo_song("Oceans", 2, ChordVoicing::Open, None),
                demo_song("Communion", 9, ChordVoicing::Minor, Some(soft_sound)),
                demo_song("Benediction", 10, ChordVoicing::Sus2, None),
            ],
        };
        settings.controller_numbers.extend([
            (MidiMappableControl::Play, 41),
            (MidiMappableControl::Stop, 42),
            (MidiMappableControl::PreviousSong, 43),
            (MidiMappableControl::NextSong, 44),
        ]);
        let mut controller = PadController::new(settings, Arc::new(Mutex::new(SynthTarget::default())));
        controller.update_midi_inputs(vec![MidiInputState { name: "nanoKONTROL2".to_string(), is_connected: true }]);
        controller.update_audio_state(
            AudioStatus { device_name: Some("Speakers".to_string()), sample_rate: 48_000, problem: None },
            vec!["Speakers".to_string()],
        );
        controller
    }

    /// Draws the real window without audio or MIDI and saves it as a PNG in docs/images.
    fn save_screenshot(
        screenshot_name: &str,
        language: Language,
        prepare_scene: impl FnOnce(&mut PadController, &mut WindowState),
    ) {
        let mut controller = demo_controller(language);
        let mut window_state = WindowState::new(FLAT_SIGN_FALLBACK);
        prepare_scene(&mut controller, &mut window_state);
        let mut harness = Harness::<ScreenshotState>::builder()
            .with_size(Vec2::new(1180.0, 780.0))
            .with_pixels_per_point(1.5)
            .with_theme(egui::Theme::Dark)
            // The harness draws a first frame while building, so the app's fonts must already be there.
            .with_context_setup(|egui_context| {
                apply_theme(egui_context);
                install_fonts(egui_context);
            })
            .wgpu()
            .build_ui_state(
                |ui, screenshot_state: &mut ScreenshotState| {
                    show_main_window(ui, &mut screenshot_state.controller, &mut screenshot_state.window_state);
                },
                ScreenshotState { controller, window_state },
            );
        harness.state_mut().window_state.flat_sign = install_fonts(&harness.ctx);
        // A few passes let egui measure text and settle sizes, as on screen after the first frames.
        for _ in 0..6 {
            harness.step();
        }
        let screenshot = harness.render().expect("the window renders");
        let screenshot_directory = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("docs").join("images");
        std::fs::create_dir_all(&screenshot_directory).expect("docs/images exists");
        screenshot.save(screenshot_directory.join(screenshot_name)).expect("screenshot saved");
    }

    /// Regenerates the README screenshots: `cargo test --release --lib readme_screenshots -- --ignored`.
    #[test]
    #[ignore = "writes the README screenshots to docs/images"]
    fn readme_screenshots() {
        let play_way_maker = |controller: &mut PadController| {
            // The brightness knob sits at 80% and controls the sound until the song brings its own.
            controller.handle_midi_message("nanoKONTROL2", &[0xB0, 74, 0]);
            controller.handle_midi_message("nanoKONTROL2", &[0xB0, 74, 102]);
            controller.play_song(1);
        };
        save_screenshot("main-window.png", Language::English, |controller, _| play_way_maker(controller));
        save_screenshot("main-window-dutch.png", Language::Dutch, |controller, _| play_way_maker(controller));
        save_screenshot("setlist-editor.png", Language::English, |controller, window_state| {
            play_way_maker(controller);
            window_state.setlist_editor.is_editing = true;
        });
        save_screenshot("sound-tab.png", Language::English, |controller, window_state| {
            play_way_maker(controller);
            controller.set_slider_value(SliderControl::Reverb, 75.0);
            window_state.side_panel_tab = SidePanelTab::Sound;
        });
        save_screenshot("midi-tab.png", Language::English, |controller, window_state| {
            play_way_maker(controller);
            window_state.side_panel_tab = SidePanelTab::Midi;
        });
    }
}
