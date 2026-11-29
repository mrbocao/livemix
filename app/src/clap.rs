//! Hosting CLAP effect plug-ins on audio inputs: finding them, running them and keeping their
//! settings in the project. CLAP is an open plug-in interface under the MIT licence; the
//! declarations come from the `clap-sys` crate.
//!
//! The structure (a library, a main-thread `Plugin`, a sound-thread `Processor`, a scan in a
//! separate process) follows the CLAP host of LiveCraft, which is MIT licensed
//! (see docs/THIRD-PARTY-MIT.txt). Plug-in editor windows are not hosted: parameters are edited
//! with sliders in the input's Audio Settings.
//!
//! CLAP gives each call a thread. `Plugin` belongs to the interface thread, and `Processor` to
//! whichever thread feeds an input's audio, one at a time.
use crate::audio::Stereo;
use clap_sys::audio_buffer::clap_audio_buffer;
use clap_sys::entry::clap_plugin_entry;
use clap_sys::events::*;
use clap_sys::ext::audio_ports::*;
use clap_sys::ext::latency::*;
use clap_sys::ext::log::*;
use clap_sys::ext::params::*;
use clap_sys::ext::state::*;
use clap_sys::factory::plugin_factory::*;
use clap_sys::host::clap_host;
use clap_sys::id::clap_id;
use clap_sys::plugin::*;
use clap_sys::process::*;
use clap_sys::stream::*;
use clap_sys::version::{CLAP_VERSION, clap_version_is_compatible};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char, c_void};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// Most frames handed to a plug-in in one call; longer blocks are cut.
const MAX_FRAMES: usize = 4096;

/// One plug-in found in a library, as a scan reports it.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug, Default)]
#[serde(default)]
pub struct PluginInfo {
    pub path: String,
    pub id: String,
    pub name: String,
    pub vendor: String,
    pub version: String,
    pub features: Vec<String>,
}

impl PluginInfo {
    /// Instruments make sound from notes, which nothing here sends.
    pub fn treats_sound(&self) -> bool {
        let has = |f: &str| self.features.iter().any(|x| x == f);
        has("audio-effect") || has("analyzer") || !has("instrument")
    }
}

/// A plug-in placed on an input, as the project keeps it.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug, Default)]
#[serde(default)]
pub struct PluginSlot {
    /// Identifies the slot inside its input, never reused.
    pub uid: u64,
    pub path: String,
    pub id: String,
    pub name: String,
    pub enabled: bool,
    /// The plug-in's own saved state, Base64. Empty until it has been saved once.
    pub state: String,
    /// Parameter values set here, used when the plug-in has no state of its own.
    pub params: Vec<(u32, f64)>,
}

fn text(p: *const c_char) -> String {
    if p.is_null() { String::new() } else { unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned() }
}

