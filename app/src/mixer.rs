//! Audio mixing, metering, monitoring and the mixer panel.
use super::*;

/// The reader that feeds the Master meter, the loudness meter and the limiter reduction display.
pub(crate) const SITE_METER: u8 = 1;

fn input_bus(input: &Input, bus: usize) -> bool {
    match bus {
        0 => input.bus_m,
        1 => input.bus_a,
        2 => input.bus_b,
        _ => input.extra_buses.get(bus - 3).copied().unwrap_or(false),
    }
}

pub(crate) fn input_bus_mask(input: &Input) -> u8 {
    (0..8).filter(|&bus| input_bus(input, bus)).fold(0, |mask, bus| mask | (1 << bus))
}

pub(crate) fn mix_selected_buses<'a>(
    inputs: impl IntoIterator<Item = (&'a media::Shared, bool, f32, f32, u8, &'a [Option<audio::ChannelMatrix>; 4])>,
    mask: u8, master_gain: f32, at: Instant, frames: usize,
) -> audio::Packet {
    audio::mix_routed(inputs.into_iter().flat_map(|(source, file, gain, delay, buses, routes)| {
        (0..8).filter(move |&bus| mask & buses & (1 << bus) != 0).map(move |bus| {
            let matrix = if source.audio_channels.load(std::sync::atomic::Ordering::Relaxed) > 0 {
                routes.get(bus).filter(|_| bus < 3).and_then(Option::as_ref)
            } else { None };
            let gain = gain * if bus == 0 { master_gain } else { 1.0 };
            (source, file, gain, delay, matrix)
        })
    }), at, frames)
}

impl App {
    pub(crate) fn audio_input(&self, input: &Input) -> Option<(&Arc<media::Shared>, bool, f32, f32)> {
        let (original, delay) = match input.kind {
            Kind::VideoDelay { source: Some(source), seconds, .. } => (self.s.input(source)?, seconds),
            _ => (input, 0.0),
        };
        let source = self.media.get(&original.id)?.shared.as_ref()?;
        let file = matches!(original.kind, Kind::VideoFile { .. } | Kind::AudioFile { .. } | Kind::VideoList { .. } | Kind::Replay { .. });
        let gain = if input.audio_on { audio::fader_gain(input.volume) } else { 0.0 };
        Some((source, file, gain, delay))
    }

    /// Peak level of every audio input, kept for the mixer strips and the Input Settings meter.
    pub(crate) fn update_levels(&mut self) {
        let at = Instant::now();
        let levels: Vec<_> = self.s.inputs.iter().filter(|input| input.kind.has_audio())
            .map(|input| (input.id, self.audio_input(input).map_or([0.0; 2], |(source, file, _, delay)| {
                audio::delayed_peaks((source, file, 1.0, delay), at)
            }), if input.audio_on { audio::fader_gain(input.volume) } else { 0.0 }))
            .collect();
        for (id, level, gain) in levels {
            if let Some(input) = self.s.input_mut(id) {
                input.pre_fader_level = level;
                input.level = if input.audio_effects.meter_pre_fader { level } else { level.map(|peak| peak * gain) };
            }
        }
        self.update_ducking(at);
        self.sync_plugins();
        let wanted: Vec<(u32, String)> = self.s.inputs.iter().filter_map(|input| {
            input.call.as_ref().filter(|call| call.control && !call.api_key.is_empty()).map(|call| (input.id, call.api_key.clone()))
        }).collect();
        crate::video_call::sync(&wanted);
    }

