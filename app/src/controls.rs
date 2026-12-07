use crate::{locale::tr, midi, model::{self, ShortcutBinding, Switcher}};
use eframe::egui::{self, Event, Key, Modifiers};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
enum State {
    #[default]
    Program,
    Preview,
    Recording,
    Streaming,
    MultiCorder,
    ReplayRecording,
    Overlay,
    FadeToBlack,
}

impl State {
    const ALL: [Self; 8] = [Self::Program, Self::Preview, Self::Recording, Self::Streaming,
        Self::MultiCorder, Self::ReplayRecording, Self::Overlay, Self::FadeToBlack];

    fn label(self) -> &'static str {
        match self {
            Self::Program => "Program", Self::Preview => "Preview", Self::Recording => "Recording",
            Self::Streaming => "Streaming", Self::MultiCorder => "MultiCorder",
            Self::ReplayRecording => "Replay recording", Self::Overlay => "Overlay",
            Self::FadeToBlack => "Fade to black",
        }
    }
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Feedback {
    device: String,
    channel: u8,
    number: u8,
    controller: bool,
    on: u8,
    off: u8,
    state: State,
    target: usize,
    disabled: bool,
}

impl Default for Feedback {
    fn default() -> Self {
        Self { device: String::new(), channel: 1, number: 0, controller: false,
            on: 127, off: 0, state: State::Program, target: 1, disabled: false }
    }
}