fn fixed_text(chars: &[c_char]) -> String {
    let bytes: Vec<u8> = chars.iter().take_while(|c| **c != 0).map(|c| *c as u8).collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

/// The file the system loads: a macOS plug-in is a folder around it.
fn binary_of(path: &Path) -> PathBuf {
    if path.is_dir() {
        let stem = path.file_stem().unwrap_or_default();
        return path.join("Contents").join("MacOS").join(stem);
    }
    path.to_path_buf()
}

// ---------------------------------------------------------------- library

/// An opened plug-in library. It stays open while anything made from it runs.
pub struct Library {
    entry: *const clap_plugin_entry,
    _lib: libloading::Library,
}

// The entry point is shared by every thread by design of CLAP.
unsafe impl Send for Library {}
unsafe impl Sync for Library {}

impl Library {
    pub fn open(path: &Path) -> Result<Arc<Library>, String> {
        let lib = unsafe { libloading::Library::new(binary_of(path)) }
            .map_err(|error| format!("Cannot load {}: {error}", path.display()))?;
        let entry = unsafe { lib.get::<*const clap_plugin_entry>(b"clap_entry\0") }
            .map_err(|_| "The file is not a CLAP plug-in".to_string())?;
        let entry: *const clap_plugin_entry = *entry;
        if entry.is_null() || !clap_version_is_compatible(unsafe { (*entry).clap_version }) {
            return Err("The plug-in uses an incompatible CLAP version".into());
        }
        let c_path = CString::new(path.to_string_lossy().as_bytes()).map_err(|e| e.to_string())?;
        let init = unsafe { (*entry).init }.ok_or("The plug-in is incomplete")?;
        if !unsafe { init(c_path.as_ptr()) } {
            return Err("The plug-in refused to start".into());
        }
        Ok(Arc::new(Library { entry, _lib: lib }))
    }

    fn factory(&self) -> Option<&clap_plugin_factory> {
        let get = unsafe { (*self.entry).get_factory }?;
        let factory = unsafe { get(CLAP_PLUGIN_FACTORY_ID.as_ptr()) } as *const clap_plugin_factory;
        unsafe { factory.as_ref() }
    }

    pub fn plugins(&self, path: &Path) -> Vec<PluginInfo> {
        let Some(factory) = self.factory() else { return Vec::new() };
        let (Some(count), Some(get)) = (factory.get_plugin_count, factory.get_plugin_descriptor) else {
            return Vec::new();
        };
        let mut found = Vec::new();
        for n in 0..unsafe { count(factory) } {
            let Some(descriptor) = (unsafe { get(factory, n).as_ref() }) else { continue };
            let mut features = Vec::new();
            let mut feature = descriptor.features;
            while !feature.is_null() && !unsafe { *feature }.is_null() {
                features.push(text(unsafe { *feature }));
                feature = unsafe { feature.add(1) };
            }
            found.push(PluginInfo {
                path: path.to_string_lossy().into_owned(),
                id: text(descriptor.id),
                name: text(descriptor.name),
                vendor: text(descriptor.vendor),
                version: text(descriptor.version),
                features,
            });
        }
        found
    }
}

impl Drop for Library {
    fn drop(&mut self) {
        if let Some(deinit) = unsafe { (*self.entry).deinit } {
            unsafe { deinit() };
        }
    }
}

/// Lists the plug-ins of one file. Loading runs the plug-in's own code, so the program asks a
/// second process to do this (`describe_apart`).
pub fn describe(path: &Path) -> Result<Vec<PluginInfo>, String> {
    let lib = Library::open(path)?;
    Ok(lib.plugins(path))
}

/// The `--scan-clap <file>` mode: prints `{"Ok": [...]}` or `{"Err": "..."}` and returns.
pub fn scan_command(file: &Path) -> i32 {
    let answer = match describe(file) {
        Ok(found) => serde_json::json!({ "Ok": found }),
        Err(error) => serde_json::json!({ "Err": error }),
    };
    println!("{answer}");
    0
}

/// Reads one file in a separate process, so that a plug-in that crashes while being read cannot
/// take the show down. Gives up after ten seconds.
pub fn describe_apart(file: &Path) -> Result<Vec<PluginInfo>, String> {
    use std::io::Read;
    use std::process::{Command, Stdio};
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut command = Command::new(exe);
    command.arg("--scan-clap").arg(file).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    let mut child = command.spawn().map_err(|e| e.to_string())?;
    let mut stdout = child.stdout.take().ok_or("No output")?;
    let reader = std::thread::spawn(move || {
        let mut out = String::new();
        let _ = stdout.read_to_string(&mut out);
        out
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break,
            Ok(Some(status)) => return Err(format!("The plug-in ended the scan abnormally ({status})")),
            Ok(None) if std::time::Instant::now() < deadline => std::thread::sleep(std::time::Duration::from_millis(20)),
            Ok(None) => { let _ = child.kill(); return Err("The plug-in took too long to answer".into()); }
            Err(error) => return Err(error.to_string()),
        }
    }
    let out = reader.join().unwrap_or_default();
    let value: serde_json::Value = serde_json::from_str(out.trim()).map_err(|e| format!("Unreadable scan answer: {e}"))?;
    match value.get("Ok") {
        Some(list) => serde_json::from_value(list.clone()).map_err(|e| e.to_string()),
        None => Err(value.get("Err").and_then(|e| e.as_str()).unwrap_or("Unknown error").to_owned()),
    }
}

/// Folders searched for `.clap` files: the standard ones plus any named in `CLAP_PATH`.
pub fn folders() -> Vec<PathBuf> {
    let mut folders = Vec::new();
    if let Some(list) = std::env::var_os("CLAP_PATH") {
        folders.extend(std::env::split_paths(&list));
    }
    #[cfg(windows)]
    {
        if let Some(common) = std::env::var_os("CommonProgramFiles") { folders.push(PathBuf::from(common).join("CLAP")); }
        if let Some(local) = std::env::var_os("LOCALAPPDATA") { folders.push(PathBuf::from(local).join("Programs").join("Common").join("CLAP")); }
    }
    #[cfg(target_os = "macos")]
    {
        folders.push(PathBuf::from("/Library/Audio/Plug-Ins/CLAP"));
        if let Some(home) = std::env::var_os("HOME") { folders.push(PathBuf::from(home).join("Library/Audio/Plug-Ins/CLAP")); }
    }
    folders
}

/// Every `.clap` file below `folders`, two levels deep.
pub fn files(folders: &[PathBuf]) -> Vec<PathBuf> {
    fn walk(folder: &Path, depth: usize, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(folder) else { return };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("clap")) {
                out.push(path);
            } else if depth > 0 && path.is_dir() {
                walk(&path, depth - 1, out);
            }
        }
    }
    let mut out = Vec::new();
    for folder in folders { walk(folder, 2, &mut out); }
    out.sort();
    out.dedup();
    out
}

// ------------------------------------------------------------------- host

/// What a plug-in asked of the host. Any of its threads may ask.
#[derive(Default)]
pub struct Requests {
    /// Its settings changed: the copy in the project needs refreshing.
    pub dirty: AtomicBool,
    pub rescan: AtomicBool,
}