    /// Makes the CLAP plug-ins that are running match the ones the inputs ask for: loads new
    /// ones, drops removed ones, hands each input's sound thread its chain and writes back the
    /// state of plug-ins whose settings changed.
    pub(crate) fn sync_plugins(&mut self) {
        use std::sync::atomic::Ordering::Relaxed;
        self.clap.poll_scan();
        let wanted: std::collections::HashSet<(u32, u64)> = self.s.inputs.iter()
            .flat_map(|input| input.plugins.iter().map(move |slot| (input.id, slot.uid))).collect();
        self.clap.hosted.retain(|key, _| wanted.contains(key));
        self.clap.failures.retain(|key, _| wanted.contains(key));
        self.clap.applied.retain(|id, _| self.s.inputs.iter().any(|input| input.id == *id));
        let save_due = self.clap.next_save.is_none_or(|at| Instant::now() >= at);
        let mut saved = false;
        for input in self.s.inputs.iter_mut().filter(|input| input.kind.has_audio() || !input.plugins.is_empty()) {
            let mut chain = Vec::new();
            for slot in &mut input.plugins {
                let key = (input.id, slot.uid);
                if !self.clap.hosted.contains_key(&key) && !self.clap.failures.contains_key(&key) {
                    match clap::Hosted::open(slot) {
                        Ok(hosted) => { self.clap.hosted.insert(key, hosted); }
                        Err(error) => { self.clap.failures.insert(key, error); }
                    }
                }
                let Some(hosted) = self.clap.hosted.get_mut(&key) else { continue };
                hosted.run.enabled.store(slot.enabled, Relaxed);
                if hosted.requests.rescan.swap(false, Relaxed) { hosted.refresh(); }
                if save_due && hosted.requests.dirty.swap(false, Relaxed) {
                    if let Some(state) = hosted.save() { slot.state = state; saved = true; }
                }
                chain.push(Arc::clone(&hosted.run));
            }
            let Some(shared) = self.media.get(&input.id).and_then(|slot| slot.shared.as_ref()) else { continue };
            // The chain and the audio buffer it was given to: an input that is reopened (a new
            // device, URL or restart) gets a new buffer, which has no plug-ins yet.
            let mut signature: Vec<usize> = vec![Arc::as_ptr(shared) as usize];
            signature.extend(chain.iter().map(|run| Arc::as_ptr(run) as usize));
            let nothing = chain.is_empty();
            match self.clap.applied.get(&input.id) {
                Some(applied) if *applied == signature => continue,
                None if nothing => continue,
                _ => {}
            }
            if let Ok(mut buffer) = shared.audio.lock() {
                buffer.set_plugins(chain);
                self.clap.applied.insert(input.id, signature);
            }
        }
        if saved { self.clap.next_save = Some(Instant::now() + std::time::Duration::from_secs(1)); }
    }

    /// Advances every ducked input toward the gain its trigger input calls for. The trigger is
    /// what is audible from the source input (its level after its own fader).
    fn update_ducking(&mut self, now: Instant) {
        let dt = self.duck_at.map_or(0.0, |previous| now.saturating_duration_since(previous).as_secs_f32()).min(0.25);
        self.duck_at = Some(now);
        let audible = |input: &Input| {
            let gain = if input.audio_on { audio::fader_gain(input.volume) } else { 0.0 };
            input.pre_fader_level[0].max(input.pre_fader_level[1]) * gain
        };
        let steps: Vec<(u32, f32, f32, f32)> = self.s.inputs.iter().filter(|input| input.duck_gain != 1.0 || input.audio_effects.duck_enabled)
            .map(|input| {
                let fx = &input.audio_effects;
                let trigger = fx.duck_source.filter(|_| fx.duck_enabled).and_then(|id| self.s.input(id)).filter(|source| source.id != input.id);
                let target = trigger.map_or(1.0, |source| crate::master_audio::duck_target(
                    crate::master_audio::gain_to_db(audible(source)), fx.duck_threshold_db, fx.duck_depth_db));
                (input.id, target, fx.duck_attack_ms, fx.duck_release_ms)
            }).collect();
        for (id, target, attack, release) in steps {
            if let Some(input) = self.s.input_mut(id) {
                let gain = crate::master_audio::duck_step(input.duck_gain, target, dt, attack, release);
                input.duck_gain = if (gain - 1.0).abs() < 0.001 && target == 1.0 { 1.0 } else { gain };
            }
        }
    }

    pub(crate) fn mix_audio(&self, route: u32, at: Instant, frames: usize) -> audio::Packet {
        self.mix_audio_site(route, 0, at, frames)
    }

