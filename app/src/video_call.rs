//! Video calls with remote guests through VDO.Ninja (https://vdo.ninja), an open-source WebRTC
//! service. LiveMix does not carry the call itself: the call is a Web Browser input that shows a
//! VDO.Ninja page, and this module builds the links to give to guests and to the director.
//!
//! Link syntax (docs.vdo.ninja): `&room`, `&director`, `&push`, `&view`, `&solo`, `&scene`,
//! `&password` and `&cleanoutput`.
use serde::{Deserialize, Serialize};

pub const DEFAULT_DOMAIN: &str = "vdo.ninja";

/// What a guest sees, and what the LiveMix input shows.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Call {
    /// The VDO.Ninja host: `vdo.ninja`, or your own copy of it.
    pub domain: String,
    /// 1 to 49 letters and digits, case sensitive. Anyone who knows it can join: add a password.
    pub room: String,
    /// 1 to 49 letters and digits, or empty for none.
    pub password: String,
    /// Empty shows every guest of the room; otherwise the stream ID of the one guest to show.
    pub guest: String,
    /// Lets LiveMix list and control the guests through the VDO.Ninja API, which the director's
    /// page answers. Off until asked for.
    pub control: bool,
    /// The private key of the API (`&api=` on the director link). Never shown outside the link.
    pub api_key: String,
}

/// Where the API answers.
pub const API_HOST: &str = "api.vdo.ninja";

/// The URL of one API command: `https://api.vdo.ninja/{key}/{action}/{target}/{value}`, a missing
/// target or value being the word `null`. Every part is encoded so that a stray `/` or `?` in a
/// value cannot change which command is sent.
pub fn api_url(key: &str, action: &str, target: Option<&str>, value: Option<&str>) -> String {
    fn part(text: Option<&str>) -> String {
        let Some(text) = text.filter(|text| !text.is_empty()) else { return "null".into() };
        text.bytes().map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => char::from(byte).to_string(),
            _ => format!("%{byte:02X}"),
        }).collect()
    }
    format!("https://{API_HOST}/{}/{}/{}/{}", part(Some(key)), part(Some(action)), part(target), part(value))
}

/// Sends one command and returns the answer text: `true`, `false`, `null`, `fail`, `timeout`, a
/// value, or JSON. The director page answers within a second or the call says `timeout`.
pub fn api_call(key: &str, action: &str, target: Option<&str>, value: Option<&str>) -> Result<String, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(std::time::Duration::from_secs(4)))
        .user_agent("LiveMix")
        .build()
        .into();
    let mut response = agent.get(&api_url(key, action, target, value)).call().map_err(|error| error.to_string())?;
    response.body_mut().with_config().limit(256 * 1024).read_to_string().map_err(|error| error.to_string())
}

/// A random run of letters and digits. This hides the room from guessing, it is not a secret key.
fn random_text(length: usize) -> String {
    use std::hash::{BuildHasher, Hasher};
    const ALPHABET: &[u8] = b"abcdefghijkmnopqrstuvwxyzABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let state = std::collections::hash_map::RandomState::new();
    (0..length).map(|n| {
        let mut hasher = state.build_hasher();
        hasher.write_usize(n);
        hasher.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos()));
        char::from(ALPHABET[(hasher.finish() % ALPHABET.len() as u64) as usize])
    }).collect()
}

fn alphanumeric(text: &str) -> bool { text.chars().all(|c| c.is_ascii_alphanumeric()) }

impl Call {
    /// A call in a new random room on the public service.
    pub fn new() -> Self {
        Self { domain: DEFAULT_DOMAIN.into(), room: format!("livemix{}", random_text(10)), password: String::new(),
            guest: String::new(), control: false, api_key: random_text(16) }
    }

    /// The key, made on first use for calls saved before control existed.
    pub fn ensure_key(&mut self) {
        if self.api_key.is_empty() { self.api_key = random_text(16); }
    }