#[repr(C)]
struct Shell {
    host: clap_host,
    requests: Arc<Requests>,
}

unsafe fn requests<'a>(host: *const clap_host) -> &'a Requests {
    unsafe { &*((*host).host_data as *const Requests) }
}

unsafe extern "C" fn host_extension(_: *const clap_host, id: *const c_char) -> *const c_void {
    let id = unsafe { CStr::from_ptr(id) };
    if id == CLAP_EXT_LOG { &HOST_LOG as *const _ as *const c_void }
    else if id == CLAP_EXT_PARAMS { &HOST_PARAMS as *const _ as *const c_void }
    else if id == CLAP_EXT_STATE { &HOST_STATE as *const _ as *const c_void }
    else if id == CLAP_EXT_LATENCY { &HOST_LATENCY as *const _ as *const c_void }
    else if id == CLAP_EXT_AUDIO_PORTS { &HOST_PORTS as *const _ as *const c_void }
    else { null() }
}

unsafe extern "C" fn host_restart(host: *const clap_host) { unsafe { requests(host) }.rescan.store(true, Ordering::Relaxed); }
/// The sound thread already calls every plug-in on every block.
unsafe extern "C" fn host_process(_: *const clap_host) {}
unsafe extern "C" fn host_callback(_: *const clap_host) {}

static HOST_LOG: clap_host_log = clap_host_log { log: Some(host_log) };

unsafe extern "C" fn host_log(_: *const clap_host, severity: clap_log_severity, msg: *const c_char) {
    if severity >= CLAP_LOG_WARNING { eprintln!("CLAP plug-in: {}", text(msg)); }
}

static HOST_PARAMS: clap_host_params = clap_host_params {
    rescan: Some(params_rescan), clear: Some(params_clear), request_flush: Some(params_flush),
};
unsafe extern "C" fn params_rescan(host: *const clap_host, _: clap_param_rescan_flags) {
    unsafe { requests(host) }.rescan.store(true, Ordering::Relaxed);
}
unsafe extern "C" fn params_clear(_: *const clap_host, _: clap_id, _: clap_param_clear_flags) {}
unsafe extern "C" fn params_flush(_: *const clap_host) {}

static HOST_STATE: clap_host_state = clap_host_state { mark_dirty: Some(mark_dirty) };
unsafe extern "C" fn mark_dirty(host: *const clap_host) { unsafe { requests(host) }.dirty.store(true, Ordering::Relaxed); }

static HOST_LATENCY: clap_host_latency = clap_host_latency { changed: Some(latency_changed) };
unsafe extern "C" fn latency_changed(host: *const clap_host) { unsafe { requests(host) }.rescan.store(true, Ordering::Relaxed); }

static HOST_PORTS: clap_host_audio_ports =
    clap_host_audio_ports { is_rescan_flag_supported: Some(no_port_flag), rescan: Some(ports_rescan) };
unsafe extern "C" fn no_port_flag(_: *const clap_host, _: u32) -> bool { false }
unsafe extern "C" fn ports_rescan(host: *const clap_host, _: u32) { unsafe { requests(host) }.rescan.store(true, Ordering::Relaxed); }

const HOST_NAME: &CStr = c"LiveMix";
const HOST_VERSION: &str = concat!(env!("CARGO_PKG_VERSION"), "\0");

// ----------------------------------------------------------------- plugin

/// One parameter as the plug-in describes it, with its current value.
#[derive(Clone, Debug, PartialEq)]
pub struct Param {
    pub id: u32,
    pub name: String,
    pub min: f64,
    pub max: f64,
    pub value: f64,
    pub text: String,
    pub stepped: bool,
    pub read_only: bool,
}

/// Channels of each audio port, inputs then outputs.
#[derive(Clone, Default, Debug)]
pub struct Ports {
    pub inputs: Vec<u32>,
    pub outputs: Vec<u32>,
    pub main_in: Option<usize>,
    pub main_out: Option<usize>,
}

/// A plug-in instance, on the interface side.
pub struct Plugin {
    raw: *const clap_plugin,
    shell: Box<Shell>,
    _lib: Arc<Library>,
    params: *const clap_plugin_params,
    state: *const clap_plugin_state,
    latency: *const clap_plugin_latency,
    ports: Ports,
    active: bool,
}

// CLAP decides which thread may call what; the callers keep to it.
unsafe impl Send for Plugin {}
unsafe impl Sync for Plugin {}

