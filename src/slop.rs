//! Brix OS in place of NetworkManager: the same calls as nm.rs, on three
//! files. /dev/wifi names the network the card is on, and a write to it
//! makes the wifi brick read /etc/wifi anew and join; a write of "off"
//! makes it leave and sleep until the next other write. /etc/wifi holds
//! the saved networks, the first one tried first. /proc/log has the
//! lines the brick wrote for each network its last scan heard.
//!
//! Built with `--no-default-features`; Brix OS has no system bus.

use std::fs;
use std::time::{Duration, Instant};

const DEV: &str = "/dev/wifi";
const SAVED: &str = "/etc/wifi";
const LOG: &str = "/proc/log";

/// How a network is locked, as the access point says.
#[derive(Clone, Copy, PartialEq, Debug)]
#[allow(dead_code)]
pub enum Lock {
    Open,
    Psk,
    Sae,
    Enterprise,
}

impl Lock {
    pub fn label(self) -> &'static str {
        match self {
            Lock::Open => "open",
            Lock::Psk => "WPA2",
            Lock::Sae => "WPA3",
            Lock::Enterprise => "802.1X",
        }
    }
}

/// One network. A saved or live one is known by its name.
#[derive(Clone)]
pub struct Net {
    pub ssid: String,
    pub strength: u8,
    pub lock: Lock,
    pub saved: Option<String>,
    pub active: Option<String>,
    pub metered: bool,
}

/// Brix OS runs no VPN yet, so this list stays empty.
#[derive(Clone)]
pub struct Vpn {
    pub name: String,
    pub conn: String,
    pub active: Option<String>,
}

pub struct Look {
    pub wifi_on: bool,
    pub nets: Vec<Net>,
    pub vpns: Vec<Vpn>,
    pub now: String,
}

#[allow(dead_code)]
pub enum Outcome {
    Up,
    Failed,
    Slow,
}

#[derive(Clone)]
pub struct Nm;

const NOT_YET: &str = "Brix OS cannot do that yet";

impl Nm {
    pub fn new() -> Result<Nm, String> {
        Ok(Nm)
    }

    pub fn has_wifi(&self) -> bool {
        fs::metadata(DEV).is_ok()
    }

    pub fn look(&self) -> Look {
        let on = on_now();
        let saved = saved_names(&fs::read_to_string(SAVED).unwrap_or_default());
        let mut nets: Vec<Net> = heard(&fs::read_to_string(LOG).unwrap_or_default())
            .into_iter()
            .map(|(ssid, strength, lock)| Net { ssid, strength, lock, saved: None, active: None, metered: false })
            .collect();
        // The live network is listed even when the log has rolled past it.
        if !on.is_empty() && !nets.iter().any(|n| n.ssid == on) {
            nets.push(Net { ssid: on.clone(), strength: 0, lock: Lock::Psk, saved: None, active: None, metered: false });
        }
        for n in &mut nets {
            n.saved = saved.contains(&n.ssid).then(|| n.ssid.clone());
            n.active = (n.ssid == on).then(|| n.ssid.clone());
        }
        // The live one first, then saved ones, then the strongest.
        nets.sort_by_key(|n| (n.active.is_none(), n.saved.is_none(), 255 - n.strength));
        let now = if on.is_empty() { "on no network".to_string() } else { format!("on {on}") };
        let wifi_on = !off_now();
        let now = if wifi_on { now } else { "the radio is off".to_string() };
        Look { wifi_on, nets, vpns: Vec::new(), now }
    }

    /// On no network, a write makes the brick scan and join at once. On a
    /// network the same write would drop the link, so nothing is asked.
    /// A second ask within ten seconds would stop the scan that runs.
    pub fn scan(&self) {
        use std::sync::atomic::{AtomicU64, Ordering};
        static ASKED: AtomicU64 = AtomicU64::new(0);
        if !on_now().is_empty() || off_now() {
            return;
        }
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        if now < ASKED.load(Ordering::Relaxed) + 10 {
            return;
        }
        ASKED.store(now, Ordering::Relaxed);
        let _ = fs::write(DEV, "join\n");
    }