impl Feedback {
    fn active(&self, s: &Switcher) -> bool {
        let target = self.target.checked_sub(1);
        let input = || target.and_then(|index| s.inputs.get(index)).map(|input| input.id);
        match self.state {
            State::Program => input().is_some_and(|id| s.tally_contains(s.output, id)),
            State::Preview => input().is_some_and(|id| s.tally_contains(s.preview, id)),
            State::Recording => s.rec.is_some(),
            State::Streaming => s.stream_active.contains(&true),
            State::MultiCorder => s.multicorder.is_some(),
            State::ReplayRecording => s.replay_arm,
            State::Overlay => target.and_then(|index| s.overlays.get(index)).is_some_and(|overlay| overlay.on),
            State::FadeToBlack => s.ftb_on,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Learn { Key(usize), Midi(usize) }

struct Output {
    port: midi::Output,
    sent: BTreeMap<[u8; 2], (u8, u8)>,
}

impl Drop for Output {
    fn drop(&mut self) {
        for (&[status, number], &(_, off)) in &self.sent {
            let _ = self.port.send([status, number, off]);
        }
    }
}

#[derive(Default)]
pub struct Controls {
    input: Option<midi::Input>,
    selection: Vec<usize>,
    input_devices: Vec<midi::DeviceInfo>,
    output_devices: Vec<midi::DeviceInfo>,
    outputs: BTreeMap<String, Output>,
    enumerated: bool,
    output_retry: BTreeMap<String, std::time::Instant>,
    function_filter: String,
    /// The shortcut open in the editor window, by position in the list.
    editing: Option<usize>,
    editor_category: String,
    midi_window: bool,
    shortcut_filter: String,
    category_filter: String,
    learn: Option<Learn>,
    draft: Option<ShortcutBinding>,
    is_new: bool,
    test_action: Option<ShortcutBinding>,
    import: Option<String>,
    status: String,
}

fn device_key(devices: &[midi::DeviceInfo], index: usize) -> String {
    let Some(device) = devices.iter().find(|d| d.index == index) else { return String::new() };
    if devices.iter().filter(|d| d.name == device.name).count() == 1 { return device.name.clone(); }
    let ordinal = devices.iter().take_while(|d| d.index != index).filter(|d| d.name == device.name).count() + 1;
    format!("{} ({ordinal})", device.name)
}

fn conflicts(binding: &ShortcutBinding, rows: &[ShortcutBinding], skip: Option<usize>) -> Vec<String> {
    if binding.disabled { return Vec::new(); }
    rows.iter().enumerate().filter(|(i, other)| Some(*i) != skip && !other.disabled)
        .filter_map(|(_, other)| {
            let key = !binding.key.is_empty() && binding.key.eq_ignore_ascii_case(&other.key);
            let midi = binding.has_midi() && other.has_midi()
                && (binding.midi_device.is_empty() || other.midi_device.is_empty() || binding.midi_device == other.midi_device)
                && binding.midi_channel == other.midi_channel && binding.midi_kind == other.midi_kind
                && binding.midi_note == other.midi_note
                && (!binding.midi_value_enabled || !other.midi_value_enabled || binding.midi_value == other.midi_value);
            (key || midi).then(|| format!("{} also triggers {}. Both actions will run.",
                if key { "This key" } else { "This MIDI control" }, other.action))
        }).collect()
}

/// Common actions use named destinations; every other command remains editable verbatim.
fn guided_action(ui: &mut egui::Ui, action: &mut String, s: &Switcher) {
    const ACTIONS: &[(&str, &str, bool, bool)] = &[
        ("Preview", "Preview", true, false), ("Cut", "Cut", true, false),
        ("Fade", "Fade", true, true), ("Play / pause", "PlayPause", true, false),
        ("Restart", "Restart", true, false), ("Audio on", "AudioOn", true, false),
        ("Audio off", "AudioOff", true, false), ("Input volume", "Volume", true, true),
        ("Master volume", "MasterVolume", false, true),
        ("Send audio to bus", "AudioBusOn", true, false),
        ("Remove audio from bus", "AudioBusOff", true, false),
        ("Toggle audio bus", "AudioBus", true, false),
        ("Solo", "SoloOn", true, false),
        ("Replay play", "ReplayPlay", false, false),
        ("Replay pause", "ReplayPause", false, false),
        ("Replay play selected", "ReplayPlaySelectedEvent", false, false),
        ("Replay play selected to output", "ReplayPlaySelectedEventToOutput", false, false),
        ("Replay speed", "ReplaySetSpeed", false, true),
        ("Replay camera", "ReplaySelectCamera", false, true),
        ("Start recording", "StartRecording", false, false),
        ("Stop recording", "StopRecording", false, false),
        ("Start streaming", "StartStreaming", false, false),
        ("Stop streaming", "StopStreaming", false, false),
        ("Replay mark in", "ReplayMarkIn", false, false),
        ("Replay mark out", "ReplayMarkOut", false, false),
        ("Replay play last", "ReplayPlayLast", false, false),
    ];
    let parts: Vec<_> = action.split_whitespace().map(str::to_owned).collect();
    let current = parts.first().map(String::as_str).unwrap_or("");
    let mut picked = current.to_owned();
    egui::ComboBox::from_id_salt("guided-action").selected_text(
        tr(ui, ACTIONS.iter().find(|a| a.1 == current).map_or("Custom command", |a| a.0))
    ).show_ui(ui, |ui| {
        for &(label, command, _, _) in ACTIONS { ui.selectable_value(&mut picked, command.to_owned(), tr(ui, label)); }
    });
    let Some(&(_, _, has_input, has_value)) = ACTIONS.iter().find(|a| a.1 == picked) else { return };
    let changed = picked != current;
    let mut target = if changed { "1".into() } else { parts.get(1).cloned().unwrap_or("1".into()) };
    let mut value = if changed { if picked == "Fade" { "500" } else if picked == "ReplaySelectCamera" { "1" } else { "80" }.into() }
        else { parts.get(if has_input { 2 } else { 1 }).cloned().unwrap_or("80".into()) };
    let mut dirty = changed;
    if has_input {
        ui.label(tr(ui, "Input"));
        let label = s.inputs.iter().enumerate().find(|(i, input)| target == (i + 1).to_string() || target == format!("@{}", input.id))
            .map(|(i, input)| format!("{} · {}", i + 1, input.title)).unwrap_or_else(|| target.clone());
        egui::ComboBox::from_id_salt("guided-target").selected_text(label).show_ui(ui, |ui| {
            for (i, input) in s.inputs.iter().enumerate() {
                dirty |= ui.selectable_value(&mut target, format!("@{}", input.id),
                    format!("{} · {}", i + 1, input.title)).changed();
            }
        });
    }
    if has_value {
        ui.label(tr(ui, if picked == "Fade" { "Duration (ms)" } else if picked == "ReplaySelectCamera" { "Camera (1–8)" } else { "Value (0–100)" }));
        dirty |= ui.text_edit_singleline(&mut value).changed();
        if picked != "Fade" && picked != "ReplaySelectCamera" {
            let mut continuous = value == "{value}";
            if ui.checkbox(&mut continuous, tr(ui, "Follow MIDI fader / knob")).changed() {
                value = if continuous { "{value}" } else { "80" }.into();
                dirty = true;
            }
        }
    }
    let is_bus = matches!(picked.as_str(), "AudioBusOn" | "AudioBusOff" | "AudioBus");
    let mut bus = if changed { "M".into() } else { parts.get(2).cloned().unwrap_or("M".into()) };
    if is_bus {
        ui.label(tr(ui, "Audio bus"));
        egui::ComboBox::from_id_salt("guided-audio-bus").selected_text(&bus).show_ui(ui, |ui| {
            for name in ["M", "A", "B", "C", "D", "E", "F", "G"] {
                dirty |= ui.selectable_value(&mut bus, name.to_owned(), if name == "M" { "Master" } else { name }).changed();
            }
        });
    }
    if dirty {
        *action = picked;
        if has_input { action.push(' '); action.push_str(&target); }
        if is_bus { action.push(' '); action.push_str(&bus); }
        if has_value { action.push(' '); action.push_str(&value); }
    }
}

fn chord(key: Key, modifiers: Modifiers) -> String {
    let mut result = String::new();
    for (active, label) in [(modifiers.ctrl, "Ctrl+"), (modifiers.mac_cmd, "Cmd+"),
        (modifiers.alt, "Alt+"), (modifiers.shift, "Shift+")] {
        if active { result.push_str(label); }
    }
    result.push_str(key.name());
    result
}

fn execute_action(s: &mut Switcher, action: &str, replay_target: Option<usize>, now: f64) -> Result<(), String> {
    if action.to_ascii_lowercase().starts_with("replay") {
        if let Some(channel) = replay_target.filter(|&c| c <= 2) { s.replay_channel = channel; }
    }
    s.perform_action(action, now)
}

fn midi_action_from(binding: &ShortcutBinding, event: midi::Event, device: &str) -> Option<String> {
    if !binding.midi_device.is_empty() && binding.midi_device != device { return None; }
    midi_action(binding, event)
}

fn midi_action(binding: &ShortcutBinding, event: midi::Event) -> Option<String> {
    if binding.disabled || binding.midi_channel != event.channel + 1 || binding.midi_note != event.note
        || binding.midi_kind != event.kind || (binding.midi_value_enabled && binding.midi_value != event.value)
    {
        return None;
    }
    let percent = (u16::from(event.value) * 100 + 63) / 127;
    let delta = if event.value <= 63 { i16::from(event.value) } else { i16::from(event.value) - 128 };
    let mut action = binding.action.replace("{value}", &percent.to_string()).replace("{delta}", &delta.to_string());
    if binding.midi_value_type == 1 && action.eq_ignore_ascii_case("ReplayStep") {
        action = format!("ReplayStep {delta}");
    }
    Some(action)
}

impl Controls {
    fn refresh(&mut self) {
        self.input_devices = midi::devices();
        self.output_devices = midi::output_devices();
        self.enumerated = true;
        self.input = None;
        self.selection.clear();
        self.outputs.clear();
        self.output_retry.clear();
    }

    pub fn tick(&mut self, ctx: &egui::Context, s: &mut Switcher, now: f64) {
        if !self.enumerated { self.refresh(); }
        if !s.settings_open || s.cfg.page != 11 {
            self.learn = None;
            self.editing = None;
            self.draft = None;
            self.midi_window = false;
        }
        if s.cfg.midi_enabled {
            if self.input.is_none() {
                match midi::Input::new() {
                    Ok(input) => self.input = Some(input),
                    Err(error) => { self.status = error; s.cfg.midi_enabled = false; }
                }
            }
            if let Some(input) = &mut self.input {
                if self.selection != s.cfg.midi_devices {
                    input.set_devices(&s.cfg.midi_devices);
                    self.selection.clone_from(&s.cfg.midi_devices);
                }
            }
        } else {
            self.input = None;
            self.selection.clear();
        }

        let keys = ctx.input(|input| input.events.iter().filter_map(|event| match event {
            Event::Key { key, pressed: true, repeat: false, modifiers, .. } => Some((*key, *modifiers)),
            _ => None,
        }).collect::<Vec<_>>());
        let midi = self.input.as_mut().map_or_else(Vec::new, midi::Input::poll);
        if let Some(learn) = self.learn {
            if keys.iter().any(|(key, _)| *key == Key::Escape) {
                self.learn = None;
                return;
            }
            match learn {
                Learn::Key(index) => {
                    if let (Some(binding), Some(&(key, modifiers))) = (self.draft.as_mut().filter(|_| self.editing == Some(index)), keys.first()) {
                        binding.key = chord(key, modifiers);
                        self.learn = None;
                    }
                }
                Learn::Midi(index) => {
                    if let (Some(binding), Some(event)) = (self.draft.as_mut().filter(|_| self.editing == Some(index)), midi.first()) {
                        binding.midi_device = self.input_devices.iter().find(|d| Some(d.index) == event.device)
                            .map(|d| device_key(&self.input_devices, d.index)).unwrap_or_default();
                        binding.midi_channel = event.channel + 1;
                        binding.midi_kind = event.kind;
                        binding.midi_note = event.note;
                        binding.midi_value = event.value;
                        binding.midi_value_enabled = false;
                        self.learn = None;
                    }
                }
            }
            if self.learn.is_none() { self.status = crate::locale::text(ctx, "Control captured").to_string(); }
            return;
        }

        let mut actions = self.test_action.take().map(|b| (b.action, b.replay_target)).into_iter().collect::<Vec<_>>();
        if self.editing.is_none() && !ctx.wants_keyboard_input() {
            for (key, modifiers) in keys {
                let key = chord(key, modifiers);
                if (key == "Ctrl+S" || key == "Cmd+S")
                    && !s.cfg.shortcuts.iter().any(|binding| binding.key.eq_ignore_ascii_case(&key))
                {
                    actions.push(("SavePreset".into(), None));
                }
                actions.extend(s.cfg.shortcuts.iter()
                    .filter(|binding| !binding.disabled && binding.key.eq_ignore_ascii_case(&key))
                    .map(|binding| (binding.action.clone(), binding.replay_target)));
            }
        }
        for event in midi.into_iter().filter(|_| self.editing.is_none()) {
            let source = event.device.map(|index| device_key(&self.input_devices, index)).unwrap_or_default();
            actions.extend(s.cfg.shortcuts.iter().filter_map(|binding| midi_action_from(binding, event, &source).map(|action| (action, binding.replay_target))));
        }
        for (action, replay_target) in actions {
            if let Err(error) = execute_action(s, &action, replay_target, now) { s.notice(&error); }
        }
    }

    pub fn feedback(&mut self, s: &Switcher) {
        let devices: BTreeSet<_> = s.cfg.midi_feedback.iter().filter(|row| !row.disabled && !row.device.is_empty())
            .map(|row| row.device.as_str()).collect();
        self.outputs.retain(|name, _| s.cfg.midi_enabled && devices.contains(name.as_str()));
        if !s.cfg.midi_enabled { return; }
        self.output_retry.retain(|name, _| devices.contains(name.as_str()));
        for device in devices {
            if self.output_retry.get(device).is_some_and(|retry| std::time::Instant::now() < *retry) { continue; }
            let Some(index) = self.output_devices.iter().find(|item| item.name == device).map(|item| item.index) else { continue };
            if !self.outputs.contains_key(device) {
                match midi::Output::open(index) {
                    Ok(port) => { self.outputs.insert(device.to_owned(), Output { port, sent: BTreeMap::new() }); }
                    Err(error) => {
                        self.status = error;
                        self.output_retry.insert(device.to_owned(), std::time::Instant::now() + std::time::Duration::from_secs(2));
                        continue;
                    }
                }
            }
            let output = self.outputs.get_mut(device).unwrap();
            let wanted: BTreeMap<_, _> = s.cfg.midi_feedback.iter()
                .filter(|row| !row.disabled && row.device == device)
                .map(|row| {
                    let kind = if row.controller { midi::Kind::ControlChange } else { midi::Kind::NoteOn };
                    let [status, number, off] = midi::message(kind, row.channel.saturating_sub(1), row.number, row.off);
                    ([status, number], (if row.active(s) { row.on.min(127) } else { off }, off))
                }).collect();
            output.sent.retain(|&[status, number], &mut (_, off)| {
                if wanted.contains_key(&[status, number]) { return true; }
                let _ = output.port.send([status, number, off]);
                false
            });
            for (key @ [status, number], (value, off)) in wanted {
                if output.sent.get(&key).is_some_and(|&(previous, _)| previous == value) {
                    output.sent.insert(key, (value, off));
                    continue;
                }
                match output.port.send([status, number, value]) {
                    Ok(()) => { output.sent.insert(key, (value, off)); }
                    Err(error) => self.status = error,
                }
            }
        }
    }

    /// The Shortcuts page: the shortcuts that exist, a way to make new ones, and the MIDI devices.
    pub fn shortcuts(&mut self, ui: &mut egui::Ui, s: &mut Switcher) {
        ui.horizontal_wrapped(|ui| {
            crate::setting_toggle(ui, &mut s.cfg.midi_enabled, "Enable MIDI");
            if ui.button(tr(ui, "MIDI devices…")).clicked() { self.midi_window = true; }
            let total = self.input_devices.len();
            let used = s.cfg.midi_devices.iter().filter(|&&index| self.input_devices.iter().any(|device| device.index == index)).count();
            let summary = if !s.cfg.midi_enabled { "MIDI is off".to_owned() }
                else if total == 0 { "No MIDI device found".to_owned() }
                else { format!("{used} of {total} MIDI devices in use") };
            ui.label(egui::RichText::new(summary).size(11.0).color(crate::TEXT_DIM));
        });
        ui.horizontal_wrapped(|ui| {
            if ui.add_enabled(self.editing.is_none(), egui::Button::new(tr(ui, "New shortcut"))).clicked() {
                self.draft = Some(ShortcutBinding::default());
                self.is_new = true;
                self.editor_category.clear();
                self.learn = None;
                self.editing = Some(s.cfg.shortcuts.len());
            }
            ui.add(egui::TextEdit::singleline(&mut self.shortcut_filter).desired_width(150.0).hint_text(tr(ui, "Search shortcuts")));
            egui::ComboBox::from_id_salt("shortcut-category").selected_text(
                if self.category_filter.is_empty() { tr(ui, "All categories") } else { tr(ui, &self.category_filter) })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.category_filter, String::new(), tr(ui, "All categories"));
                    for (name, _) in CATEGORIES { ui.selectable_value(&mut self.category_filter, (*name).to_owned(), tr(ui, name)); }
                });
            ui.menu_button(tr(ui, "More…"), |ui| {
                if ui.button(tr(ui, "Default Keyboard")).clicked() {
                    s.cfg.shortcuts = model::default_shortcuts();
                    self.learn = None;
                    self.editing = None;
                    ui.close_menu();
                }
                if ui.button(tr(ui, "Import template XML")).clicked() { self.import = Some(String::new()); self.learn = None; ui.close_menu(); }
                if ui.button("Add Teleprompter keys").on_hover_text("Space play/pause, arrows scroll and change speed, Home to the top; keys already in use are skipped")
                    .clicked()
                {
                    let added = model::add_teleprompter_shortcuts(&mut s.cfg.shortcuts);
                    self.status = format!("Added {added} Teleprompter shortcut(s)");
                    self.learn = None;
                    ui.close_menu();
                }
            });
        });
        if let Some(mut xml) = self.import.take() {
            ui.add(egui::TextEdit::multiline(&mut xml).desired_rows(3).hint_text(tr(ui, "Paste a shortcut template XML")));
            let mut close = false;
            ui.horizontal(|ui| {
                if ui.button(tr(ui, "Import")).clicked() {
                    match import_xml(&xml, s) {
                        Ok((rows, skipped)) => {
                            self.status = format!("Imported {} shortcut(s), skipped {skipped}", rows.len());
                            s.cfg.shortcuts.extend(rows);
                            close = true;
                        }
                        Err(error) => self.status = error,
                    }
                }
                if ui.button(tr(ui, "Cancel")).clicked() { close = true; }
            });
            if !close { self.import = Some(xml); }
        }
        ui.separator();
        self.shortcut_table(ui, s);
        if !self.status.is_empty() { ui.label(&self.status); }
        ui.add_space(6.0);
        self.function_reference(ui);
        self.shortcut_editor(ui.ctx(), s);
        self.midi_devices_window(ui.ctx(), s);
    }