impl Plugin {
    pub fn create(lib: Arc<Library>, id: &str, requests: Arc<Requests>) -> Result<Plugin, String> {
        let factory = lib.factory().ok_or("The file offers no plug-ins")?;
        let create = factory.create_plugin.ok_or("The plug-in is incomplete")?;
        let mut shell = Box::new(Shell {
            host: clap_host {
                clap_version: CLAP_VERSION,
                host_data: null_mut(),
                name: HOST_NAME.as_ptr(),
                vendor: HOST_NAME.as_ptr(),
                url: c"".as_ptr(),
                version: HOST_VERSION.as_ptr() as *const c_char,
                get_extension: Some(host_extension),
                request_restart: Some(host_restart),
                request_process: Some(host_process),
                request_callback: Some(host_callback),
            },
            requests,
        });
        shell.host.host_data = Arc::as_ptr(&shell.requests) as *mut c_void;
        let c_id = CString::new(id).map_err(|e| e.to_string())?;
        let raw = unsafe { create(factory, &shell.host, c_id.as_ptr()) };
        if raw.is_null() { return Err(format!("{id} is not in this file")); }
        let init = unsafe { (*raw).init };
        if !init.is_some_and(|f| unsafe { f(raw) }) {
            if let Some(destroy) = unsafe { (*raw).destroy } { unsafe { destroy(raw) }; }
            return Err("The plug-in could not initialise".into());
        }
        let extension = |name: &CStr| match unsafe { (*raw).get_extension } {
            Some(get) => unsafe { get(raw, name.as_ptr()) },
            None => null(),
        };
        let mut plugin = Plugin {
            raw,
            params: extension(CLAP_EXT_PARAMS) as *const _,
            state: extension(CLAP_EXT_STATE) as *const _,
            latency: extension(CLAP_EXT_LATENCY) as *const _,
            ports: Ports::default(),
            shell,
            _lib: lib,
            active: false,
        };
        plugin.ports = plugin.read_ports(extension(CLAP_EXT_AUDIO_PORTS) as *const clap_plugin_audio_ports);
        Ok(plugin)
    }

    fn read_ports(&self, extension: *const clap_plugin_audio_ports) -> Ports {
        let Some(extension) = (unsafe { extension.as_ref() }) else { return Ports::default() };
        let (Some(count), Some(get)) = (extension.count, extension.get) else { return Ports::default() };
        let mut ports = Ports::default();
        for input in [true, false] {
            let mut list = Vec::new();
            let mut main = None;
            for n in 0..unsafe { count(self.raw, input) } {
                let mut info: clap_audio_port_info = unsafe { std::mem::zeroed() };
                if !unsafe { get(self.raw, n, input, &mut info) } { continue; }
                if info.flags & CLAP_AUDIO_PORT_IS_MAIN != 0 && main.is_none() { main = Some(list.len()); }
                list.push(info.channel_count);
            }
            // Without a port marked main, the first one is.
            let main = main.or((!list.is_empty()).then_some(0));
            if input { ports.inputs = list; ports.main_in = main; } else { ports.outputs = list; ports.main_out = main; }
        }
        ports
    }

    pub fn activate(&mut self, rate: f64) -> Result<(), String> {
        let activate = unsafe { (*self.raw).activate }.ok_or("The plug-in is incomplete")?;
        if !unsafe { activate(self.raw, rate, 1, MAX_FRAMES as u32) } {
            return Err("The plug-in refused to start at this sample rate".into());
        }
        self.active = true;
        Ok(())
    }

    pub fn load_state(&self, bytes: &[u8]) -> bool {
        let Some(extension) = (unsafe { self.state.as_ref() }) else { return false };
        let Some(load) = extension.load else { return false };
        let mut reader = Reader { bytes, at: 0 };
        let stream = clap_istream { ctx: &mut reader as *mut Reader as *mut c_void, read: Some(read_bytes) };
        unsafe { load(self.raw, &stream) }
    }

    pub fn save_state(&self) -> Option<Vec<u8>> {
        let extension = unsafe { self.state.as_ref() }?;
        let save = extension.save?;
        let mut out: Vec<u8> = Vec::new();
        let stream = clap_ostream { ctx: &mut out as *mut Vec<u8> as *mut c_void, write: Some(write_bytes) };
        unsafe { save(self.raw, &stream) }.then_some(out)
    }

    /// Samples the plug-in holds the sound back by.
    pub fn latency(&self) -> u32 {
        match unsafe { self.latency.as_ref() }.and_then(|l| l.get) {
            Some(get) if self.active => unsafe { get(self.raw) },
            _ => 0,
        }
    }

    pub fn params(&self) -> Vec<Param> {
        let Some(extension) = (unsafe { self.params.as_ref() }) else { return Vec::new() };
        let (Some(count), Some(get_info)) = (extension.count, extension.get_info) else { return Vec::new() };
        let mut out = Vec::new();
        for n in 0..unsafe { count(self.raw) } {
            let mut info: clap_param_info = unsafe { std::mem::zeroed() };
            if !unsafe { get_info(self.raw, n, &mut info) } || info.flags & CLAP_PARAM_IS_HIDDEN != 0 { continue; }
            let mut value = info.default_value;
            if let Some(get) = extension.get_value { unsafe { get(self.raw, info.id, &mut value) }; }
            out.push(Param {
                id: info.id, name: fixed_text(&info.name), min: info.min_value, max: info.max_value,
                value, text: self.value_text(info.id, value),
                stepped: info.flags & CLAP_PARAM_IS_STEPPED != 0,
                read_only: info.flags & CLAP_PARAM_IS_READONLY != 0,
            });
        }
        out
    }