    /// Put the network first in /etc/wifi and tell the brick to join.
    pub fn connect(&self, net: &Net, password: Option<&str>) -> Result<(String, Option<String>), String> {
        let old = fs::read_to_string(SAVED).unwrap_or_default();
        fs::write(SAVED, first(&old, &net.ssid, password)).map_err(|e| e.to_string())?;
        fs::write(DEV, "join\n").map_err(|e| e.to_string())?;
        let made = net.saved.is_none().then(|| net.ssid.clone());
        Ok((net.ssid.clone(), made))
    }

    /// Wait until /dev/wifi names the network. Only a person who pressed
    /// Enter waits here, so two reads a second cost nothing while idle.
    pub fn wait(&self, name: &str, limit: Duration) -> Outcome {
        let end = Instant::now() + limit;
        // The brick first leaves the network it is on.
        std::thread::sleep(Duration::from_secs(1));
        while Instant::now() < end {
            if on_now() == name {
                return Outcome::Up;
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        Outcome::Failed
    }

    pub fn forget(&self, name: &str) -> Result<(), String> {
        let old = fs::read_to_string(SAVED).unwrap_or_default();
        fs::write(SAVED, without(&old, name)).map_err(|e| e.to_string())
    }

    /// Brix OS is on one network at most, so to leave it is to switch
    /// the radio off; Enter on a network or w switches it on again.
    pub fn disconnect(&self, _active: &str) -> Result<(), String> {
        self.set_wifi(false)
    }

    pub fn set_metered(&self, _saved: &str, _on: bool) -> Result<(), String> {
        Err(NOT_YET.into())
    }

    pub fn set_wifi(&self, on: bool) -> Result<(), String> {
        fs::write(DEV, if on { "join\n" } else { "off\n" }).map_err(|e| e.to_string())
    }

    pub fn vpn_up(&self, _conn: &str) -> Result<String, String> {
        Err(NOT_YET.into())
    }
}

fn on_now() -> String {
    first_line(&fs::read_to_string(DEV).unwrap_or_default())
}

/// With the radio switched off, /dev/wifi is an empty line, then "off".
fn off_now() -> bool {
    is_off(&fs::read_to_string(DEV).unwrap_or_default())
}

fn is_off(text: &str) -> bool {
    text.lines().nth(1) == Some("off")
}

/// /dev/wifi is the network's name, then its signal on a second line
/// ("Name\n-56\n"); the name is the first line alone.
fn first_line(text: &str) -> String {
    text.lines().next().unwrap_or("").to_string()
}

/// The networks of the last scan, from the brick's lines in the log:
/// "wifi: network NAME, channel 11, signal -76 dBm, open". Of several
/// access points with one name, the strongest counts.
fn heard(log: &str) -> Vec<(String, u8, Lock)> {
    let mut nets: Vec<(String, u8, Lock)> = Vec::new();
    for line in log.lines() {
        if line.starts_with("wifi: the card starts") {
            nets.clear();
            continue;
        }
        let Some(rest) = line.strip_prefix("wifi: network ") else { continue };
        // A name may hold commas, so read from the right.
        let mut parts = rest.rsplitn(4, ", ");
        let (Some(lock), Some(signal), Some(_channel), Some(name)) = (parts.next(), parts.next(), parts.next(), parts.next()) else { continue };
        let lock = match lock {
            "open" => Lock::Open,
            "WPA2" => Lock::Psk,
            "WPA3 only" => Lock::Sae,
            _ => Lock::Enterprise,
        };
        let dbm: i32 = signal.trim_start_matches("signal ").trim_end_matches(" dBm").parse().unwrap_or(-100);
        // -50 dBm and better is full strength, -100 is none.
        let strength = ((dbm + 100) * 2).clamp(0, 100) as u8;
        match nets.iter_mut().find(|n| n.0 == name) {
            Some(n) => n.1 = n.1.max(strength),
            None => nets.push((name.to_string(), strength, lock)),
        }
    }
    nets
}

/// The names /etc/wifi holds, one "name=..." line each.
fn saved_names(text: &str) -> Vec<String> {
    text.lines().filter_map(|l| l.strip_prefix("name=")).map(str::to_string).collect()
}

/// /etc/wifi as blocks: a "name=" line and the lines that belong to it.
fn blocks(text: &str) -> Vec<(String, Vec<String>)> {
    let mut out: Vec<(String, Vec<String>)> = Vec::new();
    for line in text.lines() {
        match line.strip_prefix("name=") {
            Some(name) => out.push((name.to_string(), vec![line.to_string()])),
            None => {
                if let Some(last) = out.last_mut() {
                    last.1.push(line.to_string());
                }
            }
        }
    }
    out
}

fn join_blocks(blocks: &[(String, Vec<String>)]) -> String {
    blocks.iter().flat_map(|b| b.1.iter()).map(|l| format!("{l}\n")).collect()
}

/// /etc/wifi with this network first. A saved one keeps its password
/// unless a new one is given.
fn first(text: &str, name: &str, password: Option<&str>) -> String {
    let mut all = blocks(text);
    let old = all.iter().position(|b| b.0 == name).map(|i| all.remove(i));
    let block = match (old, password) {
        (Some(b), None) => b,
        (_, Some(p)) => (name.to_string(), vec![format!("name={name}"), format!("password={p}")]),
        (None, None) => (name.to_string(), vec![format!("name={name}")]),
    };
    all.insert(0, block);
    join_blocks(&all)
}

fn without(text: &str, name: &str) -> String {
    let all: Vec<_> = blocks(text).into_iter().filter(|b| b.0 != name).collect();
    join_blocks(&all)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_network_is_the_first_line_of_dev_wifi() {
        assert_eq!(first_line("Home\n-56\n"), "Home");
        assert_eq!(first_line("Home\n"), "Home");
        assert_eq!(first_line(""), "");
    }

    #[test]
    fn the_radio_is_off_when_the_second_line_says_so() {
        assert!(is_off("\noff\n"));
        assert!(!is_off("Home\n-56\n"));
        assert!(!is_off(""));
        assert_eq!(first_line("\noff\n"), "");
    }

    #[test]
    fn the_last_scan_counts_and_the_strongest_of_a_name() {
        let log = "wifi: the card starts its firmware; revision 1\n\
                   wifi: network Old, channel 1, signal -60 dBm, WPA2\n\
                   wifi: the card starts its firmware; revision 1\n\
                   wifi: network Cafe, Upstairs, channel 11, signal -76 dBm, open\n\
                   wifi: network Home, channel 36, signal -80 dBm, WPA2\n\
                   wifi: network Home, channel 1, signal -55 dBm, WPA2\n\
                   wifi: network New, channel 6, signal -40 dBm, WPA3 only\n";
        let nets = heard(log);
        assert_eq!(nets.len(), 3);
        assert_eq!(nets[0], ("Cafe, Upstairs".to_string(), 48, Lock::Open));
        assert_eq!(nets[1], ("Home".to_string(), 90, Lock::Psk));
        assert_eq!(nets[2], ("New".to_string(), 100, Lock::Sae));
    }

    #[test]
    fn a_joined_network_goes_first_and_keeps_its_password() {
        let text = "name=A\npassword=one\nname=B\npassword=two\n";
        assert_eq!(first(text, "B", None), "name=B\npassword=two\nname=A\npassword=one\n");
        assert_eq!(first(text, "C", Some("three")), "name=C\npassword=three\nname=A\npassword=one\nname=B\npassword=two\n");
        assert_eq!(first(text, "A", Some("new")), "name=A\npassword=new\nname=B\npassword=two\n");
        assert_eq!(first("", "Open", None), "name=Open\n");
    }

    #[test]
    fn a_forgotten_network_takes_its_password_along() {
        let text = "name=A\npassword=one\nname=B\npassword=two\n";
        assert_eq!(without(text, "A"), "name=B\npassword=two\n");
        assert_eq!(saved_names(text), vec!["A", "B"]);
    }
}
