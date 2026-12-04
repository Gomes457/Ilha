//! System pop-ups: charger plugged/unplugged and low battery, Wi-Fi/internet connected or lost,
//! and headphones (Bluetooth or USB) connected or removed. The first look only learns the state.
use windows::Networking::Connectivity::NetworkInformation;
use windows::Win32::Media::Audio::{eRender, IMMDeviceEnumerator, MMDeviceEnumerator};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};

#[derive(Default)]
pub struct Watch {
    power: Option<(bool, u8)>,
    net: Option<Option<String>>,
    audio: Option<Vec<String>>,
    ticks: u32,
}

/// (on AC power, battery %), or None on a PC without a battery.
fn power() -> Option<(bool, u8)> {
    let mut s = SYSTEM_POWER_STATUS::default();
    unsafe { GetSystemPowerStatus(&mut s).ok()? };
    (s.BatteryFlag & 128 == 0 && s.BatteryLifePercent <= 100).then_some((s.ACLineStatus == 1, s.BatteryLifePercent))
}

/// Name of the network that reaches the internet ("Wi-Fi: Casa"), None when offline.
fn network() -> Option<String> {
    let p = NetworkInformation::GetInternetConnectionProfile().ok()?;
    let name = p.ProfileName().ok()?.to_string();
    Some(if p.IsWlanConnectionProfile().unwrap_or(false) { format!("Wi-Fi conectado: {name}") } else { format!("Internet conectada: {name}") })
}

fn outputs() -> Option<Vec<String>> {
    let devices: IMMDeviceEnumerator = unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()? };
    Some(crate::mic::endpoints(&devices, eRender).into_iter().map(|(_, n)| n).filter(|n| !crate::mic::is_cable(n)).collect())
}

fn power_msg(old: (bool, u8), new: (bool, u8)) -> Option<String> {
    match (old.0, new.0) {
        (false, true) => Some(format!("Carregando · {}%", new.1)),
        (true, false) => Some(format!("Na bateria · {}%", new.1)),
        (false, false) if old.1 > 20 && new.1 <= 20 || old.1 > 10 && new.1 <= 10 => Some(format!("Bateria fraca · {}%", new.1)),
        _ => None,
    }
}

fn audio_msgs(old: &[String], new: &[String]) -> Vec<String> {
    let added = new.iter().filter(|n| !old.contains(n)).map(|n| format!("Conectado: {n}"));
    let removed = old.iter().filter(|n| !new.contains(n)).map(|n| format!("Desconectado: {n}"));
    added.chain(removed).collect()
}

impl Watch {
    /// Call once a second; returns what changed since the last call.
    pub fn poll(&mut self) -> Vec<String> {
        let mut out = Vec::new();
        if let Some(now) = power() {
            if let Some(m) = self.power.and_then(|old| power_msg(old, now)) {
                out.push(m);
            }
            self.power = Some(now);
        }
        self.ticks += 1;
        if self.ticks % 3 != 1 {
            return out;
        }
        let net = network();
        if let Some(old) = self.net.as_ref().filter(|old| **old != net) {
            out.push(match (&net, old) {
                (Some(n), _) => n.clone(),
                (None, _) => "Sem internet".to_string(),
            });
        }
        self.net = Some(net);
        if let Some(now) = outputs() {
            if let Some(old) = &self.audio {
                out.extend(audio_msgs(old, &now));
            }
            self.audio = Some(now);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages() {
        assert_eq!(power_msg((false, 50), (true, 50)).as_deref(), Some("Carregando · 50%"));
        assert_eq!(power_msg((true, 50), (false, 50)).as_deref(), Some("Na bateria · 50%"));
        assert_eq!(power_msg((false, 21), (false, 20)).as_deref(), Some("Bateria fraca · 20%"));
        assert_eq!(power_msg((false, 20), (false, 19)), None);
        assert_eq!(power_msg((true, 20), (true, 10)), None);
        let (a, b) = (vec!["Alto-falantes".to_string()], vec!["Alto-falantes".to_string(), "Fones (JBL)".to_string()]);
        assert_eq!(audio_msgs(&a, &b), vec!["Conectado: Fones (JBL)"]);
        assert_eq!(audio_msgs(&b, &a), vec!["Desconectado: Fones (JBL)"]);
    }
}