    /// One row per shortcut: what it does, its category, how it is triggered.
    fn shortcut_table(&mut self, ui: &mut egui::Ui, s: &mut Switcher) {
        let query = self.shortcut_filter.trim().to_ascii_lowercase();
        let category = self.category_filter.clone();
        let mut remove = None;
        let mut edit = None;
        let conflict_flags: Vec<_> = s.cfg.shortcuts.iter().enumerate()
            .map(|(index, row)| !conflicts(row, &s.cfg.shortcuts, Some(index)).is_empty()).collect();
        let shown = s.cfg.shortcuts.iter().enumerate().filter(|(_, binding)| {
            (query.is_empty() || [&binding.action, &binding.key].iter().any(|text| text.to_ascii_lowercase().contains(&query)))
                && (category.is_empty() || category_of(&binding.action) == category)
        }).count();
        if s.cfg.shortcuts.is_empty() {
            ui.label(tr(ui, "No shortcuts yet. Press New shortcut, or Default Keyboard under More… for the standard set."));
        } else if shown == 0 {
            ui.label(tr(ui, "No shortcut matches the search."));
        }
        egui::ScrollArea::vertical().id_salt("shortcut-list").max_height(320.0).auto_shrink([false, true]).show(ui, |ui| {
            egui::Grid::new("shortcut-table").striped(true).num_columns(6).spacing([10.0, 4.0]).show(ui, |ui| {
                for title in ["On", "Command", "Category", "Keyboard", "MIDI", ""] { ui.strong(tr(ui, title)); }
                ui.end_row();
                for (index, binding) in s.cfg.shortcuts.iter_mut().enumerate() {
                    if !(query.is_empty() || [&binding.action, &binding.key].iter().any(|text| text.to_ascii_lowercase().contains(&query)))
                        || !(category.is_empty() || category_of(&binding.action) == category)
                    {
                        continue;
                    }
                    let mut enabled = !binding.disabled;
                    if ui.checkbox(&mut enabled, "").changed() { binding.disabled = !enabled; }
                    let command = if binding.action.is_empty() { tr(ui, "(no command)").to_owned() } else { binding.action.clone() };
                    let label = egui::RichText::new(if conflict_flags[index] {
                        format!("⚠ {command}")
                    } else { command }).monospace();
                    ui.label(if binding.disabled { label.color(crate::TEXT_DIM) } else { label });
                    ui.label(egui::RichText::new(tr(ui, category_of(&binding.action))).size(11.0).color(crate::TEXT_DIM));
                    ui.label(if binding.key.is_empty() { "—".to_owned() } else { binding.key.clone() });
                    ui.label(if binding.has_midi() {
                        format!("{} · {:?} · Ch {} · #{}", if binding.midi_device.is_empty() { tr(ui, "Any device").to_owned() } else { binding.midi_device.clone() }, binding.midi_kind, binding.midi_channel, binding.midi_note)
                    } else { "—".to_owned() });
                    ui.horizontal(|ui| {
                        if ui.small_button(tr(ui, "Edit")).clicked() { edit = Some(index); }
                        if ui.small_button(tr(ui, "Delete")).clicked() { remove = Some(index); }
                    });
                    ui.end_row();
                }
            });
        });
        if let Some(index) = edit { self.editing = Some(index); self.draft = Some(s.cfg.shortcuts[index].clone()); self.is_new = false; self.learn = None; self.editor_category.clear(); }
        if let Some(index) = remove {
            s.cfg.shortcuts.remove(index);
            self.learn = None;
            self.editing = match self.editing { Some(open) if open == index => None, Some(open) if open > index => Some(open - 1), other => other };
        }
    }