    /// `mix_audio` for one of several readers of the same route (the Master meter, a recording...),
    /// each of which has its own limiter state because each reads its own stretch of time.
    pub(crate) fn mix_audio_site(&self, route: u32, site: u8, at: Instant, frames: usize) -> audio::Packet {
        if route & !0xff == AUDIO_BUS_ROUTE {
            return mix_selected_buses(self.s.inputs.iter().filter_map(|input| {
                let (source, file, gain, delay) = self.audio_input(input)?;
                Some((source.as_ref(), file, gain * self.s.automatic_audio_gain(input), delay,
                    input_bus_mask(input), &input.audio_effects.direct_routes))
            }), route as u8, self.master_gain(), at, frames);
        }
        let master = matches!(route, SRC_OUTPUT | SRC_MV1 | SRC_MV2);
        let selected = match route {
            SRC_PREVIEW => self.s.preview,
            _ => route.checked_sub(1),
        };
        let gain = if master { self.master_gain() } else { 1.0 };
        let cfg = &self.s.cfg;
        let limit = master && cfg.master_limiter;
        audio::mix_routed_with(self.s.inputs.iter().filter(|input| {
            if master { input.bus_m } else { Some(input.id) == selected }
        }).filter_map(|input| {
            let (source, file, level, delay) = self.audio_input(input)?;
            let auto = if master { self.s.automatic_audio_gain(input) } else { 1.0 };
            let matrix = if master && source.audio_channels.load(std::sync::atomic::Ordering::Relaxed) > 0 {
                input.audio_effects.direct_routes[0].as_ref()
            } else { None };
            Some((source.as_ref(), file, level * gain * auto, delay, matrix))
        }), at, frames, |mixed| {
            let mut limiters = self.master_limiters.lock().unwrap();
            if !limit {
                limiters.remove(&(site, route));
                return;
            }
            let limiter = limiters.entry((site, route)).or_insert_with(||
                crate::master_audio::Limiter::new(cfg.master_limiter_ceiling_db, cfg.master_limiter_release_ms));
            limiter.configure(cfg.master_limiter_ceiling_db, cfg.master_limiter_release_ms);
            limiter.process(mixed);
            let reduction = limiter.take_reduction_db();
            if site == SITE_METER { self.limiter_reduction.store(reduction.to_bits(), std::sync::atomic::Ordering::Relaxed); }
        })
    }

    pub(crate) fn master_gain(&self) -> f32 {
        let fade = if self.s.ftb_audio { 1.0 - self.s.ftb_level / FULL } else { 1.0 };
        if self.s.master_on { audio::fader_gain(self.s.master_volume) * fade } else { 0.0 }
    }

    pub(crate) fn mix_external_audio(&self, bus: u8, delay_ms: u32, at: Instant, frames: usize) -> audio::Packet {
        mix_selected_buses(self.s.inputs.iter().filter_map(|input| {
            let (source, file, gain, delay) = self.audio_input(input)?;
            Some((source.as_ref(), file, gain * self.s.automatic_audio_gain(input),
                delay + delay_ms as f32 / 1000.0, input_bus_mask(input), &input.audio_effects.direct_routes))
        }), 1 << bus.min(7), self.master_gain(), at, frames)
    }

    pub(crate) fn update_bus_monitors(&mut self) {
        for bus in 0..8 {
            let slot = &mut self.bus_monitors[bus];
            let Some(device) = &self.s.cfg.bus_devices[bus] else { *slot = None; continue; };
            if slot.as_ref().is_none_or(|(current, _)| current != device) {
                *slot = None;
                let result = audio::Monitor::start(device);
                let error = result.as_ref().err().cloned();
                *slot = Some((device.clone(), result));
                if let Some(error) = error { self.s.notice(&format!("{} output: {error}", AUDIO_BUS_NAMES[bus])); }
            }
            if let Some((_, Ok(monitor))) = slot {
                if let Some(error) = monitor.error.lock().unwrap().take() {
                    self.s.notice(&format!("{} output: {error}", AUDIO_BUS_NAMES[bus]));
                    continue;
                }
            }
            let Some((_, Ok(monitor))) = &self.bus_monitors[bus] else { continue; };
            if bus == 0 {
                let cfg = &self.s.cfg;
                *monitor.limiter.lock().unwrap() = cfg.master_limiter
                    .then_some((cfg.master_limiter_ceiling_db, cfg.master_limiter_release_ms));
            }
            let bus_gain = if bus == 0 { self.master_gain() } else { 1.0 };
            let sources = self.s.inputs.iter().filter(|input| input_bus(input, bus)).filter_map(|input| {
                let (source, file, gain, delay) = self.audio_input(input)?;
                let matrix = if bus < 3 && source.audio_channels.load(std::sync::atomic::Ordering::Relaxed) > 0 {
                    input.audio_effects.direct_routes[bus]
                } else { None };
                Some((source.clone(), file, gain * bus_gain * self.s.automatic_audio_gain(input), delay, matrix))
            }).collect::<Vec<_>>().into();
            *monitor.sources.lock().unwrap() = sources;
        }
    }