    pub fn value_text(&self, id: u32, value: f64) -> String {
        let to_text = unsafe { self.params.as_ref() }.and_then(|p| p.value_to_text);
        let mut buffer = [0 as c_char; 128];
        match to_text {
            Some(f) if unsafe { f(self.raw, id, value, buffer.as_mut_ptr(), buffer.len() as u32) } => fixed_text(&buffer),
            _ => format!("{value:.2}"),
        }
    }

    /// Calls the plug-in's main-thread hook; the plug-in is ours to call on the interface thread.
    pub fn on_main_thread(&self) {
        if let Some(f) = unsafe { (*self.raw).on_main_thread } { unsafe { f(self.raw) }; }
    }

    fn processor(&self) -> Processor { Processor::new(self) }
}

impl Drop for Plugin {
    fn drop(&mut self) {
        unsafe {
            if self.active {
                if let Some(f) = (*self.raw).deactivate { f(self.raw); }
            }
            if let Some(f) = (*self.raw).destroy { f(self.raw); }
        }
    }
}

struct Reader<'a> { bytes: &'a [u8], at: usize }

unsafe extern "C" fn read_bytes(stream: *const clap_istream, buffer: *mut c_void, size: u64) -> i64 {
    let reader = unsafe { &mut *((*stream).ctx as *mut Reader) };
    let n = (size as usize).min(reader.bytes.len() - reader.at);
    unsafe { std::ptr::copy_nonoverlapping(reader.bytes[reader.at..].as_ptr(), buffer as *mut u8, n) };
    reader.at += n;
    n as i64
}

unsafe extern "C" fn write_bytes(stream: *const clap_ostream, buffer: *const c_void, size: u64) -> i64 {
    let out = unsafe { &mut *((*stream).ctx as *mut Vec<u8>) };
    out.extend_from_slice(unsafe { std::slice::from_raw_parts(buffer as *const u8, size as usize) });
    size as i64
}

/// Parameter changes handed to the plug-in with a block.
#[repr(C)]
struct InEvents {
    list: clap_input_events,
    events: Vec<clap_event_param_value>,
}

unsafe extern "C" fn events_size(list: *const clap_input_events) -> u32 {
    unsafe { &*((*list).ctx as *const InEvents) }.events.len() as u32
}

unsafe extern "C" fn events_get(list: *const clap_input_events, index: u32) -> *const clap_event_header {
    let events = &unsafe { &*((*list).ctx as *const InEvents) }.events;
    events.get(index as usize).map_or(null(), |e| &e.header as *const _)
}

unsafe extern "C" fn events_push(list: *const clap_output_events, event: *const clap_event_header) -> bool {
    let requests = unsafe { &*((*list).ctx as *const Requests) };
    let header = unsafe { &*event };
    // A parameter the plug-in changed itself: the project must learn it.
    if header.space_id == CLAP_CORE_EVENT_SPACE_ID
        && (header.type_ == CLAP_EVENT_PARAM_VALUE || header.type_ == CLAP_EVENT_PARAM_GESTURE_END)
    {
        requests.dirty.store(true, Ordering::Relaxed);
    }
    true
}

/// The sound-thread side of one plug-in: its buffers, made once, so that a block costs no
/// memory.
pub struct Processor {
    raw: *const clap_plugin,
    params: *const clap_plugin_params,
    started: bool,
    steady: i64,
    ports: Ports,
    _channels: Vec<Vec<f32>>,
    _pointers: Vec<Vec<*mut f32>>,
    inputs: Vec<clap_audio_buffer>,
    outputs: Vec<clap_audio_buffer>,
    in_events: Box<InEvents>,
    out_events: Box<clap_output_events>,
    _requests: Arc<Requests>,
}

// Moved to the sound thread once, then only used there.
unsafe impl Send for Processor {}

impl Processor {
    fn new(plugin: &Plugin) -> Processor {
        let ports = plugin.ports.clone();
        let mut channels = Vec::new();
        let mut pointers = Vec::new();
        let mut buffers = |list: &[u32]| -> Vec<clap_audio_buffer> {
            list.iter().map(|count| {
                let mut ptrs = Vec::new();
                for _ in 0..*count {
                    let mut channel = vec![0f32; MAX_FRAMES];
                    ptrs.push(channel.as_mut_ptr());
                    channels.push(channel);
                }
                let buffer = clap_audio_buffer {
                    data32: ptrs.as_mut_ptr(), data64: null_mut(), channel_count: *count, latency: 0, constant_mask: 0,
                };
                pointers.push(ptrs);
                buffer
            }).collect()
        };
        let inputs = buffers(&ports.inputs);
        let outputs = buffers(&ports.outputs);
        let mut in_events = Box::new(InEvents {
            list: clap_input_events { ctx: null_mut(), size: Some(events_size), get: Some(events_get) },
            events: Vec::with_capacity(256),
        });
        in_events.list.ctx = &mut *in_events as *mut InEvents as *mut c_void;
        let requests = plugin.shell.requests.clone();
        let out_events = Box::new(clap_output_events { ctx: Arc::as_ptr(&requests) as *mut c_void, try_push: Some(events_push) });
        Processor {
            raw: plugin.raw, params: plugin.params, started: false, steady: 0, ports,
            _channels: channels, _pointers: pointers, inputs, outputs, in_events, out_events, _requests: requests,
        }
    }