    /// The window for creating or changing one shortcut.
    fn shortcut_editor(&mut self, ctx: &egui::Context, s: &mut Switcher) {
        let Some(index) = self.editing else { return };
        let Some(mut binding) = self.draft.take() else { self.editing = None; return; };
        let mut open = true;
        let mut delete = false;
        let mut save = false;
        let mut cancel = false;
        let mut feedback = false;
        let midi_on = s.cfg.midi_enabled;
        let learning = self.learn;
        let mut learn = None;
        let mut picked_category = std::mem::take(&mut self.editor_category);
        egui::Window::new(tr_ctx(ctx, "Shortcut")).id(egui::Id::new("shortcut-editor")).open(&mut open)
            .default_width(460.0).show(ctx, |ui| {
            let binding = &mut binding;
            ui.strong(tr(ui, "Keyboard"));
            ui.horizontal(|ui| {
                if ui.button(if learning == Some(Learn::Key(index)) { tr(ui, "Press a key…") } else { tr(ui, "Learn key") }).clicked() {
                    learn = Some(Learn::Key(index));
                }
                ui.add(egui::TextEdit::singleline(&mut binding.key).desired_width(120.0));
                if ui.small_button("×").on_hover_text(tr(ui, "Clear")).clicked() { binding.key.clear(); }
            });
            ui.strong(tr(ui, "MIDI"));
            ui.horizontal(|ui| {
                if ui.add_enabled(midi_on, egui::Button::new(if learning == Some(Learn::Midi(index)) {
                    tr(ui, "Move MIDI control…")
                } else { tr(ui, "Learn MIDI") })).clicked() {
                    learn = Some(Learn::Midi(index));
                }
                if binding.has_midi() {
                        ui.label(format!("{} · {:?} · Ch {} · #{}", if binding.midi_device.is_empty() { tr(ui, "Any device").to_owned() } else { binding.midi_device.clone() }, binding.midi_kind, binding.midi_channel, binding.midi_note));
                    if ui.small_button("×").on_hover_text(tr(ui, "Clear")).clicked() { binding.midi_channel = 0; }
                } else if !midi_on {
                    ui.label(egui::RichText::new(tr(ui, "Enable MIDI and choose devices first")).size(11.0).color(crate::TEXT_DIM));
                }
            });
            if binding.has_midi() {
                egui::ComboBox::from_id_salt("shortcut-device").selected_text(
                    if binding.midi_device.is_empty() { tr(ui, "Any selected MIDI device").to_owned() } else { binding.midi_device.clone() }
                ).show_ui(ui, |ui| {
                    ui.selectable_value(&mut binding.midi_device, String::new(), tr(ui, "Any selected MIDI device"));
                    for device in &self.input_devices {
                        let key = device_key(&self.input_devices, device.index);
                        ui.selectable_value(&mut binding.midi_device, key.clone(), key);
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    crate::setting_toggle(ui, &mut binding.midi_value_enabled, "Match value");
                    ui.add_enabled(binding.midi_value_enabled, egui::DragValue::new(&mut binding.midi_value).range(0..=127));
                    let mut jog = binding.midi_value_type == 1;
                    if crate::setting_toggle(ui, &mut jog, "Jog wheel").changed() { binding.midi_value_type = u8::from(jog); }
                });
            }
            ui.separator();
            ui.strong(tr(ui, "Action"));
            guided_action(ui, &mut binding.action, s);
            if binding.action.to_ascii_lowercase().starts_with("replay") {
                ui.label(tr(ui, "Replay channel"));
                egui::ComboBox::from_id_salt("shortcut-replay-channel").selected_text(
                    match binding.replay_target { Some(0) => "A", Some(1) => "B", Some(2) => "A + B", _ => tr(ui, "Selected channel") }
                ).show_ui(ui, |ui| {
                    ui.selectable_value(&mut binding.replay_target, None, tr(ui, "Selected channel"));
                    for (n, label) in [(0, "A"), (1, "B"), (2, "A + B")] {
                        ui.selectable_value(&mut binding.replay_target, Some(n), label);
                    }
                });
            }
            ui.collapsing(tr(ui, "Advanced command"), |ui| {
            ui.add(egui::TextEdit::singleline(&mut binding.action).desired_width(f32::INFINITY)
                .hint_text(tr(ui, "Pick a command below or type one, such as Cut 1")));
            ui.label(egui::RichText::new(tr(ui, "Numbers are inputs (1 is the first). For MIDI faders and knobs use {value} for 0–100 or {delta} for a relative encoder.")).size(11.0).color(crate::TEXT_DIM));
            ui.horizontal(|ui| {
                ui.label(tr(ui, "Category"));
                egui::ComboBox::from_id_salt("editor-category").selected_text(tr(ui, if picked_category.is_empty() { category_of(&binding.action) } else { &picked_category }))
                    .show_ui(ui, |ui| {
                        for (name, _) in CATEGORIES { ui.selectable_value(&mut picked_category, (*name).to_owned(), tr(ui, name)); }
                    });
            });
            let shown = if picked_category.is_empty() { category_of(&binding.action).to_owned() } else { picked_category.clone() };
            egui::ScrollArea::vertical().id_salt("editor-commands").max_height(150.0).show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    for (name, commands) in CATEGORIES {
                        if *name != shown { continue; }
                        for command in *commands {
                            if ui.selectable_label(binding.action == *command, *command).clicked() { binding.action = (*command).to_owned(); }
                        }
                    }
                });
            });
            });
            ui.separator();
            if learning.is_some() {
                ui.label(tr(ui, "Waiting for a control. Escape cancels capture."));
                if ui.button(tr(ui, "Cancel capture")).clicked() { self.learn = None; }
            }
            for warning in conflicts(binding, &s.cfg.shortcuts, (!self.is_new).then_some(index)) {
                ui.colored_label(egui::Color32::YELLOW, warning
                    .replace("This key", tr(ui, "This key")).replace("This MIDI control", tr(ui, "This MIDI control"))
                    .replace(" also triggers ", tr(ui, " also triggers ")).replace(". Both actions will run.", tr(ui, ". Both actions will run.")));
            }
            if binding.has_midi() {
                feedback = ui.button(tr(ui, "Configure controller feedback")).clicked();
            }
            ui.separator();
            ui.horizontal(|ui| {
                save = ui.add_enabled(!binding.action.trim().is_empty(), egui::Button::new(tr(ui, "Save"))).clicked();
                cancel = ui.button(tr(ui, "Cancel")).clicked();
                if ui.button(tr(ui, "Test action")).clicked() { self.test_action = Some(binding.clone()); }
                crate::setting_toggle(ui, &mut binding.disabled, "Disabled");
                if ui.button(tr(ui, "Delete")).clicked() { delete = true; }
            });
        });
        if feedback {
            save = true;
            s.cfg.midi_feedback.push(Feedback {
                device: self.output_devices.iter().find(|d| d.name == binding.midi_device).map(|d| d.name.clone())
                    .unwrap_or_default(),
                channel: binding.midi_channel, number: binding.midi_note,
                controller: binding.midi_kind == midi::Kind::ControlChange, ..Default::default()
            });
            s.cfg.page = 12;
            s.save_settings();
        }
        self.editor_category = picked_category;
        if let Some(request) = learn { self.learn = Some(request); }
        if save {
            if self.is_new { s.cfg.shortcuts.push(binding); }
            else if let Some(saved) = s.cfg.shortcuts.get_mut(index) { *saved = binding; }
            self.editing = None;
            self.learn = None;
            s.save_settings();
        } else if delete || cancel || !open {
            if delete && !self.is_new && index < s.cfg.shortcuts.len() {
                s.cfg.shortcuts.remove(index);
                s.save_settings();
            }
            self.editing = None;
            self.learn = None;
            self.editor_category.clear();
        } else {
            self.draft = Some(binding);
        }
    }

    /// The window that chooses which MIDI devices the shortcuts listen to.
    fn midi_devices_window(&mut self, ctx: &egui::Context, s: &mut Switcher) {
        if !self.midi_window { return; }
        let mut open = true;
        egui::Window::new(tr_ctx(ctx, "MIDI devices")).id(egui::Id::new("midi-devices")).open(&mut open)
            .default_width(380.0).show(ctx, |ui| {
            crate::setting_toggle(ui, &mut s.cfg.midi_enabled, "Enable MIDI");
            ui.horizontal(|ui| {
                if ui.button(tr(ui, "Detect devices")).clicked() { self.refresh(); }
                if ui.button(tr(ui, "Use all")).clicked() { s.cfg.midi_devices = self.input_devices.iter().map(|d| d.index).collect(); }
                if ui.button(tr(ui, "Use none")).clicked() { s.cfg.midi_devices.clear(); }
            });
            ui.separator();
            ui.strong(tr(ui, "Controllers that trigger shortcuts"));
            if self.input_devices.is_empty() {
                ui.label(tr(ui, "No MIDI input device found. Connect one and press Detect devices."));
            }
            for device in &self.input_devices {
                let mut on = s.cfg.midi_devices.contains(&device.index);
                if crate::setting_toggle(ui, &mut on, &device.name).changed() {
                    if on { s.cfg.midi_devices.push(device.index); } else { s.cfg.midi_devices.retain(|&index| index != device.index); }
                }
            }
            if s.cfg.midi_enabled && !self.input_devices.is_empty() && s.cfg.midi_devices.is_empty() {
                ui.label(egui::RichText::new(tr(ui, "No device is selected: MIDI shortcuts will not react.")).size(11.0).color(crate::TEXT_DIM));
            }
            ui.separator();
            ui.strong(tr(ui, "Devices that receive feedback (Activators)"));
            if self.output_devices.is_empty() { ui.label(tr(ui, "No MIDI output device found.")); }
            for device in &self.output_devices { ui.label(&device.name); }
            if !self.status.is_empty() { ui.separator(); ui.label(&self.status); }
        });
        if !open { self.midi_window = false; s.save_settings(); }
    }

    /// Every function name LiveMix knows, by category, to look up what a command is called.
    fn function_reference(&mut self, ui: &mut egui::Ui) {
        ui.collapsing(tr(ui, "Shortcut function reference"), |ui| {
            ui.label(tr(ui, "Reference names include functions that LiveMix does not execute yet."));
            ui.add(egui::TextEdit::singleline(&mut self.function_filter).hint_text(tr(ui, "Search functions")));
            let query = self.function_filter.trim().to_ascii_lowercase();
            let mut groups: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
            for name in include_str!("shortcut-functions.txt").lines().filter(|name| name.to_ascii_lowercase().contains(&query)) {
                groups.entry(category_of(name)).or_default().push(name);
            }
            egui::ScrollArea::vertical().id_salt("shortcut-reference").max_height(220.0).show(ui, |ui| {
                for (category, names) in &groups {
                    egui::CollapsingHeader::new(format!("{} ({})", tr(ui, category), names.len()))
                        .id_salt(("reference", *category)).default_open(!query.is_empty()).show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| { for name in names { ui.monospace(*name); } });
                    });
                }
            });
        });
    }

    pub fn activators(&mut self, ui: &mut egui::Ui, s: &mut Switcher) {
        crate::setting_toggle(ui, &mut s.cfg.midi_enabled, "Enable MIDI");
        ui.horizontal(|ui| {
            if ui.button(tr(ui, "Refresh MIDI devices")).clicked() { self.refresh(); }
            if ui.button(tr(ui, "Add activator")).clicked() { s.cfg.midi_feedback.push(Feedback::default()); }
        });
        let mut remove = None;
        for (index, row) in s.cfg.midi_feedback.iter_mut().enumerate() {
            ui.push_id(index, |ui| {
                ui.separator();
                ui.horizontal_wrapped(|ui| {
                    egui::ComboBox::from_id_salt("device").selected_text(if row.device.is_empty() {
                        tr(ui, "MIDI output")
                    } else { &row.device }).show_ui(ui, |ui| {
                        for device in &self.output_devices {
                            ui.selectable_value(&mut row.device, device.name.clone(), &device.name);
                        }
                    });
                    egui::ComboBox::from_id_salt("state").selected_text(tr(ui, row.state.label())).show_ui(ui, |ui| {
                        for state in State::ALL { ui.selectable_value(&mut row.state, state, tr(ui, state.label())); }
                    });
                    if matches!(row.state, State::Program | State::Preview | State::Overlay) {
                        ui.add(egui::DragValue::new(&mut row.target).range(1..=999).prefix(" #"));
                    }
                    if ui.button(tr(ui, "Delete")).clicked() { remove = Some(index); }
                });
                ui.horizontal_wrapped(|ui| {
                    crate::setting_toggle(ui, &mut row.controller, "CC");
                    ui.add(egui::DragValue::new(&mut row.channel).range(1..=16).prefix("Ch "));
                    ui.add(egui::DragValue::new(&mut row.number).range(0..=127).prefix("#"));
                    ui.add(egui::DragValue::new(&mut row.on).range(0..=127).prefix("On "));
                    ui.add(egui::DragValue::new(&mut row.off).range(0..=127).prefix("Off "));
                    crate::setting_toggle(ui, &mut row.disabled, "Disabled");
                });
            });
        }
        if let Some(index) = remove { s.cfg.midi_feedback.remove(index); }
        if !self.status.is_empty() { ui.label(&self.status); }
    }
}