    pub(crate) fn update_audio_monitor(&mut self) {
        let Some(monitor) = &self.audio_monitor else { return };
        let error = monitor.error.lock().unwrap().take();
        if let Some(error) = error {
            self.audio_monitor = None;
            self.mixer.last_error = Some(error.clone());
            self.s.notice(&format!("Audio monitor: {error}"));
            return;
        }
        let solo = self.s.inputs.iter().any(|input| input.solo && input.kind.has_audio());
        let bus_gain = if self.mixer.bus == 0 && self.s.cfg.headphones_post_master { self.master_gain() } else { 1.0 };
        // Headphone knob → gain through the fader curve (bl::v → be::e → bg::set_g → cr::set_d).
        let headphones = audio::fader_gain(self.mixer.headphones);
        let sources = self.s.inputs.iter().filter(|input| {
            if solo {
                return input.solo && input.kind.has_audio();
            }
            input.audio_effects.direct_routes[3].is_some() || input_bus(input, usize::from(self.mixer.bus))
        }).filter_map(|input| {
            let (source, file, volume, delay) = self.audio_input(input)?;
            let routes = &input.audio_effects.direct_routes;
            let matrix = if source.audio_channels.load(std::sync::atomic::Ordering::Relaxed) > 0 {
                routes[3].or_else(|| {
                    let bus = usize::from(self.mixer.bus);
                    if !solo && bus < 3 { routes[bus] } else { None }
                })
            } else { None };
            if !solo && matrix.is_none() && !input_bus(input, usize::from(self.mixer.bus)) { return None; }
            let gain = if solo {
                if input.solo_pfl { 1.0 } else { volume }
            } else {
                volume * bus_gain * self.s.automatic_audio_gain(input)
            };
            Some((source.clone(), file, gain * headphones, delay, matrix))
        }).collect::<Vec<_>>().into();
        *monitor.sources.lock().unwrap() = sources;
    }
}

// ---------------------------------------------------------------- mixer

#[derive(Clone, Copy)]
pub(crate) enum MixerSettings {
    Master,
    Input(u32),
}

pub(crate) struct MixerControls {
    pub(crate) bus: u8,
    pub(crate) headphones: f32,
    pub(crate) statistics: bool,
    pub(crate) settings: Option<MixerSettings>,
    pub(crate) last_error: Option<String>,
}

impl Default for MixerControls {
    fn default() -> Self {
        Self { bus: 0, headphones: 100.0, statistics: false, settings: None, last_error: None }
    }
}