    fn queue(&mut self, changes: &[(u32, f64)]) {
        self.in_events.events.clear();
        for (id, value) in changes.iter().take(self.in_events.events.capacity()) {
            self.in_events.events.push(clap_event_param_value {
                header: clap_event_header {
                    size: size_of::<clap_event_param_value>() as u32, time: 0,
                    space_id: CLAP_CORE_EVENT_SPACE_ID, type_: CLAP_EVENT_PARAM_VALUE, flags: 0,
                },
                param_id: *id, cookie: null_mut(), note_id: -1, port_index: -1, channel: -1, key: -1, value: *value,
            });
        }
    }

    /// Treats a block of interleaved stereo in place; the sound stays as it was if the plug-in
    /// refuses or fails. Longer blocks are cut into pieces the plug-in was activated for.
    pub fn run(&mut self, block: &mut [f32], changes: &[(u32, f64)]) {
        let mut changes = changes;
        for piece in block.chunks_mut(MAX_FRAMES * 2) {
            self.run_piece(piece, changes);
            changes = &[];
        }
    }

    fn run_piece(&mut self, block: &mut [f32], changes: &[(u32, f64)]) {
        let frames = block.len() / 2;
        let (Some(main_in), Some(main_out)) = (self.ports.main_in, self.ports.main_out) else {
            self.flush(changes);
            return;
        };
        if !self.started {
            let start = unsafe { (*self.raw).start_processing };
            self.started = start.is_none_or(|f| unsafe { f(self.raw) });
            if !self.started { return; }
        }
        let Some(process) = (unsafe { (*self.raw).process }) else { return };
        let input = &self.inputs[main_in];
        unsafe {
            let channel = |n: usize| std::slice::from_raw_parts_mut(*input.data32.add(n), frames);
            match input.channel_count {
                0 => {}
                1 => for (d, p) in channel(0).iter_mut().zip(block.as_chunks::<2>().0) { *d = (p[0] + p[1]) * 0.5; },
                _ => {
                    let (left, right) = (channel(0), channel(1));
                    for (n, p) in block.as_chunks::<2>().0.iter().take(frames).enumerate() { left[n] = p[0]; right[n] = p[1]; }
                }
            }
        }
        self.queue(changes);
        let data = clap_process {
            steady_time: self.steady, frames_count: frames as u32, transport: null(),
            audio_inputs: self.inputs.as_ptr(), audio_outputs: self.outputs.as_mut_ptr(),
            audio_inputs_count: self.inputs.len() as u32, audio_outputs_count: self.outputs.len() as u32,
            in_events: &self.in_events.list, out_events: &*self.out_events,
        };
        let status = unsafe { process(self.raw, &data) };
        self.steady += frames as i64;
        if status == CLAP_PROCESS_ERROR { return; }
        let output = &self.outputs[main_out];
        unsafe {
            let channel = |n: usize| std::slice::from_raw_parts(*output.data32.add(n), frames);
            match output.channel_count {
                0 => {}
                1 => for (p, v) in block.as_chunks_mut::<2>().0.iter_mut().zip(channel(0)) { *p = [*v, *v]; },
                _ => {
                    let (left, right) = (channel(0), channel(1));
                    for (n, p) in block.as_chunks_mut::<2>().0.iter_mut().take(frames).enumerate() { *p = [left[n], right[n]]; }
                }
            }
        }
    }

    /// Hands parameter changes over while no sound goes through.
    pub fn flush(&mut self, changes: &[(u32, f64)]) {
        let Some(flush) = (unsafe { self.params.as_ref() }).and_then(|p| p.flush) else { return };
        self.queue(changes);
        unsafe { flush(self.raw, &self.in_events.list, &*self.out_events) };
    }

    pub fn stop(&mut self) {
        if self.started {
            if let Some(f) = unsafe { (*self.raw).stop_processing } { unsafe { f(self.raw) }; }
            self.started = false;
        }
    }
}

impl Drop for Processor {
    fn drop(&mut self) { self.stop(); }
}

// ------------------------------------------------------------ on an input

/// Owns the plug-in instance; shared by the interface and the sound side so that the instance is
/// destroyed only after both are done with it.
struct Owner {
    plugin: Mutex<Plugin>,
}

/// What an input's sound thread runs for one plug-in. It never waits: a block that finds the
/// plug-in busy goes through untouched.
pub struct PluginRun {
    // Dropped first: stops processing before the instance goes.
    processor: Mutex<Processor>,
    pub enabled: AtomicBool,
    changes: Mutex<Vec<(u32, f64)>>,
    _owner: Arc<Owner>,
}

