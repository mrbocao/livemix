//! Scripts that can read the state of the desk and make decisions, written in
//! [Rhai](https://rhai.rs): a small language that is pure Rust, sandboxed (a script cannot touch
//! files, the network or other programs) and stoppable at any point. A script starts with the line
//! `// rhai`; any other script keeps the line-by-line format of `automation.rs`.
//!
//! The script runs on a thread of its own. It never touches the desk: what it asks for goes into
//! a queue that the interface thread carries out on its next tick, and what it reads (which input is
//! on air, whether a recording runs) is a copy of the desk the interface thread refreshes.
use rhai::{Dynamic, Engine, EvalAltResult, ImmutableString, Position};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Longest script, as for the line format.
const MAX_SCRIPT: usize = 32 * 1024;
/// Commands waiting for the interface thread; a script that runs ahead of it waits.
const MAX_QUEUE: usize = 64;

/// A copy of what a script may read.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    /// Number (1 is the first) of the input on Program, 0 for none.
    pub program: i64,
    pub preview: i64,
    pub recording: bool,
    pub streaming: bool,
    pub inputs: Vec<String>,
}

#[derive(Default)]
pub struct Host {
    commands: Mutex<VecDeque<String>>,
    snapshot: Mutex<Snapshot>,
    messages: Mutex<Vec<String>>,
    stop: AtomicBool,
}

impl Host {
    fn say(&self, text: String) {
        if let Ok(mut messages) = self.messages.lock() {
            if messages.len() < 32 { messages.push(text); }
        }
    }