    pub fn new_room(&mut self) { self.room = format!("livemix{}", random_text(10)); }

    /// Checks the fields the way the service does and returns what is wrong in plain words.
    pub fn validate(&self) -> Result<(), String> {
        let domain = self.domain.trim();
        let host_ok = !domain.is_empty() && domain.len() <= 253
            && domain.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':'))
            && !domain.starts_with(['.', '-', ':']) && !domain.contains("..");
        if !host_ok { return Err("Enter the VDO.Ninja host without https://, for example vdo.ninja.".into()); }
        if self.room.is_empty() || self.room.len() > 49 || !alphanumeric(&self.room) {
            return Err("The room name must be 1 to 49 letters or digits.".into());
        }
        if self.password.len() > 49 || !alphanumeric(&self.password) {
            return Err("The password must be up to 49 letters or digits.".into());
        }
        if self.guest.len() > 64 || !self.guest.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return Err("A guest ID is made of letters, digits and underscores.".into());
        }
        Ok(())
    }

    fn base(&self) -> String { format!("https://{}/", self.domain.trim()) }

    fn password_part(&self) -> String {
        if self.password.is_empty() { String::new() } else { format!("&password={}", self.password) }
    }

    /// The link to send to a guest: it joins the room and asks for the camera.
    pub fn guest_link(&self) -> String {
        format!("{}?room={}{}", self.base(), self.room, self.password_part())
    }

    /// The director's page: it lists the guests and controls them.
    pub fn director_link(&self) -> String {
        let api = if self.control && !self.api_key.is_empty() { format!("&api={}", self.api_key) } else { String::new() };
        format!("{}?director={}{}{api}", self.base(), self.room, self.password_part())
    }

    /// The page the LiveMix input shows: the guests of the room, or one of them, with no
    /// controls on it.
    pub fn view_link(&self) -> String {
        if self.guest.is_empty() {
            format!("{}?room={}&scene&cleanoutput{}", self.base(), self.room, self.password_part())
        } else {
            format!("{}?room={}&view={}&solo&cleanoutput{}", self.base(), self.room, self.guest, self.password_part())
        }
    }
}

// ------------------------------------------------------------- guest control

/// One guest of the room, as the director page reports it.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Guest {
    /// The director's slot number, which the API uses to address the guest.
    pub slot: String,
    pub id: String,
    pub label: String,
}

/// Reads the answer to `getGuestList`: an object of slots, each with a stream ID and a label.
pub fn parse_guests(text: &str) -> Result<Vec<Guest>, String> {
    let text = text.trim();
    let value: serde_json::Value = serde_json::from_str(text).map_err(|_| match text {
        "timeout" => "The director page did not answer. Open the Director link in a browser and keep it open.".to_owned(),
        "" | "null" | "fail" | "false" => "The director page did not accept the request.".to_owned(),
        _ => format!("Unexpected answer from the API: {}", text.chars().take(60).collect::<String>()),
    })?;
    let serde_json::Value::Object(slots) = value else { return Err("Unexpected answer from the API.".into()) };
    let mut guests: Vec<Guest> = slots.iter().filter_map(|(slot, entry)| {
        let (id, label) = match entry {
            serde_json::Value::Object(fields) => (
                fields.get("streamID").and_then(|v| v.as_str())?.to_owned(),
                fields.get("label").and_then(|v| v.as_str()).unwrap_or("").to_owned()),
            serde_json::Value::String(id) => (id.clone(), String::new()),
            _ => return None,
        };
        Some(Guest { slot: slot.clone(), id, label })
    }).collect();
    guests.sort_by_key(|guest| guest.slot.parse::<u32>().unwrap_or(u32::MAX));
    Ok(guests)
}

/// What the interface asks the link to do to a guest.
#[derive(Clone, Debug)]
pub enum Command {
    /// Switches the guest's microphone on or off for the room.
    ToggleMic(String),
    /// Disconnects the guest.
    Hangup(String),
}