impl PluginRun {
    /// Treats a block of interleaved stereo in place.
    pub fn run(&self, block: &mut [f32]) {
        if !self.enabled.load(Ordering::Relaxed) { return; }
        let Ok(mut processor) = self.processor.try_lock() else { return };
        let changes = self.changes.try_lock().map(|mut list| std::mem::take(&mut *list)).unwrap_or_default();
        processor.run(block, &changes);
    }
}

/// A plug-in placed on an input, with what the interface needs to edit it.
pub struct Hosted {
    owner: Arc<Owner>,
    pub run: Arc<PluginRun>,
    pub requests: Arc<Requests>,
    /// Samples of delay the plug-in adds.
    pub latency: u32,
    /// Parameters as of the last refresh, for the sliders.
    pub params: Vec<Param>,
}

impl Hosted {
    /// Loads a slot's plug-in, restoring its saved state or parameters.
    pub fn open(slot: &PluginSlot) -> Result<Hosted, String> {
        let lib = Library::open(Path::new(&slot.path))?;
        let requests = Arc::new(Requests::default());
        let mut plugin = Plugin::create(lib, &slot.id, requests.clone())?;
        plugin.activate(f64::from(crate::audio::RATE))?;
        if !slot.state.is_empty() {
            use base64::Engine;
            if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(&slot.state) { plugin.load_state(&bytes); }
        }
        let latency = plugin.latency();
        let params = plugin.params();
        let mut processor = plugin.processor();
        if slot.state.is_empty() && !slot.params.is_empty() { processor.flush(&slot.params); }
        let owner = Arc::new(Owner { plugin: Mutex::new(plugin) });
        let run = Arc::new(PluginRun {
            processor: Mutex::new(processor), enabled: AtomicBool::new(slot.enabled),
            changes: Mutex::new(Vec::new()), _owner: owner.clone(),
        });
        Ok(Hosted { owner, run, requests, latency, params })
    }

    /// Reads the parameters again, after the plug-in asked for it or a value was set.
    pub fn refresh(&mut self) {
        if let Ok(plugin) = self.owner.plugin.lock() {
            self.params = plugin.params();
            self.latency = plugin.latency();
        }
    }

    /// Sets a parameter: the sound thread hands it to the plug-in with its next block.
    pub fn set_param(&self, id: u32, value: f64) {
        if let Ok(mut changes) = self.run.changes.lock() {
            changes.retain(|(other, _)| *other != id);
            changes.push((id, value));
        }
        self.requests.dirty.store(true, Ordering::Relaxed);
    }

    /// The plug-in's state as Base64, for the project.
    pub fn save(&self) -> Option<String> {
        use base64::Engine;
        let bytes = self.owner.plugin.lock().ok()?.save_state()?;
        Some(base64::engine::general_purpose::STANDARD.encode(bytes))
    }
}

/// Runs every enabled plug-in of an input over a block of interleaved stereo.
pub fn run_chain(chain: &[Arc<PluginRun>], block: &mut [f32]) {
    for plugin in chain { plugin.run(block); }
}

/// The plug-ins of every input, by input and slot.
#[derive(Default)]
pub struct Registry {
    pub hosted: HashMap<(u32, u64), Hosted>,
    /// Plug-ins that failed to load, with the reason, by input and slot.
    pub failures: HashMap<(u32, u64), String>,
    /// Plug-ins found by the last scan.
    pub catalog: Vec<PluginInfo>,
    pub scan: Option<std::sync::mpsc::Receiver<(Vec<PluginInfo>, Vec<String>)>>,
    pub scan_errors: Vec<String>,
    pub next_save: Option<std::time::Instant>,
    /// The chain each input's sound thread was last given, as the plug-ins' addresses.
    pub applied: HashMap<u32, Vec<usize>>,
}

impl Registry {
    /// Looks for plug-ins in the background, one separate process per file.
    pub fn start_scan(&mut self) {
        if self.scan.is_some() { return; }
        let (sender, receiver) = std::sync::mpsc::channel();
        self.scan = Some(receiver);
        std::thread::spawn(move || {
            let (mut found, mut errors) = (Vec::new(), Vec::new());
            for file in files(&folders()) {
                match describe_apart(&file) {
                    Ok(list) => found.extend(list.into_iter().filter(PluginInfo::treats_sound)),
                    Err(error) => errors.push(format!("{}: {error}", file.display())),
                }
            }
            let _ = sender.send((found, errors));
        });
    }

    pub fn poll_scan(&mut self) {
        if let Some(receiver) = &self.scan {
            if let Ok((found, errors)) = receiver.try_recv() {
                self.catalog = found;
                self.scan_errors = errors;
                self.scan = None;
            }
        }
    }
}

/// Plug-in latency in milliseconds, for display.
pub fn latency_ms(samples: u32) -> f32 { samples as f32 * 1000.0 / crate::audio::RATE as f32 }

