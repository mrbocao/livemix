//! Commands that use legacy function names and LiveMix's existing inputs and routes.
use crate::model::{Input, Kind, Layer, Switcher, LAYERS, MV_AUTO, OUTPUT_COUNT, mv_layout_boxes,
    SRC_MV1, SRC_MV2, SRC_OUTPUT, SRC_PREVIEW};
use crate::replay::Action;

pub const EXAMPLES: &str = "ActiveInput 1 · Effect1 · MasterAudioOn · SoloOn 1 · AudioBusOn 1 A · SetBalance 1 0 · SetGain 1 3\n\
InputPreviewShow 1 · InputPreviewHide · SetInputName 1 Camera One · SetText 1 Title.Text Updated headline\n\
SetLayer 1 2 3 · LayerOnOff 1 2 · SetLayer2Width 1 640 · SetLayer2Crop 1 0,0,1,1 · SetLayerDynamicZoom 1 2 0.5\n\
SetOutput2 Preview · SetOutputFullscreen2 MultiView1 · StartSRTOutput 2 · StopSRTOutput 2 · StartNDIOutput 1 · StopNDIOutput 1 · StartOMTOutput 1 · StopOMTOutput 1\n\
ReplayPlayEventToOutput 0 · ReplaySetSelectedEventText Great save · ReplayToggleSelectedEventCamera2 · ReplayDeleteLastEvent\n\
TeleprompterPlayPause · TeleprompterFaster · TeleprompterSlower 10 · TeleprompterSpeed 40 · TeleprompterScroll -3 · TeleprompterHome · TeleprompterEnd\n\
TeleprompterBigger · TeleprompterSmaller · TeleprompterFlipSides · TeleprompterFlipVertical · TeleprompterLoop · TeleprompterSpeed {value}
\nStartCountdown 1 · PauseCountdown 1 · StopCountdown 1 · SetCountdown 1 00:10:00 · AdjustCountdown 1 -30 · ChangeCountdown 1 00:05:00 Time";

fn parse_index(text: &str, count: usize) -> Result<usize, String> {
    text.parse::<usize>().ok().and_then(|n| n.checked_sub(1)).filter(|&n| n < count)
        .ok_or_else(|| format!("Expected a number from 1 to {count}, got {text:?}"))
}

pub fn replay_speed(text: &str) -> Result<u8, String> {
    let value = scalar(text)?;
    if !(0.0..=100.0).contains(&value) { return Err("Invalid Replay speed".into()); }
    Ok((if value <= 1.0 { value * 100.0 } else { value }).round() as u8)
}

fn scalar(text: &str) -> Result<f32, String> {
    text.parse::<f32>().ok().filter(|value| value.is_finite())
        .ok_or_else(|| format!("Invalid value {text:?}"))
}

fn crop(text: &str) -> Result<[f32; 4], String> {
    let mut coordinates = text.split(',');
    let mut result = [0.0; 4];
    for value in &mut result {
        *value = scalar(coordinates.next().ok_or("Enter four crop coordinates")?)?.clamp(0.0, 1.0);
    }
    if coordinates.next().is_some() || result[0] > result[2] || result[1] > result[3] {
        return Err("Crop must be x1,y1,x2,y2 with the first corner before the second".into());
    }
    Ok(result)
}

fn layer_transform(layer: &mut Layer, property: &str, value: &str, size: (u32, u32)) -> Result<(), String> {
    if property == "crop" {
        layer.place.crop = crop(value)?;
        return Ok(());
    }
    let [width, height] = [size.0 as f32, size.1 as f32];
    if property == "rectangle" {
        let values = value.split(',').map(scalar).collect::<Result<Vec<_>, _>>()?;
        let [x, y, w, h] = values.as_slice() else { return Err("Enter X,Y,Width,Height in pixels".into()); };
        if *w <= 0.0 || *h <= 0.0 { return Err("Layer width and height must be positive".into()); }
        layer.scale = [(*w / width / layer.place.zoom).clamp(0.0025, 5.0),
            (*h / height / layer.place.zoom).clamp(0.0025, 5.0)];
        layer.place.pan_x = (2.0 * (*x + *w / 2.0) / width - 1.0).clamp(-2.0, 2.0);
        layer.place.pan_y = (1.0 - 2.0 * (*y + *h / 2.0) / height).clamp(-2.0, 2.0);
        return Ok(());
    }
    let value = scalar(value)?;
    match property {
        "zoom" => layer.place.zoom = value.clamp(0.0025, 5.0),
        "panx" => layer.place.pan_x = value.clamp(-2.0, 2.0),
        "pany" => layer.place.pan_y = value.clamp(-2.0, 2.0),
        "x" => layer.place.pan_x = (2.0 * value / width + layer.scale[0] * layer.place.zoom - 1.0).clamp(-2.0, 2.0),
        "y" => layer.place.pan_y = (1.0 - 2.0 * value / height - layer.scale[1] * layer.place.zoom).clamp(-2.0, 2.0),
        "width" | "height" => {
            if value <= 0.0 { return Err("Layer width and height must be positive".into()); }
            let axis = usize::from(property == "height");
            layer.scale[axis] = (value / [width, height][axis] / layer.place.zoom).clamp(0.0025, 5.0);
        }
        "cropx1" => layer.place.crop[0] = value.clamp(0.0, layer.place.crop[2]),
        "cropy1" => layer.place.crop[1] = value.clamp(0.0, layer.place.crop[3]),
        "cropx2" => layer.place.crop[2] = value.clamp(layer.place.crop[0], 1.0),
        "cropy2" => layer.place.crop[3] = value.clamp(layer.place.crop[1], 1.0),
        _ => return Err(format!("Unknown layer property {property:?}")),
    }
    Ok(())
}