/// The commands LiveMix executes, by category, with an example of each.
const CATEGORIES: &[(&str, &[&str])] = &[
    ("Switching", &["Preview 1", "PreviewNext", "PreviewPrevious", "Cut 1", "Fade 1 500", "QuickPlay", "Transition 1",
        "TBar 50", "FadeToBlack", "Overlay 1", "External 1", "ActiveInput 1", "Effect1"]),
    ("Inputs and layers", &["Play 1", "Pause 1", "PlayPause 1", "Restart 1", "Loop 1", "InputPreviewShow 1", "InputPreviewHide",
        "SetInputName 1 Camera One", "SetText 1 Title.Text Updated headline", "SetLayer 1 2 3", "LayerOnOff 1 2",
        "SetLayer2Width 1 640", "SetLayer2Crop 1 0,0,1,1", "SetLayerDynamicZoom 1 2 0.5"]),
    ("Audio", &["AudioOn 1", "AudioOff 1", "Volume 1 80", "MasterVolume 80", "MasterAudio", "MasterAudioOn", "SoloOn 1",
        "AudioBusOn 1 A", "SetBalance 1 0", "SetGain 1 3"]),
    ("Recording and streaming", &["StartRecording", "StopRecording", "StartStreaming", "StopStreaming", "StartMultiCorder",
        "StopMultiCorder", "StartSRTOutput 2", "StopSRTOutput 2", "StartNDIOutput 1", "StopNDIOutput 1",
        "StartOMTOutput 1", "StopOMTOutput 1", "Snapshot", "SavePreset"]),
    ("Outputs", &["SetOutput2 Preview", "SetOutputFullscreen2 MultiView1"]),
    ("Replay", &["ReplayStartRecording", "ReplayStopRecording", "ReplayMarkIn", "ReplayMarkOut", "ReplayMarkLast 5", "ReplayPlayLast",
        "ReplaySelectChannelA", "ReplaySelectChannelB", "ReplaySelectChannelAB", "ReplayPause", "ReplayLive", "ReplayReverse",
        "ReplayStep -1", "ReplaySetSpeed 50", "ReplaySelectCamera 1", "ReplayPlayEventToOutput 0",
        "ReplaySetSelectedEventText Great save", "ReplayToggleSelectedEventCamera2", "ReplayDeleteLastEvent"]),
    ("Teleprompter", &["TeleprompterPlayPause", "TeleprompterFaster", "TeleprompterSlower 10", "TeleprompterSpeed 40",
        "TeleprompterScroll -3", "TeleprompterHome", "TeleprompterEnd", "TeleprompterBigger", "TeleprompterSmaller",
        "TeleprompterFlipSides", "TeleprompterFlipVertical", "TeleprompterLoop", "TeleprompterSpeed {value}"]),
    ("Countdown", &["StartCountdown 1", "PauseCountdown 1", "StopCountdown 1", "SetCountdown 1 00:10:00", "AdjustCountdown 1 -30",
        "ChangeCountdown 1 00:05:00 Time"]),
    ("Other", &[]),
];