/// What the link last learnt.
#[derive(Clone, Debug, Default)]
pub struct LinkState {
    pub guests: Vec<Guest>,
    pub status: String,
    /// True once the director page has answered.
    pub connected: bool,
}

struct Link {
    key: String,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    state: std::sync::Arc<std::sync::Mutex<LinkState>>,
    commands: std::sync::mpsc::Sender<Command>,
}

impl Drop for Link {
    fn drop(&mut self) { self.stop.store(true, std::sync::atomic::Ordering::Relaxed); }
}

static LINKS: std::sync::Mutex<Vec<(u32, Link)>> = std::sync::Mutex::new(Vec::new());

fn run_link(key: String, stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    state: std::sync::Arc<std::sync::Mutex<LinkState>>, commands: std::sync::mpsc::Receiver<Command>)
{
    use std::sync::atomic::Ordering::Relaxed;
    use std::time::{Duration, Instant};
    let mut next = Instant::now();
    while !stop.load(Relaxed) {
        match commands.recv_timeout(Duration::from_millis(100)) {
            Ok(command) => {
                let (action, slot) = match &command { Command::ToggleMic(slot) => ("mic", slot), Command::Hangup(slot) => ("hangup", slot) };
                let answer = api_call(&key, action, Some(slot), None);
                if let Ok(mut state) = state.lock() {
                    if let Err(error) = answer { state.status = error; }
                }
                next = Instant::now();
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        }
        if Instant::now() < next { continue; }
        next = Instant::now() + Duration::from_secs(3);
        let answer = api_call(&key, "getGuestList", None, None).and_then(|text| parse_guests(&text));
        if let Ok(mut state) = state.lock() {
            match answer {
                Ok(guests) => { state.guests = guests; state.connected = true; state.status.clear(); }
                Err(error) => { state.connected = false; state.status = error; }
            }
        }
    }
}

/// Starts the link of every input that wants one (`(input, key)`), ends the others and restarts
/// one whose key changed. Cheap enough to call on every tick.
pub fn sync(wanted: &[(u32, String)]) {
    let Ok(mut links) = LINKS.lock() else { return };
    links.retain(|(id, link)| wanted.iter().any(|(wanted_id, key)| wanted_id == id && *key == link.key));
    for (id, key) in wanted {
        if links.iter().any(|(existing, _)| existing == id) { continue; }
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let state = std::sync::Arc::new(std::sync::Mutex::new(LinkState { status: "Looking for the director page…".into(), ..Default::default() }));
        let (sender, receiver) = std::sync::mpsc::channel();
        let (thread_key, thread_stop, thread_state) = (key.clone(), stop.clone(), state.clone());
        std::thread::spawn(move || run_link(thread_key, thread_stop, thread_state, receiver));
        links.push((*id, Link { key: key.clone(), stop, state, commands: sender }));
    }
}

/// What the link of an input last learnt, if it has one.
pub fn state(input: u32) -> Option<LinkState> {
    let links = LINKS.lock().ok()?;
    let (_, link) = links.iter().find(|(id, _)| *id == input)?;
    link.state.lock().ok().map(|state| state.clone())
}

/// Asks the link of an input to act on a guest.
pub fn send(input: u32, command: Command) {
    if let Ok(links) = LINKS.lock() {
        if let Some((_, link)) = links.iter().find(|(id, _)| *id == input) { let _ = link.commands.send(command); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_guest_list_is_read_in_slot_order() {
        let list = r#"{"10":{"streamID":"c","label":"Carol"},"2":{"streamID":"b","label":""},"1":{"streamID":"guest1","label":"Ann"}}"#;
        let guests = parse_guests(list).unwrap();
        assert_eq!(guests.iter().map(|g| g.slot.as_str()).collect::<Vec<_>>(), ["1", "2", "10"]);
        assert_eq!(guests[0], Guest { slot: "1".into(), id: "guest1".into(), label: "Ann".into() });
        assert_eq!(parse_guests("{}").unwrap(), Vec::new());
        // The answer a real room gave, with an empty label.
        assert_eq!(parse_guests(r#"{"1":{"streamID":"guest1","label":""}}"#).unwrap()[0].id, "guest1");
    }

    #[test]
    fn api_answers_that_are_not_a_guest_list_are_explained() {
        assert!(parse_guests("timeout").unwrap_err().contains("director page"));
        assert!(parse_guests("fail").is_err());
        assert!(parse_guests("[1,2]").is_err());
        assert!(parse_guests("<html>").unwrap_err().contains("Unexpected"));
    }

    #[test]
    fn api_urls_keep_every_part_in_its_place() {
        assert_eq!(api_url("K3y", "mic", Some("1"), None), "https://api.vdo.ninja/K3y/mic/1/null");
        assert_eq!(api_url("K", "getGuestList", None, None), "https://api.vdo.ninja/K/getGuestList/null/null");
        // A slash or a question mark in a value must not start a new part or a query.
        assert_eq!(api_url("K", "sendChat", None, Some("a/b?c d")), "https://api.vdo.ninja/K/sendChat/null/a%2Fb%3Fc%20d");
    }

    #[test]
    fn director_links_carry_the_key_only_when_control_is_on() {
        let call = Call { control: false, api_key: "secret".into(), ..Call::new() };
        assert!(!call.director_link().contains("api="));
        let call = Call { control: true, ..call };
        assert!(call.director_link().ends_with("&api=secret"));
        assert!(!call.guest_link().contains("secret") && !call.view_link().contains("secret"));
    }


    fn call() -> Call {
        Call { domain: "vdo.ninja".into(), room: "studioA".into(), ..Default::default() }
    }

    #[test]
    fn links_follow_the_documented_syntax() {
        let call = call();
        assert_eq!(call.guest_link(), "https://vdo.ninja/?room=studioA");
        assert_eq!(call.director_link(), "https://vdo.ninja/?director=studioA");
        assert_eq!(call.view_link(), "https://vdo.ninja/?room=studioA&scene&cleanoutput");
        let one = Call { guest: "guest_1".into(), password: "pw123".into(), ..call };
        assert_eq!(one.view_link(), "https://vdo.ninja/?room=studioA&view=guest_1&solo&cleanoutput&password=pw123");
        assert_eq!(one.guest_link(), "https://vdo.ninja/?room=studioA&password=pw123");
        assert_eq!(one.director_link(), "https://vdo.ninja/?director=studioA&password=pw123");
    }

    #[test]
    fn a_new_call_is_valid_and_rooms_differ() {
        let (a, b) = (Call::new(), Call::new());
        assert!(a.validate().is_ok());
        assert_ne!(a.room, b.room);
        assert!(a.room.len() <= 49);
    }

    #[test]
    fn bad_fields_are_refused_before_they_reach_a_link() {
        for bad in [
            Call { room: String::new(), ..call() },
            Call { room: "has space".into(), ..call() },
            Call { room: "a&b=c".into(), ..call() },
            Call { room: "x".repeat(50), ..call() },
            Call { password: "p&w".into(), ..call() },
            Call { guest: "a/b".into(), ..call() },
            Call { domain: "https://vdo.ninja".into(), ..call() },
            Call { domain: String::new(), ..call() },
            Call { domain: "a..b".into(), ..call() },
        ] {
            assert!(bad.validate().is_err(), "{bad:?} should be refused");
        }
        assert!(Call { domain: "vdo.example.org:8443".into(), ..call() }.validate().is_ok());
    }

    #[test]
    fn saved_calls_load_with_defaults() {
        let call: Call = serde_json::from_str(r#"{"room":"abc"}"#).unwrap();
        assert_eq!(call.room, "abc");
        assert!(call.password.is_empty() && call.guest.is_empty());
    }
}