impl App {
    pub(crate) fn audio_mixer_windows(&mut self, ctx: &egui::Context) {
        if self.mixer.statistics {
            egui::Window::new(locale::text(ctx, "Audio Engine")).id(egui::Id::new("Audio Engine"))
                .open(&mut self.mixer.statistics)
                .default_width(500.0)
                .show(ctx, |ui| {
                    ui.label(format!("Status: {}", if self.audio_monitor.is_some() {
                        "Headphone monitoring active"
                    } else {
                        "Headphone monitoring off"
                    }));
                    ui.label(format!("Sample Rate: {} Hz (mixer)", audio::RATE));
                    ui.label(format!("Bit Rate: {} kb/s (16-bit stereo PCM)", audio::RATE * 16 * 2 / 1000));
                    if let Some(error) = &self.mixer.last_error {
                        ui.label(format!("Last monitor error: {error}"));
                    }
                    ui.separator();
                    egui::ScrollArea::both().max_height(240.0).show(ui, |ui| {
                        egui::Grid::new("audio-engine-inputs").striped(true).show(ui, |ui| {
                            for label in ["Input", "Peak L", "Peak R", "Buffered", "Clock resyncs", "Clock drift"] {
                                ui.strong(tr(ui, label));
                            }
                            ui.end_row();
                            for input in self.s.inputs.iter().filter(|input| input.kind.has_audio()) {
                                ui.label(&input.title);
                                for peak in input.level {
                                    ui.label(if peak > 0.0 { format!("{:.1} dBFS", 20.0 * peak.log10()) } else { "−∞ dBFS".into() });
                                }
                                if let Some(buffer) = self.media.get(&input.id).and_then(|slot| slot.shared.as_ref())
                                    .and_then(|source| source.audio.try_lock().ok())
                                {
                                    let (frames, resyncs) = buffer.diagnostics();
                                    ui.label(format!("{:.0} ms", frames as f32 * 1000.0 / audio::RATE as f32));
                                    ui.label(resyncs.to_string());
                                    ui.label(buffer.drift_ppm().map_or("—".to_owned(), |ppm| format!("{ppm:+.0} ppm")));
                                } else {
                                    ui.label("—");
                                    ui.label("—");
                                    ui.label("—");
                                }
                                ui.end_row();
                            }
                        });
                    });
                });
        }

        let Some(target) = self.mixer.settings else { return };
        let mut open = true;
        match target {
            MixerSettings::Master => {
                egui::Window::new("Audio Settings — Master").open(&mut open).show(ctx, |ui| {
                    ui.checkbox(&mut self.s.master_on, "Master audio");
                    ui.add(egui::Slider::new(&mut self.s.master_volume, 0.0..=100.0).text("Master volume").suffix("%"));
                    ui.add(egui::Slider::new(&mut self.mixer.headphones, 0.0..=100.0).text("Headphone volume").suffix("%"));
                    if setting_toggle(ui, &mut self.s.cfg.headphones_post_master, "Headphones Post Master Fader").changed() {
                        self.s.save_settings();
                    }
                    ui.separator();
                    ui.strong("Limiter");
                    let mut changed = setting_toggle(ui, &mut self.s.cfg.master_limiter, "Master limiter").changed();
                    ui.add_enabled_ui(self.s.cfg.master_limiter, |ui| {
                        changed |= ui.add(egui::Slider::new(&mut self.s.cfg.master_limiter_ceiling_db, -24.0..=0.0)
                            .text("Ceiling").suffix(" dBFS")).changed();
                        changed |= ui.add(egui::Slider::new(&mut self.s.cfg.master_limiter_release_ms, 5.0..=2000.0)
                            .logarithmic(true).text("Release").suffix(" ms")).changed();
                    });
                    if self.s.cfg.master_limiter {
                        let reduction = f32::from_bits(self.limiter_reduction.load(std::sync::atomic::Ordering::Relaxed));
                        ui.label(RichText::new(format!("Gain reduction: {reduction:.1} dB")).size(11.0).color(TEXT_DIM));
                    }
                    if changed { self.s.save_settings(); }
                    ui.separator();
                    ui.strong("Loudness (ITU-R BS.1770)");
                    let reading = self.loudness_reading;
                    let show = |value: Option<f64>, unit: &str| value.map_or("—".to_owned(), |v| format!("{v:.1} {unit}"));
                    egui::Grid::new("master-loudness").num_columns(2).show(ui, |ui| {
                        ui.label("Momentary (400 ms)"); ui.label(show(reading.momentary, "LUFS")); ui.end_row();
                        ui.label("Short-term (3 s)"); ui.label(show(reading.short_term, "LUFS")); ui.end_row();
                        ui.label("Integrated"); ui.label(show(reading.integrated, "LUFS")); ui.end_row();
                        ui.label("True peak"); ui.label(show(reading.true_peak, "dBTP")); ui.end_row();
                    });
                    if ui.button("Reset loudness").clicked() {
                        self.loudness.reset();
                        self.loudness_reading = Default::default();
                    }
                    ui.label(RichText::new("Measured on the Master mix after the limiter. Streaming services normalise to about −14 LUFS; broadcast uses −23 LUFS.")
                        .size(10.0).color(TEXT_DIM));
                });
            }
            MixerSettings::Input(id) => {
                let others: Vec<(u32, String)> = self.s.inputs.iter().filter(|input| input.kind.has_audio())
                    .map(|input| (input.id, input.title.clone())).collect();
                if let Some(input) = self.s.input_mut(id) {
                    let screen = ctx.screen_rect();
                    egui::Window::new(format!("{} — {}", locale::text(ctx, "Audio Settings"), input.title))
                        .id(egui::Id::new(("mixer-audio-settings", id)))
                        .open(&mut open)
                        .default_width(screen.width().min(690.0))
                        .default_height((screen.height() * 0.66).min(540.0))
                        .max_height((screen.height() - 40.0).max(160.0))
                        .show(ctx, |ui| {
                            let page_height = (ui.available_height() - 34.0).max(120.0);
                            input_audio(ui, input, page_height, &others, &mut self.clap);
                        });
                } else {
                    open = false;
                }
            }
        }
        if !open {
            self.mixer.settings = None;
        }
    }
}

