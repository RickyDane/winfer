//! Which provider's server a machine is, as it finds out itself and tells paired machines
//! (`machine.get`): so that a paired server shows on its provider's page, whoever made it.

use super::api::Provider;
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

/// After the provider's metadata service didn't answer.
const AGAIN_AFTER: Duration = Duration::from_secs(5 * 60);

#[derive(Clone, Debug, PartialEq)]
pub struct Identity {
    pub provider: Provider,
    /// As the provider's API has it. instabox doesn't tell its machines.
    pub id: Option<String>,
    pub host: String,
}

/// It comes from another machine and goes into addresses that are asked with the user's key.
fn is_id(p: Provider, id: &str) -> bool {
    match p {
        Provider::Hetzner => (1..=20).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_digit()),
        Provider::Vultr => id.len() == 36 && id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-'),
        Provider::Instabox => id.len() <= 64 && id.starts_with("m_") && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'),
    }
}

impl Identity {
    pub fn to_json(&self) -> Value {
        json!({ "provider": self.provider.id(), "id": self.id, "host": self.host })
    }

    /// None for a provider winfer doesn't know, or an id that can't be one.
    pub fn parse(v: &Value) -> Option<Self> {
        let provider = Provider::from_id(v["provider"].as_str()?)?;
        let id = match v["id"].as_str() {
            Some(id) if is_id(provider, id) => Some(id.to_string()),
            None if provider == Provider::Instabox => None,
            _ => return None,
        };
        Some(Self { provider, id, host: v["host"].as_str().unwrap_or_default().to_string() })
    }

    /// This machine's. Blocks for up to two seconds, at a provider that doesn't answer.
    pub fn own() -> Option<Self> {
        static OWN: Mutex<Option<(Instant, Option<Identity>)>> = Mutex::new(None);
        let provider = here()?;
        let mut own = OWN.lock();
        if let Some((at, known)) = own.as_ref()
            && (known.is_some() || at.elapsed() < AGAIN_AFTER)
        {
            return known.clone();
        }
        let id = address(provider).map(|url| ask(url).filter(|id| is_id(provider, id)));
        // Without the id a provider would have told, there's nothing to go by.
        let found = (!matches!(id, Some(None))).then(|| Identity { provider, id: id.flatten(), host: sysinfo::System::host_name().unwrap_or_default() });
        *own = Some((Instant::now(), found.clone()));
        found
    }
}

/// The provider whose machine this is, without asking anybody.
fn here() -> Option<Provider> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    if std::path::Path::new("/usr/local/sbin/instabox-guest-agent").exists() {
        return Some(Provider::Instabox);
    }
    by_vendor(&std::fs::read_to_string("/sys/class/dmi/id/sys_vendor").ok()?)
}

fn by_vendor(vendor: &str) -> Option<Provider> {
    match vendor.trim() {
        "Hetzner" => Some(Provider::Hetzner),
        "Vultr" => Some(Provider::Vultr),
        _ => None,
    }
}

/// Where a provider tells a server its id; only the server itself gets there.
fn address(p: Provider) -> Option<&'static str> {
    match p {
        Provider::Hetzner => Some("http://169.254.169.254/hetzner/v1/metadata/instance-id"),
        Provider::Vultr => Some("http://169.254.169.254/v1/instance-v2-id"),
        Provider::Instabox => None,
    }
}

fn ask(url: &str) -> Option<String> {
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(2))).proxy(None).build().into();
    let text = agent.get(url).call().ok()?.body_mut().read_to_string().ok()?;
    Some(text.trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_machine_says_is_read_back() {
        for (provider, id) in [(Provider::Hetzner, Some("4711")), (Provider::Vultr, Some("cb676a46-66fd-4dfb-b839-443f2e6c0b60")), (Provider::Instabox, None)] {
            let me = Identity { provider, id: id.map(str::to_string), host: "box".into() };
            assert_eq!(Identity::parse(&me.to_json()), Some(me));
        }
    }

    #[test]
    fn an_id_that_isnt_one_is_refused() {
        for (provider, id) in [("hetzner", "1/actions/x"), ("hetzner", ""), ("vultr", "../account"), ("vultr", "4711"), ("instabox", "m_1/x"), ("aws", "1")] {
            assert_eq!(Identity::parse(&json!({ "provider": provider, "id": id })), None, "{provider} {id}");
        }
        assert_eq!(Identity::parse(&json!({ "provider": "hetzner" })), None);
        assert_eq!(Identity::parse(&Value::Null), None);
    }

    #[test]
    fn the_vendor_says_whose_it_is() {
        assert_eq!((by_vendor("Hetzner\n"), by_vendor("Vultr"), by_vendor("QEMU")), (Some(Provider::Hetzner), Some(Provider::Vultr), None));
    }
}