/// The category a command or function name belongs to. Names the commands list knows are looked
/// up there; other names of the function reference are sorted by what they start with.
fn category_of(name: &str) -> &'static str {
    let word = name.split_whitespace().next().unwrap_or("");
    for (category, commands) in CATEGORIES {
        if commands.iter().any(|command| command.split_whitespace().next() == Some(word)) { return category; }
    }
    let starts = |prefixes: &[&str]| prefixes.iter().any(|prefix| word.starts_with(prefix));
    if starts(&["Replay"]) { "Replay" }
    else if starts(&["Teleprompter"]) { "Teleprompter" }
    else if starts(&["Countdown", "StartCountdown", "StopCountdown", "PauseCountdown", "SetCountdown", "AdjustCountdown", "ChangeCountdown", "SuspendCountdown"]) { "Countdown" }
    else if starts(&["Audio", "Master", "Volume", "Solo", "Bus", "SetBalance", "SetGain", "Mute", "Headphone", "Gain"]) { "Audio" }
    else if starts(&["Record", "StartRec", "StopRec", "Stream", "StartStream", "StopStream", "MultiCorder", "StartMulti", "StopMulti", "SRT", "StartSRT", "StopSRT", "Snapshot", "Capture", "External", "NDI", "OMT"]) { "Recording and streaming" }
    else if starts(&["Output", "SetOutput", "Fullscreen", "MultiView", "SetMultiView", "Preview", "Monitor"]) { "Outputs" }
    else if starts(&["Layer", "SetLayer", "Input", "SetInput", "SetText", "Play", "Pause", "Restart", "Loop", "Title", "Zoom", "Pan", "Crop", "Color", "Colour"]) { "Inputs and layers" }
    else if starts(&["Cut", "Fade", "Transition", "Merge", "Stinger", "Overlay", "QuickPlay", "TBar", "Active", "Effect", "Slide", "Wipe", "Zoom", "Next", "Previous", "AddInput", "Preview"]) { "Switching" }
    else { "Other" }
}