fn layer_property(name: &str) -> bool {
    matches!(name, "zoom" | "panx" | "pany" | "x" | "y" | "width" | "height" | "crop"
        | "cropx1" | "cropx2" | "cropy1" | "cropy2" | "rectangle")
}

fn has_input(op: &str) -> bool {
    matches!(op, "activeinput" | "inputpreviewshow" | "inputpreviewshowhide" | "mirroron" | "mirroroff"
        | "deinterlaceon" | "deinterlaceoff" | "autoplayon" | "autoplayoff" | "autopauseon" | "autopauseoff"
        | "autorestarton" | "autorestartoff" | "soloon" | "solooff" | "solo" | "solopfl"
        | "startcountdown" | "stopcountdown" | "pausecountdown" | "suspendcountdown")
}

fn has_value(op: &str) -> bool {
    matches!(op, "setgain" | "setbalance" | "setalpha" | "setccsaturation" | "setframedelay"
        | "setposition" | "setcrop" | "setinputname" | "settext" | "setcolor" | "moveinput" | "settimingmode" | "settimingclass" | "titlebeginanimation"
        | "setcountdown" | "changecountdown" | "adjustcountdown"
        | "setlayer" | "layeron" | "layeroff" | "layeronoff" | "movelayer" | "audiobus" | "audiobuson"
        | "audiobusoff" | "setmultiviewoverlay" | "multiviewoverlay" | "multiviewoverlayon" | "multiviewoverlayoff")
        || op.strip_prefix("setlayer").is_some_and(|rest| {
            if let Some(property) = rest.strip_prefix("dynamic") { return layer_property(property); }
            let digit_count = rest.bytes().take_while(u8::is_ascii_digit).count();
            parse_index(&rest[..digit_count], LAYERS).is_ok() && layer_property(&rest[digit_count..])
        })
}

pub fn template_action(function: &str, input: Option<&str>, value: &str) -> Option<String> {
    let op = function.to_ascii_lowercase();
    if has_input(&op) { return Some(format!("{function} {}", input?)); }
    if has_value(&op) && !value.trim().is_empty() {
        return Some(format!("{function} {} {}", input?, value));
    }
    let param = if value.is_empty() { input } else { Some(value) };
    match op.as_str() {
        "setoutput2" | "setoutput3" | "setoutput4" | "setoutputexternal2"
        | "setoutputfullscreen" | "setoutputfullscreen2" | "startsrtoutput" | "stopsrtoutput"
        | "startndioutput" | "stopndioutput" | "startomtoutput" | "stopomtoutput"
        | "replayplayevent" | "replayplayeventtooutput" | "replaysetselectedeventtext"
        | "replaysetlasteventtext" | "replayupdateselectedspeedfromvalue" =>
            Some(format!("{function} {}", param?)),
        "addinput" | "openpreset" | "lastpreset" | "inputpreviewhide" | "masteraudioon" | "masteraudiooff"
        | "soloalloff" | "effect1" | "effect2" | "effect3" | "effect4"
        | "replayswapchannels" | "replaydeletelastevent" | "replayupdateselectedspeed"
        | "replayupdateselectedspeeddefault" | "replaystopevents" | "replayplay" | "replaypause" => Some(function.into()),
        _ if replay_angle(&op).is_some() => Some(function.into()),
        _ => None,
    }
}