    fn push(&self, command: String) -> Result<(), Box<EvalAltResult>> {
        loop {
            if self.stop.load(Ordering::Relaxed) { return Err(stopped()); }
            if let Ok(mut queue) = self.commands.lock() {
                if queue.len() < MAX_QUEUE {
                    queue.push_back(command);
                    return Ok(());
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn read<T>(&self, get: impl FnOnce(&Snapshot) -> T) -> T where T: Default {
        self.snapshot.lock().map(|snapshot| get(&snapshot)).unwrap_or_default()
    }
}

fn stopped() -> Box<EvalAltResult> { EvalAltResult::ErrorRuntime("The script was stopped".into(), Position::NONE).into() }

/// Whether a script is written in Rhai: its first line is `// rhai`.
pub fn is_rhai(script: &str) -> bool {
    script.lines().map(str::trim).find(|line| !line.is_empty())
        .is_some_and(|line| line.replace(' ', "").eq_ignore_ascii_case("//rhai"))
}

/// The commands a script can give are the names LiveMix already knows (`Cut`, `Fade 500`,
/// `StartRecording`, `Overlay 1`...): `command("Fade", 500)` is the same as the shortcut `Fade 500`.
fn command_text(name: &str, arguments: &[Dynamic]) -> String {
    let mut text = name.trim().to_owned();
    for argument in arguments {
        text.push(' ');
        text.push_str(&argument.to_string());
    }
    text
}

fn engine(host: &Arc<Host>) -> Engine {
    let mut engine = Engine::new_raw();
    // `eval` would run text the script builds: not needed, and the script stays plain.
    engine.disable_symbol("eval");
    engine.set_max_call_levels(32);
    engine.set_max_expr_depths(64, 32);
    engine.set_max_string_size(64 * 1024);
    engine.set_max_array_size(10_000);
    engine.set_max_map_size(1_000);
    // A script that loops forever, with or without a sleep, ends when it is stopped.
    let stop = Arc::clone(host);
    engine.on_progress(move |_| stop.stop.load(Ordering::Relaxed).then_some(Dynamic::UNIT));
    engine.register_fn("command", { let host = Arc::clone(host); move |name: ImmutableString| host.push(command_text(&name, &[])) });
    engine.register_fn("command", { let host = Arc::clone(host); move |name: ImmutableString, a: Dynamic| host.push(command_text(&name, &[a])) });
    engine.register_fn("command", { let host = Arc::clone(host); move |name: ImmutableString, a: Dynamic, b: Dynamic| host.push(command_text(&name, &[a, b])) });
    engine.register_fn("command", { let host = Arc::clone(host); move |name: ImmutableString, a: Dynamic, b: Dynamic, c: Dynamic| host.push(command_text(&name, &[a, b, c])) });
    engine.register_fn("cut", { let host = Arc::clone(host); move || host.push("Cut".into()) });
    engine.register_fn("fade", { let host = Arc::clone(host); move |ms: i64| host.push(format!("Fade {ms}")) });
    engine.register_fn("preview", { let host = Arc::clone(host); move |input: i64| host.push(format!("Preview {input}")) });
    engine.register_fn("overlay", { let host = Arc::clone(host); move |channel: i64| host.push(format!("Overlay {channel}")) });
    engine.register_fn("sleep", { let host = Arc::clone(host); move |ms: i64| -> Result<(), Box<EvalAltResult>> {
        let end = std::time::Instant::now() + Duration::from_millis(ms.clamp(0, 3_600_000) as u64);
        while std::time::Instant::now() < end {
            if host.stop.load(Ordering::Relaxed) { return Err(stopped()); }
            std::thread::sleep(Duration::from_millis(5));
        }
        Ok(())
    } });
    engine.register_fn("log", { let host = Arc::clone(host); move |text: ImmutableString| host.say(text.to_string()) });
    engine.register_fn("program", { let host = Arc::clone(host); move || host.read(|s| s.program) });
    engine.register_fn("preview", { let host = Arc::clone(host); move || host.read(|s| s.preview) });
    engine.register_fn("recording", { let host = Arc::clone(host); move || host.read(|s| s.recording) });
    engine.register_fn("streaming", { let host = Arc::clone(host); move || host.read(|s| s.streaming) });
    engine.register_fn("inputs", { let host = Arc::clone(host); move || host.read(|s| s.inputs.len() as i64) });
    engine.register_fn("input_name", { let host = Arc::clone(host); move |number: i64| -> ImmutableString {
        host.read(|s| usize::try_from(number - 1).ok().and_then(|index| s.inputs.get(index).cloned()).unwrap_or_default()).into()
    } });
    engine
}

/// A running script.
pub struct Run {
    host: Arc<Host>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Run {
    /// Checks the script and starts it. A script that does not compile is refused with the line
    /// and column of the problem, before anything runs.
    pub fn start(code: &str) -> Result<Run, String> {
        if code.len() > MAX_SCRIPT { return Err("Script exceeds 32 KiB".into()); }
        let host = Arc::new(Host::default());
        let engine = engine(&host);
        let ast = engine.compile(code).map_err(|error| {
            let position = error.1;
            match (position.line(), position.position()) {
                (Some(line), Some(column)) => format!("Script error at line {line}, column {column}: {}", error.0),
                (Some(line), None) => format!("Script error at line {line}: {}", error.0),
                _ => format!("Script error: {}", error.0),
            }
        })?;
        let worker = Arc::clone(&host);
        let thread = std::thread::spawn(move || {
            if let Err(error) = engine.run_ast(&ast) {
                // A stop is not a failure.
                if !worker.stop.load(Ordering::Relaxed) { worker.say(format!("Script stopped: {error}")); }
            }
        });
        Ok(Run { host, thread: Some(thread) })
    }

    /// The script has ended (or been stopped).
    pub fn finished(&self) -> bool { self.thread.as_ref().is_none_or(|thread| thread.is_finished()) }

    /// Commands the interface thread has still to carry out.
    pub fn pending(&self) -> bool { self.host.commands.lock().is_ok_and(|queue| !queue.is_empty()) }

    pub fn next_command(&self) -> Option<String> { self.host.commands.lock().ok()?.pop_front() }

    pub fn set_snapshot(&self, snapshot: Snapshot) {
        if let Ok(mut current) = self.host.snapshot.lock() { *current = snapshot; }
    }

    /// Notes and errors the script produced since the last call.
    pub fn take_messages(&self) -> Vec<String> {
        self.host.messages.lock().map(|mut messages| std::mem::take(&mut *messages)).unwrap_or_default()
    }

    /// An error of a command the script gave, for the script's own log.
    pub fn report(&self, text: String) { self.host.say(text); }
}

impl Drop for Run {
    fn drop(&mut self) {
        self.host.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            // The script sees the stop within a few milliseconds; do not wait for long.
            let deadline = std::time::Instant::now() + Duration::from_millis(500);
            while !thread.is_finished() && std::time::Instant::now() < deadline { std::thread::sleep(Duration::from_millis(5)); }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs a script to its end the way the interface thread would, and returns what it asked for.
    fn run(code: &str, snapshot: Snapshot) -> (Vec<String>, Vec<String>) {
        let script = Run::start(code).expect("the script compiles");
        script.set_snapshot(snapshot);
        let mut commands = Vec::new();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while std::time::Instant::now() < deadline {
            while let Some(command) = script.next_command() { commands.push(command); }
            if script.finished() && !script.pending() { break; }
            std::thread::sleep(Duration::from_millis(2));
        }
        while let Some(command) = script.next_command() { commands.push(command); }
        (commands, script.take_messages())
    }

    #[test]
    fn only_scripts_marked_rhai_are_rhai() {
        assert!(is_rhai("// rhai\ncut();"));
        assert!(is_rhai("\n\n  //RHAI \nlet a = 1;"));
        assert!(!is_rhai("Preview 2\nCut"));
        assert!(!is_rhai("# rhai\nCut"));
        assert!(!is_rhai("cut(); // rhai"));
    }

    #[test]
    fn a_script_gives_commands_in_order() {
        let (commands, messages) = run("// rhai\ncommand(\"Preview\", 2); cut(); fade(500); overlay(1); command(\"SetVolume\", 1, 80);", Snapshot::default());
        assert_eq!(commands, ["Preview 2", "Cut", "Fade 500", "Overlay 1", "SetVolume 1 80"], "{messages:?}");
    }

    #[test]
    fn a_script_decides_from_the_state_of_the_desk() {
        let code = "// rhai\nif program() == 3 && recording() { command(\"Overlay\", 2); } else { cut(); }\nlog(input_name(2));";
        let (commands, messages) = run(code, Snapshot { program: 3, recording: true, inputs: vec!["Wide".into(), "Pulpit".into()], ..Default::default() });
        assert_eq!(commands, ["Overlay 2"]);
        assert_eq!(messages, ["Pulpit"]);
        let (commands, _) = run(code, Snapshot { program: 1, ..Default::default() });
        assert_eq!(commands, ["Cut"], "the other branch runs when the condition does not hold");
        assert_eq!(input_name_of_nothing(), "", "an input that does not exist has no name");
    }

    fn input_name_of_nothing() -> String {
        let (_, messages) = run("// rhai\nlog(input_name(9)); log(input_name(0));", Snapshot::default());
        messages.concat()
    }

    #[test]
    fn a_loop_runs_until_the_script_is_stopped() {
        let script = Run::start("// rhai\nlet n = 0; loop { n += 1; }").unwrap();
        std::thread::sleep(Duration::from_millis(50));
        assert!(!script.finished(), "a busy loop never ends by itself");
        let started = std::time::Instant::now();
        drop(script);
        assert!(started.elapsed() < Duration::from_secs(1), "stopping must not wait for the loop");
        let script = Run::start("// rhai\nloop { sleep(10); }").unwrap();
        std::thread::sleep(Duration::from_millis(30));
        let started = std::time::Instant::now();
        drop(script);
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn a_script_with_a_mistake_is_refused_with_its_line() {
        let error = Run::start("// rhai\ncut();\nlet = ;").err().expect("refused");
        assert!(error.contains("line 3"), "{error}");
    }

    #[test]
    fn a_failure_while_running_is_reported() {
        let (commands, messages) = run("// rhai\ncut();\nnot_a_function();\ncut();", Snapshot::default());
        assert_eq!(commands, ["Cut"], "the script stops at the failure");
        assert!(messages.iter().any(|message| message.contains("not_a_function")), "{messages:?}");
    }

    #[test]
    fn a_script_has_no_way_to_reach_files_or_programs() {
        for call in ["open(\"C:/x\")", "read_file(\"C:/x\")", "system(\"cmd\")"] {
            let (commands, messages) = run(&format!("// rhai\n{call};"), Snapshot::default());
            assert!(commands.is_empty(), "{call}");
            assert!(messages.iter().any(|message| message.contains("stopped")), "{call} should fail: {messages:?}");
        }
        // `eval` is switched off: a script that uses it is refused before it runs.
        assert!(Run::start("// rhai\neval(\"1\");").is_err());
    }
}