pub(crate) fn picture_audio_meter(painter: &egui::Painter, picture: egui::Rect, levels: [f32; 2]) {
    let height = (picture.height() * 0.72).min(128.0);
    if height < 26.0 || picture.width() < 28.0 {
        return;
    }
    let width = (picture.width() * 0.035).clamp(5.0, 9.0);
    let origin = picture.right_bottom() - Vec2::new(2.0 * width + 5.0, height + 5.0);
    let backing = egui::Rect::from_min_size(origin - Vec2::splat(2.0), Vec2::new(2.0 * width + 5.0, height + 4.0));
    painter.rect_filled(backing, 1.0, Color32::from_black_alpha(215));
    for (index, level) in levels.into_iter().enumerate() {
        let lane = egui::Rect::from_min_size(origin + Vec2::new(index as f32 * (width + 1.0), 0.0),
            Vec2::new(width, height));
        render::meter(painter, lane, meter_fraction(level));
    }
}

/// Fader tooltip like the original (`bm::c` 0x0600030c @0x37594): the gain as a percentage and
/// in dB (`bm::a`: 10·log10(gain²)), e.g. position 50 → "6% -24dB".
pub(crate) fn fader_tooltip(position: f32) -> String {
    let gain = audio::fader_gain(position);
    if gain <= 0.0 { return "0% -∞dB".into(); }
    format!("{:.0}% {:.0}dB", gain * 100.0, 20.0 * gain.log10())
}

pub(crate) fn meter_fraction(level: f32) -> f32 {
    ((20.0 * level.log10() + 60.0) / 60.0).clamp(0.0, 1.0)
}

pub(crate) fn headphone_knob(ui: &mut egui::Ui, volume: &mut f32) {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(23.0), Sense::click_and_drag());
    if response.dragged() {
        *volume = (*volume - ui.input(|input| input.pointer.delta().y)).clamp(0.0, 100.0);
    }
    if response.has_focus() {
        let step = ui.input(|input| {
            i32::from(input.key_pressed(egui::Key::ArrowUp)) - i32::from(input.key_pressed(egui::Key::ArrowDown))
        });
        *volume = (*volume + step as f32).clamp(0.0, 100.0);
    }
    if response.double_clicked() {
        *volume = 100.0;
    }
    let center = rect.center();
    let angle = egui::lerp(0.75..=2.25, *volume / 100.0) * std::f32::consts::PI;
    let pointer = Vec2::new(angle.cos(), angle.sin());
    let style = ui.style().interact(&response);
    ui.painter().circle(center, 10.0, style.bg_fill, style.bg_stroke);
    ui.painter().line_segment([center, center + pointer * 7.5], Stroke::new(1.5_f32, TEXT));
    response.on_hover_text(format!("Headphones {} · Drag up or down", fader_tooltip(*volume)));
}