fn replay_angle(op: &str) -> Option<(bool, usize)> {
    for (prefix, selected) in [("replaytoggleselectedeventcamera", true), ("replaytogglelasteventcamera", false)] {
        if let Some(camera) = op.strip_prefix(prefix).and_then(|arg| parse_index(arg, 8).ok()) {
            return Some((selected, camera));
        }
    }
    None
}

fn event_for(s: &Switcher, selected: bool) -> Result<crate::replay::Event, String> {
    let event = if selected {
        s.replay_events.iter().find(|event| Some(event.id) == s.replay_event)
    } else { s.replay_events.iter().max_by_key(|event| (event.end, event.id)) };
    event.cloned().ok_or_else(|| "Replay event not available".into())
}

pub fn run(
    s: &mut Switcher, op: &str, args: &[&str], target: impl Fn(&Switcher, &str) -> Option<u32>, now: f64,
) -> Result<bool, String> {
    let arg = |index| args.get(index).copied().ok_or_else(|| format!("Missing argument {}", index + 1));
    let input = |s: &Switcher, index| {
        let name = arg(index)?;
        target(s, name).ok_or_else(|| format!("Input {name} is unavailable"))
    };
    let text = |start| args.get(start..).filter(|words| !words.is_empty())
        .map(|words: &[&str]| words.join(" ")).ok_or_else(|| "Missing text".to_owned());
    let source = |s: &Switcher, index| -> Result<u32, String> {
        match arg(index)?.to_ascii_lowercase().as_str() {
            "program" | "output" | "0" => Ok(SRC_OUTPUT),
            "preview" => Ok(SRC_PREVIEW),
            "multiview1" => Ok(SRC_MV1),
            "multiview2" => Ok(SRC_MV2),
            _ => Ok(input(s, index)? + 1),
        }
    };
    if let Some(slot) = op.strip_prefix("effect").and_then(|n| parse_index(n, s.transitions.len()).ok()) {
        s.start_transition_button(slot);
        return Ok(true);
    }
    if let Some((selected, camera)) = replay_angle(op) {
        if s.replay_read_only { return Err("Replay session is read-only".into()); }
        let mut event = event_for(s, selected)?;
        event.angles[camera] = !event.angles[camera];
        s.replay_command = Some(Action::SaveEvent(event));
        return Ok(true);
    }
    match op {
        "activeinput" => s.cut_direct(input(s, 0)?),
        "addinput" => s.add_dialog.open = true,
        "openpreset" | "lastpreset" => {
            if s.outputs_busy() { return Err("Stop active outputs before opening a preset".into()); }
            if op == "lastpreset" { s.load_last_preset(); }
            else { s.browse_req = Some(crate::media::PickKind::PresetOpen); }
        }
        "inputpreviewhide" => s.input_preview = None,
        "inputpreviewshow" | "inputpreviewshowhide" => {
            let id = input(s, 0)?;
            s.input_preview = if op == "inputpreviewshowhide" && s.input_preview == Some(id) { None } else { Some(id) };
        }
        "masteraudioon" | "masteraudiooff" => s.master_on = op == "masteraudioon",
        "soloalloff" => { for item in &mut s.inputs { item.solo = false; } }
        "mirroron" | "mirroroff" | "deinterlaceon" | "deinterlaceoff"
        | "autoplayon" | "autoplayoff" | "autopauseon" | "autopauseoff" | "autorestarton" | "autorestartoff"
        | "soloon" | "solooff" | "solo" | "solopfl" => {
            let id = input(s, 0)?;
            let item = s.input_mut(id).unwrap();
            let on = op.ends_with("on");
            match op {
                "mirroron" | "mirroroff" => item.mirror = on,
                "deinterlaceon" | "deinterlaceoff" => item.deinterlace = on,
                "autoplayon" | "autoplayoff" => item.play_active = on,
                "autopauseon" | "autopauseoff" => item.pause_preview = on,
                "autorestarton" | "autorestartoff" => item.restart_active = on,
                "solo" => item.solo = !item.solo,
                "solopfl" => { item.solo_pfl = true; item.solo = !item.solo; }
                _ => item.solo = on,
            }
        }
        "setgain" | "setbalance" | "setalpha" | "setccsaturation" | "setframedelay" | "setposition" | "setcrop" => {
            let id = input(s, 0)?;
            let item = s.input_mut(id).unwrap();
            if op == "setcrop" { item.place.crop = crop(arg(1)?)?; }
            else {
                let value = scalar(arg(1)?)?;
                match op {
                    "setgain" => item.audio_effects.gain_db = value.clamp(-60.0, 24.0),
                    "setbalance" => item.audio_effects.pan = value.clamp(-1.0, 1.0),
                    "setalpha" => item.colour_adjust.alpha = value.clamp(0.0, 1.0) - 1.0,
                    "setccsaturation" => item.colour_adjust.saturation = value.clamp(-1.0, 1.0),
                    "setframedelay" => item.delay_frames = value.clamp(0.0, 300.0).round() as u32,
                    _ => {
                        item.seek_ms = Some(value.clamp(0.0, item.duration.max(0.0) * 1000.0) as u64);
                    }
                }
            }
        }
        "audiobus" | "audiobuson" | "audiobusoff" => {
            let id = input(s, 0)?;
            let item = s.input_mut(id).unwrap();
            let bus = match arg(1)?.to_ascii_lowercase().as_str() {
                "m" | "master" => &mut item.bus_m, "a" => &mut item.bus_a, "b" => &mut item.bus_b,
                "c" => &mut item.extra_buses[0], "d" => &mut item.extra_buses[1],
                "e" => &mut item.extra_buses[2], "f" => &mut item.extra_buses[3], "g" => &mut item.extra_buses[4],
                _ => return Err("Available audio buses are M and A–G".into()),
            };
            *bus = if op == "audiobus" { !*bus } else { op == "audiobuson" };
        }
        "titlebeginanimation" => {
            let id = input(s, 0)?;
            let page = arg(1)?.to_ascii_lowercase();
            let number = page.strip_prefix("page").and_then(|number| number.parse::<usize>().ok()).ok_or("Use Page1, Page2…")?;
            s.input_mut(id).unwrap().begin_gt_page(number, now)?;
        }
        "settimingmode" | "settimingclass" => {
            let id = input(s, 0)?;
            let item = s.input_mut(id).unwrap();
            crate::timing::command(item, if op == "settimingmode" { "mode" } else { "class" }, &text(1)?)?;
        }
        "setinputname" | "settext" | "setcolor" => {
            let id = input(s, 0)?;
            let item = s.input_mut(id).unwrap();
            match op {
                "setinputname" => item.title = text(1)?,
                "settext" => set_title_text(item, arg(1)?, text(2)?, now)?,
                _ => {
                    let hex = arg(1)?.trim_start_matches('#');
                    let rgb = u32::from_str_radix(hex, 16).ok().filter(|_| hex.len() == 6)
                        .ok_or("Expected #RRGGBB")?;
                    if let Kind::Colour(colour) = &mut item.kind {
                        let [_, r, g, b] = rgb.to_be_bytes();
                        *colour = eframe::egui::Color32::from_rgb(r, g, b);
                    } else { return Err("SetColor requires a Colour input".into()); }
                }
            }
        }
        // Title countdowns (vMix.Countdown). `StartCountdown 1 [field]`, `SetCountdown 1 00:10:00 [field]`,
        // `ChangeCountdown 1 00:05:00 [field]`, `AdjustCountdown 1 -30 [field]` (whole seconds,
        // ×1000 like kzzzzzs at IL_25c6). The field is a name or index; the first field by default.
        "startcountdown" | "stopcountdown" | "pausecountdown" | "suspendcountdown"
        | "setcountdown" | "changecountdown" | "adjustcountdown" => {
            let id = input(s, 0)?;
            let item = s.input_mut(id).unwrap();
            let takes_value = matches!(op, "setcountdown" | "changecountdown" | "adjustcountdown");
            let value = if takes_value { Some(arg(1)?) } else { None };
            let field = item.countdown_field(args.get(if takes_value { 2 } else { 1 }).copied())?;
            let countdown = item.countdowns.entry(field).or_default();
            match op {
                "startcountdown" => countdown.start(now),
                "stopcountdown" => countdown.stop(),
                "pausecountdown" => countdown.pause(now),
                "suspendcountdown" => countdown.suspend(now),
                "setcountdown" => countdown.set_duration(crate::countdown::parse_time(value.unwrap())
                    .ok_or("Enter a time such as 00:10:00")?),
                "changecountdown" => countdown.change(crate::countdown::parse_time(value.unwrap())
                    .ok_or("Enter a time such as 00:05:00")?, now),
                _ => {
                    let seconds: i64 = value.unwrap().parse().map_err(|_| "Enter whole seconds, e.g. 30 or -30")?;
                    countdown.adjust(seconds.saturating_mul(1000), now);
                }
            }
            item.tick_countdowns(now);
        }
        "moveinput" => s.move_input(input(s, 0)?, input(s, 1)?),
        "setlayer" | "layeron" | "layeroff" | "layeronoff" | "movelayer" => {
            let id = input(s, 0)?;
            let layer = parse_index(arg(1)?, LAYERS)?;
            if op == "setlayer" {
                let source = if arg(2)? == "0" { None } else { Some(input(s, 2)?) };
                if source == Some(id) { return Err("An input cannot be its own layer".into()); }
                let entry = &mut s.input_mut(id).unwrap().layers[layer];
                entry.input = source;
                entry.on = source.is_some();
            } else {
                let layers = &mut s.input_mut(id).unwrap().layers;
                if op == "movelayer" { layers.swap(layer, parse_index(arg(2)?, LAYERS)?); }
                else { layers[layer].on = if op == "layeronoff" { !layers[layer].on } else { op == "layeron" }; }
            }
        }
        "setoutput2" | "setoutput3" | "setoutput4" | "setoutputexternal2" => {
            let channel = match op { "setoutput3" => 2, "setoutput4" => 3, _ => 1 };
            s.cfg.outputs[channel].source = source(s, 0)?;
        }
        "setoutputfullscreen" | "setoutputfullscreen2" => {
            let slot = usize::from(op.ends_with('2'));
            s.cfg.fs_source[slot] = source(s, 0)?;
        }
        "setmultiviewoverlay" | "multiviewoverlay" | "multiviewoverlayon" | "multiviewoverlayoff" => {
            let view = parse_index(arg(0)?, 2)?;
            let defaults = mv_layout_boxes(s.cfg.mv_layout[view]);
            let slot = parse_index(arg(1)?, defaults.len())?;
            let current = s.cfg.mv_boxes[view].get(slot).copied().unwrap_or(defaults[slot].1);
            let route = match op {
                "setmultiviewoverlay" | "multiviewoverlayon" => source(s, 2)?,
                "multiviewoverlayoff" => MV_AUTO,
                _ if current != MV_AUTO => MV_AUTO,
                _ => source(s, 2)?,
            };
            if matches!(route, SRC_MV1 | SRC_MV2) { return Err("MultiView boxes cannot contain a MultiView".into()); }
            let boxes = &mut s.cfg.mv_boxes[view];
            boxes.extend(defaults.iter().skip(boxes.len()).map(|entry| entry.1));
            boxes[slot] = route;
        }
        "startsrtoutput" | "stopsrtoutput" => {
            let channel = parse_index(arg(0)?, OUTPUT_COUNT)?;
            s.srt_active[channel] = op == "startsrtoutput";
        }
        // The NDI and OMT outputs of a route can be started and stopped like the SRT ones, so a
        // control surface or a script does not have to click the button in Settings.
        "startndioutput" | "stopndioutput" => {
            let channel = parse_index(arg(0)?, OUTPUT_COUNT)?;
            s.cfg.ndi_outputs[channel] = op == "startndioutput";
        }
        "startomtoutput" | "stopomtoutput" => {
            let channel = parse_index(arg(0)?, OUTPUT_COUNT)?;
            s.cfg.omt_outputs[channel] = op == "startomtoutput";
        }
        "replayswapchannels" => {
            s.replay_cameras.swap(0, 1);
            s.replay_speed.swap(0, 1);
        }
        "replayplayevent" | "replayplayeventtooutput" => {
            let offset = arg(0)?.parse::<usize>().map_err(|_| "Expected a Replay event offset")?;
            let mut events: Vec<_> = s.replay_events.iter().collect();
            events.sort_unstable_by_key(|event| std::cmp::Reverse((event.end, event.id)));
            let event = events.get(offset).ok_or("Replay event not available")?;
            s.replay_command = Some(Action::Play { event: event.id, program: op.ends_with("tooutput") });
        }
        "replaydeletelastevent" | "replaysetselectedeventtext" | "replaysetlasteventtext"
        | "replayupdateselectedspeed" | "replayupdateselectedspeeddefault" | "replayupdateselectedspeedfromvalue" => {
            if s.replay_read_only { return Err("Replay session is read-only".into()); }
            let mut event = event_for(s, op.contains("selected"))?;
            s.replay_command = Some(match op {
                "replaydeletelastevent" => Action::DeleteEvent(event.id),
                "replayupdateselectedspeeddefault" => { event.speed = 100; Action::SaveEvent(event) }
                "replayupdateselectedspeed" => {
                    event.speed = s.replay_speed[s.replay_channel.min(1)].max(1);
                    Action::SaveEvent(event)
                }
                "replayupdateselectedspeedfromvalue" => {
                    event.speed = replay_speed(arg(0)?)?.max(1);
                    Action::SaveEvent(event)
                }
                _ => { event.description = text(0)?; Action::SaveEvent(event) }
            });
        }
        "replayexportlastevent" => {
            let event = event_for(s, false)?.id;
            s.replay_command = Some(Action::Export { event, angle: s.replay_cameras[s.replay_channel.min(1)] });
        }
        "replayjumptonow" => s.replay_command = Some(Action::Live),
        "teleprompterplaypause" | "teleprompterfaster" | "teleprompterslower" | "teleprompterspeed"
        | "teleprompterscroll" | "teleprompterbigger" | "telepromptersmaller" | "teleprompterstart"
        | "teleprompterstop" | "teleprompterhome" | "teleprompterend" | "teleprompterloop"
        | "teleprompterfliptext" | "teleprompterflipvertical" | "teleprompterflipsides" => {
            // "TeleprompterSpeed 40" sets the speed of the default prompter; "TeleprompterSpeed 2 40" names input 2.
            let lone_value = args.len() == 1 && matches!(op, "teleprompterspeed" | "teleprompterscroll");
            let named = if lone_value { None } else { args.first().copied() };
            let Some((id, at)) = prompter_target(s, named, &target) else {
                // The default keys are bound whether or not a script is on the desk.
                return Ok(true);
            };
            let value = args.get(at).copied();
            let item = s.input_mut(id).unwrap();
            let lines = if let Kind::Teleprompter(cfg) = &item.kind { cfg.lines() } else { 0.0 };
            let Kind::Teleprompter(cfg) = &mut item.kind else { unreachable!() };
            let step = |default: f32| value.map_or(Ok(default), scalar);
            match op {
                "teleprompterplaypause" => item.playing = !item.playing,
                "teleprompterstart" => item.playing = true,
                "teleprompterstop" => item.playing = false,
                "teleprompterhome" => item.pos = 0.0,
                "teleprompterend" => item.pos = lines.max(0.0),
                "teleprompterloop" => item.loop_on = !item.loop_on,
                "teleprompterfaster" => cfg.lines_per_min = (cfg.lines_per_min + step(5.0)?).clamp(0.0, 240.0),
                "teleprompterslower" => cfg.lines_per_min = (cfg.lines_per_min - step(5.0)?).clamp(0.0, 240.0),
                "teleprompterspeed" => cfg.lines_per_min = scalar(value.ok_or("Missing speed in lines per minute")?)?.clamp(0.0, 240.0),
                "teleprompterscroll" => {
                    let moved = item.pos + scalar(value.ok_or("Missing number of lines")?)?;
                    item.pos = if lines > 0.0 { moved.clamp(0.0, lines) } else { moved.max(0.0) };
                }
                "teleprompterbigger" => cfg.size = (cfg.size + step(0.01)?).clamp(0.02, 0.25),
                "telepromptersmaller" => cfg.size = (cfg.size - step(0.01)?).clamp(0.02, 0.25),
                "teleprompterfliptext" | "teleprompterflipsides" => cfg.mirror_x = !cfg.mirror_x,
                _ => cfg.flip_y = !cfg.flip_y,
            }
        }
        _ => {
            let Some(rest) = op.strip_prefix("setlayer") else { return Ok(false); };
            let (layer, property, value_index) = if let Some(property) = rest.strip_prefix("dynamic") {
                (parse_index(arg(1)?, LAYERS)?, property, 2)
            } else {
                let digit_count = rest.bytes().take_while(u8::is_ascii_digit).count();
                let Ok(layer) = parse_index(&rest[..digit_count], LAYERS) else { return Ok(false); };
                (layer, &rest[digit_count..], 1)
            };
            if !layer_property(property) { return Ok(false); }
            let id = input(s, 0)?;
            let size = s.cfg.out_dims();
            layer_transform(&mut s.input_mut(id).unwrap().layers[layer], property, arg(value_index)?, size)?;
        }
    }
    Ok(true)
}