/// `tr` for a name that is not tied to a `Ui`.
fn tr_ctx(ctx: &egui::Context, text: &str) -> String { crate::locale::text(ctx, text).to_string() }

fn import_xml(xml: &str, s: &Switcher) -> Result<(Vec<ShortcutBinding>, usize), String> {
    let doc = roxmltree::Document::parse(xml).map_err(|error| error.to_string())?;
    let mut rows = Vec::new();
    let mut skipped = 0;
    for node in doc.descendants().filter(|node| node.has_tag_name("Shortcut")) {
        if let Some(binding) = parse_binding(node, s) { rows.push(binding); }
        else { skipped += 1; }
    }
    if rows.is_empty() && skipped == 0 { return Err("No shortcuts found in the XML".into()); }
    Ok((rows, skipped))
}

fn parse_binding(node: roxmltree::Node<'_, '_>, s: &Switcher) -> Option<ShortcutBinding> {
    let field = |name| node.children().find(|child| child.has_tag_name(name)).and_then(|child| child.text()).unwrap_or_default();
    let input_node = node.children().find(|child| child.has_tag_name("Input"));
    let input_field = |name| input_node.and_then(|input| input.children().find(|child| child.has_tag_name(name)))
        .and_then(|child| child.text()).unwrap_or_default();
    let input = input_field("Number").parse::<usize>().unwrap_or(0);
    let by_id = field("GetInputByNumber").eq_ignore_ascii_case("false");
    let key = input_field("Key");
    if by_id && !key.is_empty() && key != "00000000-0000-0000-0000-000000000000" { return None; }
    let target = if by_id {
        input.checked_sub(1).and_then(|index| s.inputs.get(index)).map_or_else(|| input.to_string(), |item| format!("@{}", item.id))
    } else { input.to_string() };
    let function = field("Function");
    if field("Mix").parse::<u32>().is_ok_and(|mix| mix != 0) { return None; }
    let duration = field("Duration").parse::<u32>().unwrap_or(500);
    let val = field("Value");
    let action = match function {
        "PreviewInput" if input > 0 => format!("Preview {target}"),
        "Cut" | "QuickPlay" if input > 0 => format!("{function} {target}"),
        "Fade" if input > 0 => format!("Fade {target} {duration}"),
        "Fade" => format!("Fade {duration}"),
        "CutDirect" if input > 0 => format!("CutDirect {target}"),
        "SetVolume" | "SetZoom" | "SetPanX" | "SetPanY" if input > 0 && !val.is_empty() => format!("{function} {target} {val}"),
        "SetMasterVolume" | "SetFader" | "ReplayJumpFrames" if !val.is_empty() => format!("{function} {val}"),
        name if name.starts_with("SetTransitionDuration") || name.starts_with("SetTransitionEffect") => {
            if val.is_empty() { return None; }
            format!("{name} {val}")
        }
        name if name.starts_with("OverlayInput") || name.starts_with("PreviewOverlayInput") => {
            if name.ends_with("Zoom") { return None; }
            if input > 0 { format!("{name} {target}") } else { name.into() }
        }
        name if ["ReplayACamera", "ReplayBCamera", "ReplayCamera"].into_iter()
            .any(|prefix| name.strip_prefix(prefix).is_some_and(|suffix| matches!(suffix.parse::<u8>(), Ok(1..=8)))) => name.into(),
        "Play" | "Pause" | "PlayPause" | "Restart" | "Loop" | "LoopOn" | "LoopOff"
        | "Audio" | "AudioOn" | "AudioOff" | "AudioAuto" | "AudioAutoOn" | "AudioAutoOff" if input > 0 => format!("{function} {target}"),
        "ReplayMarkInOut" | "ReplayMarkInOutLive" => format!("ReplayMarkLast {}", val.parse::<u32>().ok()?),
        "ReplaySetSpeed" | "ReplaySelectCamera" if !val.is_empty() => format!("{function} {val}"),
        "Cut" | "QuickPlay" | "PreviewInputNext" | "PreviewInputPrevious" | "FadeToBlack"
        | "StartRecording" | "StopRecording" | "StartStreaming" | "StopStreaming" | "StartMultiCorder"
        | "StopMultiCorder" | "ReplayMarkIn" | "ReplayMarkOut" | "ReplayStartRecording" | "ReplayStopRecording"
        | "ReplayPlayLastEvent" | "ReplayPlayLastEventToOutput" | "ReplayPlayPause"
        | "ReplaySelectChannelA" | "ReplaySelectChannelB" | "ReplaySelectChannelAB"
        | "StartStopRecording" | "StartStopStreaming" | "StartStopMultiCorder"
        | "Fullscreen" | "FullscreenOn" | "FullscreenOff" | "StartExternal" | "StopExternal"
        | "StartStopExternal" | "StartPlayList" | "StopPlayList" | "Snapshot" | "AudioMixerShowHide"
        | "ReplayShowHide" | "ReplayMarkCancel" | "ReplayStartStopRecording"
        | "ReplayPlaySelectedEvent" | "ReplayPlaySelectedEventToOutput" | "ReplayDeleteSelectedEvent"
        | "ReplaySelectFirstEvent" | "ReplaySelectLastEvent" | "ReplaySelectPreviousEvent" | "ReplaySelectNextEvent"
        | "ReplayLive" => function.into(),
        _ => crate::shortcut_ops::template_action(function, (input > 0).then_some(target.as_str()), val)?,
    };
    let midi_kind = match field("ExpandedKey") {
        "MIDINoteOff" => midi::Kind::NoteOff,
        "MIDIControlChange" | "MIDIController" => midi::Kind::ControlChange,
        _ => midi::Kind::NoteOn,
    };
    let expanded = field("ExpandedKey");
    let chord_text = if expanded.is_empty() || expanded == "None" || expanded.starts_with("MIDI") {
        field("Key")
    } else { expanded };
    let raw_key = chord_text.split([',', '+']).next().unwrap_or_default().trim();
    let modifiers = chord_text.split([',', '+']).skip(1).map(str::trim).fold(Modifiers::default(), |mut out, token| {
        match token {
            "Control" | "Ctrl" => out.ctrl = true,
            "Alt" => out.alt = true,
            "Shift" => out.shift = true,
            _ => {}
        }
        out
    });
    let key = match raw_key {
        "OemPeriod" => Some(Key::Period),
        "OemOpenBrackets" | "Oem4" => Some(Key::OpenBracket),
        "OemCloseBrackets" | "Oem6" => Some(Key::CloseBracket),
        raw => Key::from_name(raw.strip_prefix('D').filter(|s| s.len() == 1).unwrap_or(raw)),
    }.map_or_else(String::new, |key| chord(key, modifiers));
    let midi_channel = field("MIDIChannel").parse::<u8>().ok().filter(|value| *value <= 16).unwrap_or(0);
    if key.is_empty() && midi_channel == 0 { return None; }
    Some(ShortcutBinding {
        action, key, midi_channel, midi_kind, midi_device: String::new(), replay_target: None,
        midi_note: field("MIDINote").parse::<u8>().unwrap_or(0).min(127),
        midi_value: field("MIDIValue").parse::<u8>().unwrap_or(0).min(127),
        midi_value_enabled: field("MIDIValueEnabled").eq_ignore_ascii_case("true"),
        midi_value_type: u8::from(field("MIDIValueType") == "JogWheel"),
        disabled: field("Disabled").eq_ignore_ascii_case("true"),
    })
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parameterized_shortcuts_route_inputs_replay_and_all_audio_buses() {
        let mut s = Switcher::demo();
        let id = s.inputs[0].id;
        execute_action(&mut s, &format!("Cut @{id}"), None, 1.0).unwrap();
        execute_action(&mut s, "ReplaySetSpeed 40", Some(1), 2.0).unwrap();
        assert_eq!(s.replay_speed[1], 40);
        execute_action(&mut s, "ReplaySetSpeed 75", Some(2), 2.1).unwrap();
        assert_eq!(s.replay_speed, [75, 75]);
        execute_action(&mut s, &format!("AudioBusOn @{id} G"), None, 2.2).unwrap();
        assert!(s.input(id).unwrap().extra_buses[4]);
        execute_action(&mut s, &format!("AudioBusOff @{id} G"), None, 2.3).unwrap();
        assert!(!s.input(id).unwrap().extra_buses[4]);
    }

    #[test]
    fn device_scopes_and_conflicts_preserve_legacy_wildcards() {
        let a = ShortcutBinding { midi_device: "Controller A".into(), midi_channel: 1,
            midi_note: 7, action: "Preview 1".into(), ..Default::default() };
        let b = ShortcutBinding { midi_device: "Controller B".into(), ..a.clone() };
        let event = midi::Event { device: Some(1), kind: midi::Kind::NoteOn, channel: 0, note: 7, value: 100 };
        assert!(midi_action_from(&a, event, "Controller B").is_none());
        assert_eq!(midi_action_from(&b, event, "Controller B"), Some("Preview 1".into()));
        assert!(conflicts(&a, &[b.clone()], None).is_empty());
        let legacy: ShortcutBinding = serde_json::from_str(r#"{"midi_channel":1,"midi_note":7,"action":"Cut 1"}"#).unwrap();
        assert!(midi_action_from(&legacy, event, "Controller B").is_some());
        assert_eq!(conflicts(&a, &[legacy], None).len(), 1);
        let one = ShortcutBinding { key: "Ctrl+Q".into(), ..Default::default() };
        let two = ShortcutBinding { key: "ctrl+q".into(), ..Default::default() };
        assert_eq!(conflicts(&one, &[two], None).len(), 1);
        let exact = ShortcutBinding { midi_value_enabled: true, midi_value: 127, ..a.clone() };
        let other = ShortcutBinding { midi_value: 0, ..exact.clone() };
        assert!(conflicts(&exact, &[other], None).is_empty());
        let encoded = serde_json::to_string(&a).unwrap();
        assert_eq!(serde_json::from_str::<ShortcutBinding>(&encoded).unwrap(), a);
    }

    #[test]
    fn learned_note_and_cc_execute_existing_switcher_commands() {
        let mut s = Switcher::demo();
        let input = s.inputs[0].id;
        let binding = ShortcutBinding { key: chord(Key::Q, Modifiers::CTRL), action: "Preview 1".into(),
            midi_channel: 2, midi_note: 17, ..Default::default() };
        assert_eq!(binding.key, "Ctrl+Q");
        let event = midi::Event { device: None, kind: midi::Kind::NoteOn, channel: 1, note: 17, value: 120 };
        assert!(midi_action(&binding, midi::Event { kind: midi::Kind::NoteOff, ..event }).is_none());
        s.perform_action(&midi_action(&binding, event).unwrap(), 1.0).unwrap();
        assert_eq!(s.preview, Some(input));
        let slider = ShortcutBinding { action: "SetMasterVolume {value}".into(),
            midi_kind: midi::Kind::ControlChange, ..binding };
        let event = midi::Event { kind: midi::Kind::ControlChange, value: 64, ..event };
        s.perform_action(&midi_action(&slider, event).unwrap(), 1.0).unwrap();
        assert_eq!(s.master_volume, 50.0);
    }

    #[test]
    fn template_import_skips_unavailable_functions_and_keeps_note_off() {
        let s = Switcher::demo();
        let (rows, skipped) = import_xml(r#"<ShortcutsTemplate><Shortcuts>
          <Shortcut><Function>ReplaySelectChannelAB</Function><ExpandedKey>MIDINoteOff</ExpandedKey><MIDIChannel>2</MIDIChannel><MIDINote>4</MIDINote></Shortcut>
          <Shortcut><Function>PreviewInput</Function><GetInputByNumber>True</GetInputByNumber><ExpandedKey>Q, Control</ExpandedKey><Key>None</Key><Input><Number>1</Number></Input></Shortcut>
          <Shortcut><Function>ZoomJoinMeeting</Function><Key>A</Key></Shortcut>
        </Shortcuts></ShortcutsTemplate>"#, &s).unwrap();
        assert_eq!(skipped, 1);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].midi_kind, midi::Kind::NoteOff);
        assert_eq!(rows[1].key, "Ctrl+Q");
        assert_eq!(rows[1].action, "Preview 1");
        if let Some(file) = std::env::var_os("LIVEMIX_SHORTCUT_TEMPLATE_FIXTURE") {
            let xml = std::fs::read_to_string(file).unwrap();
            let (rows, skipped) = import_xml(&xml, &s).unwrap();
            assert_eq!((rows.len(), skipped), (36, 0));
        }
    }

    #[test]
    fn activator_changes_with_tally_and_encodes_midi_values() {
        let mut s = Switcher::demo();
        let feedback = Feedback::default();
        s.output = Some(s.inputs[0].id);
        assert!(feedback.active(&s));
        s.output = Some(s.inputs[1].id);
        assert!(!feedback.active(&s));
        assert_eq!(midi::message(midi::Kind::NoteOn, 2, 32, 127), [0x92, 32, 127]);
        assert_eq!(midi::message(midi::Kind::ControlChange, 15, 32, 0), [0xbf, 32, 0]);
    }

    #[test]
    fn numbered_shortcuts_operate_on_replay_and_overlays() {
        let mut s = Switcher::demo();
        s.perform_action("ReplayBCamera8", 1.0).unwrap();
        assert_eq!(s.replay_cameras[1], 7);
        s.perform_action("OverlayInput8In 1", 1.0).unwrap();
        assert!(s.overlays[7].on);
        s.perform_action("OverlayInput8Out", 1.0).unwrap();
        assert!(!s.overlays[7].on);
        s.perform_action("SetTransitionDuration2 120", 1.0).unwrap();
        assert_eq!(s.transitions[1].ms, 120);
    }
}