pub(crate) fn mixer_panel(ctx: &egui::Context, s: &mut Switcher, master: [f32; 2], monitor: &mut bool, controls: &mut MixerControls) {
    let width = (ctx.available_rect().width() / 3.0).clamp(260.0, 760.0);
    egui::SidePanel::right("mixer")
        .default_width(width)
        .width_range(240.0..=ctx.available_rect().width() * 0.55)
        .frame(egui::Frame::new().fill(ctx.style().visuals.window_fill()).inner_margin(egui::Margin::same(3)))
        .show(ctx, |ui| {
            let follow_id = ui.make_persistent_id("follow-input-category");
            let mut follow = ui.data(|data| data.get_temp::<bool>(follow_id)).unwrap_or(false);
            ui.allocate_ui_with_layout(Vec2::new(ui.available_width(), 18.0), egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add(egui::Label::new(RichText::new(" Audio Mixer ").strong()
                    .color(Color32::WHITE).background_color(Color32::from_rgb(0, 100, 0))))
                    .context_menu(|ui| {
                        if ui.checkbox(&mut follow, "Follow input categories").changed() {
                            ui.data_mut(|data| data.insert_temp(follow_id, follow));
                            ui.close_menu();
                        }
                    });
            });
            let (line, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 2.0), Sense::hover());
            ui.painter().rect_filled(line, 0.0, Color32::from_rgb(0, 100, 0));
            let height = (ui.available_height() - 10.0).clamp(146.0, 190.0);
            egui::ScrollArea::horizontal().auto_shrink([false, true]).show(ui, |ui| {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    if mixer_section(ui, "OUTPUTS", height) {
                        let open = mixer_strip(ui, "Master", &mut s.master_volume, &mut s.master_on,
                            master, None, height, Some((&mut *monitor, &mut *controls)));
                        if open {
                            controls.settings = Some(MixerSettings::Master);
                        }
                    }
                    if mixer_section(ui, "INPUTS", height) {
                        let category = if follow { s.filter } else { None };
                        for (index, input) in s.inputs.iter_mut().enumerate()
                            .filter(|(_, i)| i.kind.has_audio() && !i.audio_effects.hide_in_mixer
                                && category.is_none_or(|c| i.category == Some(c)))
                        {
                            let name = format!("{} {}", index + 1, input.title);
                            let strip = MixerInputControls {
                                buses: [&mut input.bus_m, &mut input.bus_a, &mut input.bus_b],
                                solo: &mut input.solo,
                                solo_pfl: &mut input.solo_pfl,
                                auto: &mut input.auto_mix_audio,
                            };
                            if mixer_strip(ui, &name, &mut input.volume, &mut input.audio_on, input.level,
                                Some(strip), height, None)
                            {
                                controls.settings = Some(MixerSettings::Input(input.id));
                            }
                        }
                    }
                });
            });
        });
}

pub(crate) fn mixer_section(ui: &mut egui::Ui, name: &str, height: f32) -> bool {
    let id = ui.make_persistent_id(name);
    let mut open = ui.data(|data| data.get_temp::<bool>(id)).unwrap_or(true);
    let (rect, response) = ui.allocate_exact_size(Vec2::new(22.0, height), Sense::click());
    if response.on_hover_text(format!("{} {name}", if open { "Collapse" } else { "Expand" })).clicked() {
        open = !open;
        ui.data_mut(|data| data.insert_temp(id, open));
    }
    let p = ui.painter();
    p.rect_filled(rect, 0.0, if open { Color32::from_rgb(0, 103, 169) } else { BTN });
    let galley = p.layout_no_wrap(name.to_owned(), egui::FontId::proportional(11.0), Color32::WHITE);
    let pos = rect.center() + Vec2::new(-galley.size().y / 2.0, galley.size().x / 2.0);
    p.add(egui::epaint::TextShape::new(pos, galley, Color32::WHITE)
        .with_angle(-std::f32::consts::FRAC_PI_2));
    open
}

pub(crate) struct MixerInputControls<'a> {
    pub(crate) buses: [&'a mut bool; 3],
    pub(crate) solo: &'a mut bool,
    pub(crate) solo_pfl: &'a mut bool,
    pub(crate) auto: &'a mut bool,
}