/// The Teleprompter a command acts on: the one named by the first argument, otherwise the one on
/// Output, otherwise the first one. Returns the id and the index of the command's own value.
fn prompter_target(s: &Switcher, first: Option<&str>, target: &impl Fn(&Switcher, &str) -> Option<u32>) -> Option<(u32, usize)> {
    let is_prompter = |id: u32| s.input(id).is_some_and(|input| matches!(input.kind, Kind::Teleprompter(_)));
    if let Some(id) = first.and_then(|name| target(s, name)).filter(|id| is_prompter(*id)) {
        return Some((id, 1));
    }
    let id = s.output.filter(|id| is_prompter(*id))
        .or_else(|| s.inputs.iter().find(|input| matches!(input.kind, Kind::Teleprompter(_))).map(|input| input.id))?;
    Some((id, 0))
}

fn set_title_text(input: &mut Input, field: &str, value: String, now: f64) -> Result<(), String> {
    match &mut input.kind {
        Kind::Title { text, sub } => match field.to_ascii_lowercase().as_str() {
            "text" | "title" => *text = value,
            "sub" | "subtitle" => *sub = value,
            _ => return Err("Unknown title field".into()),
        },
        Kind::GtTitle { document: Some(_), .. } => { input.set_gt_field(field, value, now)?; }
        _ => return Err("SetText requires a title input".into()),
    }
    Ok(())
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ndi_and_omt_outputs_start_and_stop_by_function() {
        let mut s = Switcher::empty();
        s.perform_action("StartNDIOutput 2", 0.0).unwrap();
        s.perform_action("StartOMTOutput 3", 0.0).unwrap();
        assert!(s.cfg.ndi_outputs[1] && s.cfg.omt_outputs[2] && !s.cfg.ndi_outputs[0]);
        s.perform_action("StopNDIOutput 2", 0.0).unwrap();
        s.perform_action("StopOMTOutput 3", 0.0).unwrap();
        assert!(!s.cfg.ndi_outputs[1] && !s.cfg.omt_outputs[2]);
        assert!(s.perform_action("StartNDIOutput 99", 0.0).is_err(), "an output that does not exist is refused");
    }

    #[test]
    fn the_web_state_carries_load_figures_without_labels() {
        let stats = crate::automation::Stats { render_ms: Some(7), cpu: Some(12), outputs: vec![("recording", 0), ("streaming", 3)] };
        let json = stats.to_json();
        assert_eq!(json["renderMs"], 7);
        assert_eq!(json["outputs"][1], serde_json::json!({ "type": "streaming", "dropped": 3 }));
        assert!(!json.to_string().contains("rtmp"), "no address or key may reach the state");
    }

    #[test]
    fn countdown_shortcuts_drive_a_title_field() {
        let mut s = Switcher::empty();
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../docs/examples/timing-tower/timing-tower.gtzip");
        let mut title = Input::new(0, "Clock", Kind::GtTitle { path: path.into(), texts: Default::default(), document: None });
        title.reload_gt().unwrap();
        s.add(title);
        s.perform_action("SetCountdown 1 00:01:30 Header.Event", 10.0).unwrap();
        s.perform_action("StartCountdown 1 Header.Event", 10.0).unwrap();
        let shown = |s: &Switcher| match &s.inputs[0].kind {
            Kind::GtTitle { texts, .. } => texts.get("Header.Event").cloned(),
            _ => None,
        };
        assert_eq!(shown(&s).as_deref(), Some("00:01:30"));
        s.inputs[0].tick_countdowns(40.0);
        assert_eq!(shown(&s).as_deref(), Some("00:01:00"));
        s.perform_action("AdjustCountdown 1 -30 Header.Event", 40.0).unwrap();
        s.inputs[0].tick_countdowns(40.0);
        assert_eq!(shown(&s).as_deref(), Some("00:00:30"));
        s.inputs[0].tick_countdowns(41.0);
        s.perform_action("PauseCountdown 1 Header.Event", 41.0).unwrap();
        s.inputs[0].tick_countdowns(60.0);
        assert_eq!(shown(&s).as_deref(), Some("00:00:29"));
        assert!(s.perform_action("StartCountdown 1 Nope", 61.0).is_err());
    }

    #[test]
    fn shortcuts_transform_and_persist_layer_dimensions() {
        let mut switcher = Switcher::demo();
        let (w, h) = switcher.cfg.out_dims();
        switcher.perform_action("SetLayer 1 10 2", 1.0).unwrap();
        switcher.perform_action(&format!("SetLayer10Width 1 {}", w / 2), 1.0).unwrap();
        switcher.perform_action(&format!("SetLayer10Height 1 {}", h / 2), 1.0).unwrap();
        switcher.perform_action("SetLayer10Crop 1 0.1,0.2,0.8,0.9", 1.0).unwrap();
        assert!(switcher.perform_action("SetLayer10Crop 1 0.9,0,0.1,1", 1.0).is_err());
        let expected = switcher.inputs[0].layers[9];
        assert_eq!(expected.scale, [0.5, 0.5]);
        assert_eq!(expected.place.crop, [0.1, 0.2, 0.8, 0.9]);
        let mut loaded = Switcher::empty();
        loaded.load_preset_text(&switcher.preset_text());
        assert_eq!(loaded.inputs[0].layers[9].scale, expected.scale);
        assert_eq!(loaded.inputs[0].layers[9].place, expected.place);
    }

    #[test]
    fn teleprompter_commands_use_the_default_prompter_or_a_named_one() {
        let mut s = Switcher::demo();
        // No Teleprompter on the desk: the keys do nothing and report no error.
        s.perform_action("TeleprompterFaster", 1.0).unwrap();
        let first = s.add(Input::new(0, "A", Kind::Teleprompter(Default::default())));
        let second = s.add(Input::new(0, "B", Kind::Teleprompter(Default::default())));
        let speed = |s: &Switcher, id| match &s.input(id).unwrap().kind {
            Kind::Teleprompter(cfg) => cfg.lines_per_min, _ => unreachable!(),
        };
        let number = |id| s.inputs.iter().position(|i| i.id == id).unwrap() + 1;
        let (n1, n2) = (number(first), number(second));
        s.perform_action("TeleprompterFaster", 1.0).unwrap();
        assert_eq!(speed(&s, first), 35.0, "the first prompter is the default");
        s.perform_action(&format!("TeleprompterSlower {n2} 10"), 1.0).unwrap();
        assert_eq!(speed(&s, second), 20.0);
        s.perform_action("TeleprompterSpeed 60", 1.0).unwrap();
        assert_eq!(speed(&s, first), 60.0, "a lone value is the speed, not an input number");
        s.perform_action(&format!("TeleprompterSpeed {n1} 400"), 1.0).unwrap();
        assert_eq!(speed(&s, first), 240.0);
        s.perform_action("TeleprompterPlayPause", 1.0).unwrap();
        assert!(s.input(first).unwrap().playing);
        s.perform_action("TeleprompterScroll -3", 1.0).unwrap();
        assert_eq!(s.input(first).unwrap().pos, 0.0, "never before the first line");
        s.perform_action("TeleprompterScroll 7", 1.0).unwrap();
        assert_eq!(s.input(first).unwrap().pos, 7.0);
        s.perform_action("TeleprompterHome", 1.0).unwrap();
        assert_eq!(s.input(first).unwrap().pos, 0.0);
        s.perform_action("TeleprompterFlipSides", 1.0).unwrap();
        assert!(matches!(&s.input(first).unwrap().kind, Kind::Teleprompter(cfg) if cfg.mirror_x));
        assert!(s.perform_action("TeleprompterSpeed", 1.0).is_err());
    }

    #[test]
    fn script_files_decode_utf8_utf16_and_windows_text() {
        use crate::model::decode_script;
        assert_eq!(decode_script(b"\xEF\xBB\xBFOl\xC3\xA1\r\nmundo"), "Olá\nmundo");
        assert_eq!(decode_script(&[0xFF, 0xFE, b'O', 0, 0xE1, 0, b'\r', 0, b'\n', 0, b'!', 0]), "Oá\n!");
        assert_eq!(decode_script(&[0xFE, 0xFF, 0, b'O', 0, 0xE1]), "Oá");
        // Windows-1252: "ação" with a curly quote.
        assert_eq!(decode_script(b"a\xE7\xE3o \x93ok\x94"), "ação “ok”");
    }

    #[test]
    fn teleprompter_keys_skip_bound_keys() {
        let mut keys = crate::model::default_shortcuts();
        let before = keys.len();
        let added = crate::model::add_teleprompter_shortcuts(&mut keys);
        assert_eq!(added, crate::model::TELEPROMPTER_KEYS.len());
        assert_eq!(crate::model::add_teleprompter_shortcuts(&mut keys), 0);
        assert_eq!(keys.len(), before + added);
    }

    #[test]
    fn routing_and_replay_accept_legacy_names() {
        let mut switcher = Switcher::demo();
        switcher.perform_action("SetOutput3 Preview", 1.0).unwrap();
        assert_eq!(switcher.cfg.outputs[2].source, SRC_PREVIEW);
        switcher.perform_action("SetOutputFullscreen2 MultiView1", 1.0).unwrap();
        assert_eq!(switcher.cfg.fs_source[1], SRC_MV1);
        switcher.perform_action("SetMultiViewOverlay 1 1 Preview", 1.0).unwrap();
        assert_eq!(switcher.cfg.mv_boxes[0][0], SRC_PREVIEW);
        for id in [4, 9] {
            switcher.replay_events.push(crate::replay::Event {
                id, start: 0, end: 100, description: String::new(), speed: 100, angles: [true; 8],
                ..Default::default()
            });
        }
        switcher.perform_action("ReplayPlayEventToOutput 0", 1.0).unwrap();
        assert!(matches!(switcher.replay_command, Some(Action::Play { event: 9, program: true })));
        switcher.replay_event = Some(4);
        switcher.perform_action("ReplayToggleSelectedEventCamera2", 1.0).unwrap();
        assert!(matches!(&switcher.replay_command, Some(Action::SaveEvent(event)) if event.id == 4 && !event.angles[1]));
    }
}