#[allow(dead_code)]
fn _assert_stereo(_: Stereo) {}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds the test plug-in of `fixtures/clap-test-gain` and returns the library file.
    fn test_plugin() -> PathBuf {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let target = root.join("target").join("clap-fixture");
        let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
        let status = std::process::Command::new(cargo)
            .args(["build", "--quiet", "--manifest-path"])
            .arg(root.join("fixtures").join("clap-test-gain").join("Cargo.toml"))
            .arg("--target-dir").arg(&target)
            .status().expect("cargo");
        assert!(status.success(), "the test plug-in did not build");
        let file = if cfg!(windows) { "clap_test_gain.dll" } else if cfg!(target_os = "macos") { "libclap_test_gain.dylib" } else { "libclap_test_gain.so" };
        target.join("debug").join(file)
    }

    fn slot(path: &Path) -> PluginSlot {
        PluginSlot { uid: 1, path: path.to_string_lossy().into_owned(), id: "org.livemix.test-gain".into(),
            name: "Test Gain".into(), enabled: true, ..Default::default() }
    }

    #[test]
    fn a_plugin_file_is_described() {
        let file = test_plugin();
        let found = describe(&file).expect("describe");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, "org.livemix.test-gain");
        assert!(found[0].treats_sound());
        assert!(describe(Path::new("Cargo.toml")).is_err(), "a file that is no plug-in must be an error");
    }

    #[test]
    fn a_plugin_changes_the_sound_and_keeps_its_state() {
        let file = test_plugin();
        let mut hosted = Hosted::open(&slot(&file)).expect("open");
        assert!(hosted.latency > 0, "the test plug-in reports a latency");
        let gain = hosted.params.iter().find(|p| p.name.to_lowercase().contains("gain")).expect("gain parameter").clone();
        // -6 dB halves the level once the plug-in's own latency has passed.
        hosted.set_param(gain.id, -6.0);
        let mut block = vec![0.5f32; 2 * 1024];
        hosted.run.run(&mut block);
        block.fill(0.5);
        hosted.run.run(&mut block);
        let tail = block[block.len() - 2];
        assert!((tail - 0.25).abs() < 0.02, "expected about 0.25, got {tail}");
        hosted.requests.dirty.store(false, Ordering::Relaxed);
        hosted.refresh();
        let state = hosted.save().expect("state");
        // A second instance built from the saved state starts at the same gain.
        let mut again = slot(&file);
        again.state = state;
        let mut second = Hosted::open(&again).expect("reopen");
        let mut block = vec![0.5f32; 2 * 1024];
        second.run.run(&mut block);
        block.fill(0.5);
        second.run.run(&mut block);
        second.refresh();
        let restored = second.params.iter().find(|p| p.id == gain.id).unwrap().value;
        assert!((restored + 6.0).abs() < 0.01, "restored gain {restored}");
        assert!((block[block.len() - 2] - 0.25).abs() < 0.02);
    }

    #[test]
    fn an_input_runs_its_plugin_chain_on_captured_sound() {
        let file = test_plugin();
        let hosted = Hosted::open(&slot(&file)).expect("open");
        hosted.set_param(0, -6.0);
        let mut buffer = crate::audio::Buffer::default();
        buffer.set_plugins(vec![hosted.run.clone()]);
        assert!(buffer.has_plugins());
        let block = vec![[16384i16, 16384]; 1024];
        buffer.capture(&block);
        buffer.capture(&block);
        let newest = buffer.newest().expect("sound");
        assert!((i32::from(newest[0]) - 8192).abs() < 400, "expected about 8192, got {newest:?}");
        // Taking the chain away restores the plain sound.
        buffer.set_plugins(Vec::new());
        buffer.capture(&block);
        assert_eq!(buffer.newest(), Some([16384, 16384]));
    }

    #[test]
    fn a_disabled_plugin_leaves_the_sound_alone() {
        let file = test_plugin();
        let hosted = Hosted::open(&slot(&file)).expect("open");
        hosted.set_param(0, -20.0);
        hosted.run.enabled.store(false, Ordering::Relaxed);
        let mut block = vec![0.5f32; 2 * 256];
        hosted.run.run(&mut block);
        assert!(block.iter().all(|v| *v == 0.5));
    }

    #[test]
    fn scanning_finds_files_in_the_given_folders() {
        let file = test_plugin();
        let folder = file.parent().unwrap().to_path_buf();
        // The fixture is a .dll/.so here, not a .clap file: copy it under the right name.
        let copy = std::env::temp_dir().join(format!("livemix-clap-scan-{}", std::process::id()));
        std::fs::create_dir_all(&copy).unwrap();
        std::fs::copy(&file, copy.join("gain.clap")).unwrap();
        assert!(files(&[folder]).iter().all(|f| f.extension().is_some_and(|e| e == "clap")));
        assert_eq!(files(std::slice::from_ref(&copy)).len(), 1);
        let _ = std::fs::remove_dir_all(copy);
    }
}