pub(crate) fn mixer_strip(ui: &mut egui::Ui, name: &str, volume: &mut f32, on: &mut bool, levels: [f32; 2],
    input: Option<MixerInputControls<'_>>, height: f32, monitor: Option<(&mut bool, &mut MixerControls)>) -> bool
{
    let master = input.is_none();
    let mut input = input;
    let mut monitor = monitor;
    let width = 98.0;
    egui::Frame::new().fill(Color32::from_rgb(13, 18, 23)).inner_margin(2).show(ui, |ui| ui.vertical(|ui| {
        ui.set_width(width);
        ui.spacing_mut().item_spacing = Vec2::new(2.0, 2.0);
        let header = if master { Color32::from_rgb(0, 100, 0) } else { BTN };
        let (title, _) = ui.allocate_exact_size(Vec2::new(width, 17.0), Sense::hover());
        ui.painter().rect_filled(title, 0.0, header);
        ui.scope_builder(egui::UiBuilder::new().max_rect(title).layout(egui::Layout::centered_and_justified(egui::Direction::LeftToRight)), |ui| {
            ui.add(egui::Label::new(RichText::new(name).size(11.0).strong().color(Color32::WHITE))
                .truncate()).on_hover_text(name);
        });
        let meter_height = height - 48.0;
        let mut settings = false;
        ui.horizontal_top(|ui| {
            ui.vertical(|ui| {
                ui.add_space(13.0);
                settings = ui.add_sized([24.0, 24.0], egui::Button::new("⚙"))
                    .on_hover_text("Audio settings").clicked();
                if let Some((_, controls)) = monitor.as_mut() {
                    ui.add_space((meter_height - 90.0).max(0.0));
                    if ui.add_sized([24.0, 24.0], egui::Button::new("i")).on_hover_text("Audio Engine statistics").clicked() {
                        controls.statistics = true;
                    }
                } else if let Some(input) = input.as_mut() {
                    ui.add_space((meter_height - 113.0).max(0.0));
                    let solo = ui.add_sized([24.0, 19.0], egui::Button::new("S").selected(*input.solo))
                        .on_hover_text("Solo in headphones");
                    solo.context_menu(|ui| {
                        if ui.checkbox(input.solo_pfl, "Solo PFL (pre-fader)").changed() {
                            ui.close_menu();
                        }
                    });
                    if solo.clicked() {
                        *input.solo = !*input.solo;
                    }
                    if ui.add_sized([24.0, 19.0], egui::Button::new("↔").selected(*input.auto))
                        .on_hover_text("Automatically mix audio with Program").clicked()
                    {
                        *input.auto = !*input.auto;
                    }
                }
                if ui.add_sized([24.0, 24.0], egui::Button::new(if *on { "♪" } else { "×" })
                    .fill(if *on { Color32::from_rgb(0, 100, 0) } else { BTN }))
                    .on_hover_text(if *on { "Mute" } else { "Unmute" }).clicked()
                {
                    *on = !*on;
                }
            });
            let (scale, _) = ui.allocate_exact_size(Vec2::new(8.0, meter_height), Sense::hover());
            let p = ui.painter();
            for tick in 0..=10 {
                let y = egui::lerp((scale.top() + 6.0)..=(scale.bottom() - 6.0), tick as f32 / 10.0);
                let length = if tick % 5 == 0 { 6.0 } else { 3.0 };
                p.hline((scale.right() - length)..=scale.right(), y, Stroke::new(1.0_f32, TEXT_DIM));
            }
            ui.spacing_mut().slider_width = meter_height;
            ui.spacing_mut().slider_rail_height = 3.0;
            ui.add(egui::Slider::new(volume, 0.0..=100.0).vertical().show_value(false)
                .handle_shape(egui::style::HandleShape::Rect { aspect_ratio: 0.48 }))
                .on_hover_text(fader_tooltip(*volume));
            for (label, level) in ["Left", "Right"].into_iter().zip(levels) {
                let (r, hover) = ui.allocate_exact_size(Vec2::new(10.0, meter_height), Sense::hover());
                let db = 20.0 * level.log10();
                render::meter(ui.painter(), r, meter_fraction(level));
                hover.on_hover_text(if level > 0.0 { format!("{label} {db:.1} dBFS") } else { format!("{label} −∞ dBFS") });
            }
        });
        ui.horizontal(|ui| {
            if let Some(input) = input {
                for ((name, bus), enabled) in [("M", "Master"), ("A", "Bus A"), ("B", "Bus B")].into_iter().zip(input.buses) {
                    if ui.add_sized([25.0, 18.0], egui::Button::new(name).selected(*enabled))
                        .on_hover_text(format!("Route to {bus}")).clicked() { *enabled = !*enabled; }
                }
            } else if let Some((monitor, controls)) = monitor {
                if ui.add_sized([25.0, 18.0], egui::Button::new("HP").selected(*monitor))
                    .on_hover_text("Headphone monitoring through the system output").clicked()
                {
                    *monitor = !*monitor;
                }
                headphone_knob(ui, &mut controls.headphones);
                egui::ComboBox::from_id_salt("audio-monitor-bus").width(35.0)
                    .selected_text(AUDIO_BUS_NAMES[usize::from(controls.bus)])
                    .show_ui(ui, |ui| {
                        for (index, label) in AUDIO_BUS_NAMES.into_iter().enumerate() {
                            ui.selectable_value(&mut controls.bus, index as u8, label);
                        }
                    });
            }
        });
        settings
    }).inner).inner
}
