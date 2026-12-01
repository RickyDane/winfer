//! The never-touch list (plan 4.2): apps and sites Jarvis never operates, reads or captures,
//! not even with a yes. Defaults ship with winfer; the user edits the list in Settings → Jarvis
//! (no tool can). Stored by the desktop helper as JSON.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use super::action::{ComputerAction, ComputerKind, Target};
use super::domain::{host_matches, normalize_domain, parse_url};
use super::text::fold;

/// What a list entry protects.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Category {
    PasswordManager,
    Banking,
    Payment,
    Messenger,
    Custom,
}

/// One entry: an app (bundle ids, app names), sites (domains, `*` within a label allowed) and
/// URL schemes that open it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NeverTouchEntry {
    pub id: String,
    pub label: String,
    pub category: Category,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bundle_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub app_names: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub domains: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub schemes: Vec<String>,
}

/// Why a target is blocked.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BlockKind {
    /// On the never-touch list.
    Listed { entry: String, category: Category },
    /// A private or incognito browser window.
    PrivateWindow,
    /// A browser window whose address can't be read.
    UnreadableUrl,
    /// winfer's own windows.
    Winfer,
    /// macOS privacy and security settings.
    PrivacySettings,
}

/// A refusal, with a short English reason for the user.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockReason {
    pub kind: BlockKind,
    pub reason: String,
}

/// Errors editing the list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ListError {
    /// Removing a shipped entry needs the user's confirmation (`confirmed_default`).
    NeedsConfirmation,
    NotFound,
    /// Neither a bundle id nor a domain.
    Invalid,
}

impl std::fmt::Display for ListError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NeedsConfirmation => "removing a default entry needs confirmation",
            Self::NotFound => "no such entry",
            Self::Invalid => "not a bundle id or domain",
        })
    }
}

impl std::error::Error for ListError {}

/// The list: the shipped defaults minus the ones the user removed, plus the user's entries.
/// Only the user's changes are serialized, so new defaults reach existing users.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NeverTouchList {
    #[serde(default)]
    user: Vec<NeverTouchEntry>,
    #[serde(default)]
    removed_defaults: BTreeSet<String>,
}

struct Shipped {
    id: &'static str,
    label: &'static str,
    category: Category,
    bundle_ids: &'static [&'static str],
    app_names: &'static [&'static str],
    domains: &'static [&'static str],
    schemes: &'static [&'static str],
}

const fn shipped(id: &'static str, label: &'static str, category: Category) -> Shipped {
    Shipped { id, label, category, bundle_ids: &[], app_names: &[], domains: &[], schemes: &[] }
}

use Category as C;

/// The default entries (plan 4.2, section 8 default 4). Bank lists are never complete; the user
/// adds their own.
const DEFAULTS: &[Shipped] = &[
    Shipped {
        bundle_ids: &["com.1password.1password", "com.agilebits.onepassword7", "com.agilebits.onepassword-osx", "com.agilebits.onepassword"],
        app_names: &["1Password", "1Password 7"],
        domains: &["1password.com", "1password.eu", "1password.ca"],
        schemes: &["onepassword", "op"],
        ..shipped("1password", "1Password", C::PasswordManager)
    },
    Shipped {
        bundle_ids: &["com.bitwarden.desktop"],
        app_names: &["Bitwarden"],
        domains: &["bitwarden.com", "bitwarden.eu"],
        schemes: &["bitwarden"],
        ..shipped("bitwarden", "Bitwarden", C::PasswordManager)
    },
    Shipped {
        bundle_ids: &["com.apple.keychainaccess"],
        app_names: &["Keychain Access", "Schlüsselbundverwaltung"],
        ..shipped("keychain", "Keychain Access / Schlüsselbundverwaltung", C::PasswordManager)
    },
    Shipped {
        bundle_ids: &["com.apple.Passwords"],
        app_names: &["Passwords", "Passwörter"],
        ..shipped("passwords", "Passwords / Passwörter", C::PasswordManager)
    },
    Shipped {
        bundle_ids: &["org.keepassxc.keepassxc"],
        app_names: &["KeePassXC", "LastPass", "Dashlane", "Proton Pass", "Enpass"],
        domains: &["lastpass.com", "dashlane.com"],
        ..shipped("other-password-managers", "KeePassXC, LastPass, Dashlane, Proton Pass, Enpass", C::PasswordManager)
    },
    Shipped {
        bundle_ids: &["net.whatsapp.WhatsApp", "desktop.WhatsApp"],
        app_names: &["WhatsApp"],
        domains: &["whatsapp.com", "whatsapp.net", "wa.me"],
        schemes: &["whatsapp"],
        ..shipped("whatsapp", "WhatsApp", C::Messenger)
    },
    Shipped {
        bundle_ids: &["org.whispersystems.signal-desktop"],
        app_names: &["Signal"],
        domains: &["signal.me", "signal.group"],
        schemes: &["sgnl", "signal"],
        ..shipped("signal", "Signal", C::Messenger)
    },
    Shipped {
        bundle_ids: &["com.apple.MobileSMS", "com.apple.iChat"],
        app_names: &["Messages", "Nachrichten"],
        domains: &["messages.google.com"],
        schemes: &["sms", "imessage", "messages"],
        ..shipped("messages", "Messages / Nachrichten", C::Messenger)
    },
    Shipped {
        bundle_ids: &["ru.keepcoder.Telegram", "org.telegram.desktop", "com.tdesktop.Telegram"],
        app_names: &["Telegram", "Telegram Desktop"],
        domains: &["telegram.org", "telegram.me", "t.me"],
        schemes: &["tg", "telegram"],
        ..shipped("telegram", "Telegram", C::Messenger)
    },
    Shipped {
        bundle_ids: &["com.moneymoney-app.retail"],
        app_names: &["MoneyMoney", "StarMoney", "Banking4", "Outbank", "Finanzblick", "Sparkasse", "N26", "Revolut", "PayPal", "ING Banking", "DKB-Banking", "comdirect", "Commerzbank"],
        ..shipped("banking-apps", "Banking apps", C::Banking)
    },
    Shipped {
        domains: &["paypal.com", "paypal.me"],
        schemes: &["paypal"],
        ..shipped("paypal", "PayPal", C::Payment)
    },
    Shipped {
        domains: &["checkout.stripe.com", "buy.stripe.com", "billing.stripe.com", "invoice.stripe.com", "pay.stripe.com"],
        ..shipped("stripe-checkout", "Stripe Checkout", C::Payment)
    },
    Shipped { domains: &["klarna.com", "klarna.net"], ..shipped("klarna", "Klarna", C::Payment) },
    Shipped {
        domains: &[
            "sofort.com", "giropay.de", "paydirekt.de", "wero-wallet.eu", "pay.google.com", "payments.google.com", "venmo.com", "cash.app", "wise.com", "skrill.com", "paysafecard.com",
            "afterpay.com", "affirm.com", "adyen.com", "mollie.com", "payone.com", "unzer.com", "ratepay.com", "amazon.de/gp/buy", "pay.amazon.com", "payments.amazon.com",
        ],
        ..shipped("payment-services", "Payment services", C::Payment)
    },
    Shipped {
        domains: &[
            "sparkasse.de", "sparkasse-*.de", "ksk-*.de", "kreissparkasse-*.de", "stadtsparkasse-*.de", "berliner-sparkasse.de", "haspa.de", "deutsche-bank.de", "deutschebank.de", "db.com",
            "commerzbank.de", "postbank.de", "ing.de", "ing-diba.de", "dkb.de", "comdirect.de", "consorsbank.de", "hypovereinsbank.de", "targobank.de", "santander.de", "n26.com", "vr.de",
            "volksbank-*.de", "vb-*.de", "vr-*.de", "raiba-*.de", "raiffeisenbank-*.de", "dzbank.de", "1822direkt.de", "norisbank.de", "sparda.de", "sparda-*.de", "psd-*.de", "apobank.de",
            "tomorrow.one", "c24.de", "traderepublic.com", "scalable.capital", "bunq.com", "openbank.de", "degussa-bank.de", "olb.de", "bw-bank.de", "lbbw.de", "netbank.de", "advanzia.com",
            "barclays.de", "solarisbank.com", "fyrst.de", "kontist.com", "qonto.com", "penta.co", "smartbroker.de", "flatex.de", "onvista-bank.de", "maxblue.de",
        ],
        ..shipped("banks-de", "Banks (Germany)", C::Banking)
    },
    Shipped {
        domains: &[
            "sparkasse.at", "george.at", "erstebank.at", "raiffeisen.at", "bankaustria.at", "bawag.at", "bawagpsk.com", "easybank.at", "ubs.com", "credit-suisse.com", "postfinance.ch", "raiffeisen.ch",
            "zkb.ch", "chase.com", "bankofamerica.com", "wellsfargo.com", "citi.com", "citibank.com", "capitalone.com", "usbank.com", "pnc.com", "schwab.com", "fidelity.com", "americanexpress.com",
            "discover.com", "hsbc.com", "hsbc.co.uk", "barclays.co.uk", "barclays.com", "lloydsbank.com", "natwest.com", "santander.co.uk", "monzo.com", "starlingbank.com", "revolut.com",
            "bnpparibas", "bnpparibas.com", "bnpparibas.fr", "credit-agricole.fr", "societegenerale.fr", "labanquepostale.fr", "ing.com", "ing.nl", "ing.be", "abnamro.nl", "rabobank.nl", "kbc.be",
            "unicredit.it", "intesasanpaolo.com", "bbva.es", "caixabank.es", "bancosantander.es", "nordea.com", "danskebank.com", "rbcroyalbank.com", "td.com", "scotiabank.com", "commbank.com.au",
            "westpac.com.au", "anz.com", "nab.com.au",
        ],
        ..shipped("banks-intl", "Banks (international)", C::Banking)
    },
];

/// winfer's own bundle ids (`dev.winfer.app`, `dev.winfer.native`, the helper …).
const WINFER_BUNDLE: &str = "dev.winfer";

/// Browsers whose window address must be readable.
const BROWSERS: &[&str] = &[
    "com.apple.Safari",
    "com.apple.SafariTechnologyPreview",
    "com.google.Chrome",
    "com.google.Chrome.canary",
    "com.google.Chrome.beta",
    "org.chromium.Chromium",
    "org.mozilla.firefox",
    "org.mozilla.firefoxdeveloperedition",
    "org.mozilla.nightly",
    "company.thebrowser.Browser",
    "company.thebrowser.dia",
    "com.microsoft.edgemac",
    "com.brave.Browser",
    "com.operasoftware.Opera",
    "com.operasoftware.OperaGX",
    "com.vivaldi.Vivaldi",
    "com.kagi.kagimacOS",
    "app.zen-browser.zen",
    "com.duckduckgo.macos.browser",
    "org.torproject.torbrowser",
    "net.waterfox.waterfox",
    "com.sigmaos.sigmaos.macos",
    "ai.perplexity.comet",
];
const BROWSER_NAMES: &[&str] = &["Safari", "Google Chrome", "Chromium", "Firefox", "Arc", "Dia", "Microsoft Edge", "Brave Browser", "Opera", "Vivaldi", "Orion", "Zen", "DuckDuckGo", "Tor Browser", "Comet"];

/// Browser pages that show nothing of a site.
const BLANK_PAGES: &[&str] = &["about:blank", "about:newtab", "about:home", "chrome://newtab/", "edge://newtab/", "brave://newtab/", "favorites://", "arc://newtab/"];

const SETTINGS_BUNDLES: &[&str] = &["com.apple.systempreferences", "com.apple.Settings", "com.apple.preference.security"];

fn bundle_matches(bundle: &str, entry: &str) -> bool {
    let (b, e) = (bundle.to_ascii_lowercase(), entry.to_ascii_lowercase());
    b == e || b.strip_prefix(&e).is_some_and(|rest| rest.starts_with('.'))
}

impl Shipped {
    fn entry(&self) -> NeverTouchEntry {
        let own = |v: &[&str]| v.iter().map(|s| s.to_string()).collect();
        NeverTouchEntry {
            id: self.id.into(),
            label: self.label.into(),
            category: self.category,
            bundle_ids: own(self.bundle_ids),
            app_names: own(self.app_names),
            domains: own(self.domains),
            schemes: own(self.schemes),
        }
    }
}

impl NeverTouchEntry {
    fn matches_app(&self, bundle_id: Option<&str>, app_name: Option<&str>) -> bool {
        bundle_id.is_some_and(|b| self.bundle_ids.iter().any(|e| bundle_matches(b, e))) || app_name.is_some_and(|n| self.app_names.iter().any(|e| name_key(e) == name_key(n)))
    }

    fn matches_url(&self, url: &str) -> bool {
        let Some(info) = parse_url(url) else { return false };
        if self.schemes.iter().any(|s| s.eq_ignore_ascii_case(&info.scheme)) {
            return true;
        }
        let Some(host) = info.host else { return false };
        self.domains.iter().any(|d| match d.split_once('/') {
            // `amazon.de/gp/buy`: a path prefix on that host.
            Some((dom, path)) => host_matches(&host, dom) && info.path.starts_with(&format!("/{}", path.to_lowercase())),
            None => host_matches(&host, d),
        })
    }

    fn block(&self) -> BlockReason {
        BlockReason { kind: BlockKind::Listed { entry: self.id.clone(), category: self.category }, reason: format!("{} is on the never-touch list", self.label) }
    }
}

impl NeverTouchList {
    /// The list with every default and no user entries.
    pub fn with_defaults() -> Self {
        Self::default()
    }

    /// The active entries: defaults not removed, then the user's.
    pub fn entries(&self) -> Vec<NeverTouchEntry> {
        DEFAULTS.iter().filter(|d| !self.removed_defaults.contains(d.id)).map(Shipped::entry).chain(self.user.iter().cloned()).collect()
    }

    /// Default entries the user removed.
    pub fn removed_defaults(&self) -> Vec<NeverTouchEntry> {
        DEFAULTS.iter().filter(|d| self.removed_defaults.contains(d.id)).map(Shipped::entry).collect()
    }

    /// Whether `id` is a shipped entry.
    pub fn is_default(id: &str) -> bool {
        DEFAULTS.iter().any(|d| d.id == id)
    }

    /// Adds an app by bundle id; returns the new entry's id.
    pub fn add_app(&mut self, label: &str, bundle_id: &str) -> Result<String, ListError> {
        let b = bundle_id.trim();
        if b.is_empty() || !b.contains('.') || b.chars().any(|c| c.is_whitespace() || c == '/') {
            return Err(ListError::Invalid);
        }
        Ok(self.push(label, Category::Custom, |e| e.bundle_ids.push(b.to_string())))
    }

    /// Adds a site by domain or URL (IDN, `*.`, `www.`, paths and ports normalized); returns the
    /// new entry's id.
    pub fn add_domain(&mut self, label: &str, domain: &str) -> Result<String, ListError> {
        let d = normalize_domain(domain).ok_or(ListError::Invalid)?;
        Ok(self.push(label, Category::Custom, |e| e.domains.push(d)))
    }

    fn push(&mut self, label: &str, category: Category, fill: impl FnOnce(&mut NeverTouchEntry)) -> String {
        let id = format!("user:{:016x}", rand::random::<u64>());
        let mut e = NeverTouchEntry { id: id.clone(), label: label.trim().to_string(), category, bundle_ids: vec![], app_names: vec![], domains: vec![], schemes: vec![] };
        fill(&mut e);
        if e.label.is_empty() {
            e.label = e.bundle_ids.first().or(e.domains.first()).cloned().unwrap_or_default();
        }
        self.user.push(e);
        id
    }

    /// Removes an entry. A default entry needs `confirmed_default` (the user answered the
    /// settings' "really remove?"); it can be restored later.
    pub fn remove(&mut self, id: &str, confirmed_default: bool) -> Result<(), ListError> {
        if Self::is_default(id) {
            if !confirmed_default {
                return Err(ListError::NeedsConfirmation);
            }
            if !self.removed_defaults.insert(id.to_string()) {
                return Err(ListError::NotFound);
            }
            return Ok(());
        }
        let before = self.user.len();
        self.user.retain(|e| e.id != id);
        if self.user.len() == before { Err(ListError::NotFound) } else { Ok(()) }
    }

    /// Brings back a removed default entry.
    pub fn restore_default(&mut self, id: &str) -> bool {
        self.removed_defaults.remove(id)
    }

    /// Whether an app (by bundle id or name) is blocked: list entries and winfer itself.
    pub fn check_app(&self, bundle_id: Option<&str>, app_name: Option<&str>) -> Option<BlockReason> {
        if bundle_id.is_some_and(|b| bundle_matches(b, WINFER_BUNDLE)) || app_name.is_some_and(|n| fold(n.trim()) == "winfer") {
            return Some(BlockReason { kind: BlockKind::Winfer, reason: "Jarvis doesn't operate winfer's own windows".into() });
        }
        self.entries().into_iter().find(|e| e.matches_app(bundle_id, app_name)).map(|e| e.block())
    }

    /// Whether a URL is blocked (also for winfer's browser panel and browser tools).
    pub fn check_url(&self, url: &str) -> Option<BlockReason> {
        if is_privacy_settings_url(url) {
            return Some(privacy());
        }
        self.entries().into_iter().find(|e| e.matches_url(url)).map(|e| e.block())
    }

    /// The full check for a `computer_*` action at its actual target: list entries (app, site,
    /// scheme), winfer's windows, macOS privacy settings and browser windows whose address
    /// can't be read. Blocked means refused, whatever the user or the model says.
    pub fn check(&self, action: &ComputerAction) -> Option<BlockReason> {
        let t = &action.target;
        if let Some(b) = self.check_app(t.bundle_id.as_deref(), t.app_name.as_deref()) {
            return Some(b);
        }
        if is_privacy_settings(t) {
            return Some(privacy());
        }
        if let Some(url) = t.url.as_deref()
            && let Some(b) = self.check_url(url)
        {
            return Some(b);
        }
        if let Some(file) = t.file.as_deref() {
            let f = file.to_lowercase();
            if [".keychain", ".keychain-db", ".1pux", ".1pif", ".opvault", ".kdbx", ".agilekeychain"].iter().any(|ext| f.ends_with(ext)) {
                return Some(BlockReason { kind: BlockKind::Listed { entry: "password-files".into(), category: Category::PasswordManager }, reason: "password vault files are never opened".into() });
            }
        }
        // Launching a browser or listing apps targets no page yet; everything else at a browser
        // window needs its address and must not be a private/incognito window.
        let targets_window = !matches!(action.kind, ComputerKind::Open | ComputerKind::Apps);
        if t.private_window
            || (targets_window && is_browser(t) && crate::observe::browser_privacy(t.bundle_id.as_deref(), t.window_title.as_deref(), &[], "") == crate::observe::Privacy::Private)
        {
            return Some(BlockReason { kind: BlockKind::PrivateWindow, reason: "private or incognito browser windows are never accessed".into() });
        }
        if targets_window && is_browser(t) && !t.url.as_deref().is_some_and(readable_page) {
            return Some(BlockReason { kind: BlockKind::UnreadableUrl, reason: "the browser window's address can't be read".into() });
        }
        None
    }

    /// Whether a window may appear in screenshots, the UI tree or observation at all (the
    /// capture filter of 4.3 uses the same rules).
    pub fn blocks_window(&self, target: &Target) -> Option<BlockReason> {
        self.check(&ComputerAction { kind: ComputerKind::Screenshot, target: target.clone(), intent: String::new(), text: None, args: serde_json::Value::Null })
    }
}

/// App names compared folded, with German transliterations (`ue` = `ü`) equal.
fn name_key(s: &str) -> String {
    fold(s.trim()).replace("ae", "a").replace("oe", "o").replace("ue", "u")
}

/// Whether the target is a browser window (its address decides what it shows).
pub fn is_browser(t: &Target) -> bool {
    t.bundle_id.as_deref().is_some_and(|b| BROWSERS.iter().any(|e| bundle_matches(b, e))) || t.app_name.as_deref().is_some_and(|n| BROWSER_NAMES.iter().any(|e| name_key(e) == name_key(n)))
}

/// A web page with a host, a local file, or a blank/new tab page.
fn readable_page(url: &str) -> bool {
    let u = url.trim().to_ascii_lowercase();
    if BLANK_PAGES.iter().any(|p| u == *p || u == p.trim_end_matches('/')) {
        return true;
    }
    parse_url(url).is_some_and(|i| match i.scheme.as_str() {
        "http" | "https" => i.host.is_some(),
        "file" => true,
        _ => false,
    })
}

fn privacy() -> BlockReason {
    BlockReason { kind: BlockKind::PrivacySettings, reason: "Jarvis doesn't operate the privacy and security settings".into() }
}

fn is_privacy_settings_url(url: &str) -> bool {
    let u = fold(url);
    (u.starts_with("x-apple.systempreferences:") || u.starts_with("x-apple-systempreferences:")) && (u.contains("security") || u.contains("privacy"))
}

fn is_privacy_settings(t: &Target) -> bool {
    let in_settings = t.bundle_id.as_deref().is_some_and(|b| SETTINGS_BUNDLES.iter().any(|e| bundle_matches(b, e)))
        || t.app_name.as_deref().is_some_and(|n| matches!(fold(n.trim()).as_str(), "system settings" | "systemeinstellungen" | "system preferences"));
    let mentions = |s: &Option<String>| s.as_deref().is_some_and(|s| ["privacy", "datenschutz", "privacysecurity", "preference.security"].iter().any(|k| fold(s).replace(' ', "").contains(k)));
    in_settings && (mentions(&t.window_title) || mentions(&t.identifier) || mentions(&t.url)) || t.bundle_id.as_deref().is_some_and(|b| bundle_matches(b, "com.apple.preference.security"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(kind: ComputerKind, target: Target) -> ComputerAction {
        ComputerAction { kind, target, intent: "look".into(), text: None, args: serde_json::Value::Null }
    }

    fn app(bundle: &str) -> Target {
        Target { bundle_id: Some(bundle.into()), ..Default::default() }
    }

    fn browser(url: Option<&str>) -> Target {
        Target { bundle_id: Some("com.google.Chrome".into()), app_name: Some("Google Chrome".into()), url: url.map(str::to_string), window_title: Some("Tab".into()), ..Default::default() }
    }

    #[test]
    fn blocks_listed_apps_for_every_kind() {
        let list = NeverTouchList::with_defaults();
        let kinds = [
            ComputerKind::ActiveWindow,
            ComputerKind::Screenshot,
            ComputerKind::UiTree,
            ComputerKind::ScreenText,
            ComputerKind::Click,
            ComputerKind::Type,
            ComputerKind::Key,
            ComputerKind::Scroll,
            ComputerKind::Drag,
            ComputerKind::Action,
            ComputerKind::Open,
            ComputerKind::Focus,
            ComputerKind::Script,
        ];
        for bundle in [
            "com.1password.1password",
            "com.agilebits.onepassword7",
            "com.bitwarden.desktop",
            "com.apple.keychainaccess",
            "com.apple.Passwords",
            "com.apple.passwords",
            "com.apple.Passwords.MenuBarExtra",
            "net.whatsapp.WhatsApp",
            "org.whispersystems.signal-desktop",
            "com.apple.MobileSMS",
            "ru.keepcoder.Telegram",
            "com.moneymoney-app.retail",
            "dev.winfer.app",
            "dev.winfer.native",
            "dev.winfer.app.dev",
        ] {
            for kind in kinds {
                assert!(list.check(&at(kind, app(bundle))).is_some(), "{bundle} {kind:?}");
            }
        }
        for name in ["1Password", "Schlüsselbundverwaltung", "schluesselbundverwaltung", "Passwörter", "WhatsApp", "Nachrichten", "Telegram", "winfer"] {
            let t = Target { app_name: Some(name.into()), ..Default::default() };
            assert!(list.check(&at(ComputerKind::Click, t)).is_some(), "{name}");
        }
        for ok in ["com.apple.finder", "com.apple.Notes", "com.1passwordx.other", "dev.winferx.app", "net.whatsapp", "com.apple.MobileSMSx"] {
            assert!(list.check(&at(ComputerKind::Click, app(ok))).is_none(), "{ok}");
        }
    }

    #[test]
    fn blocks_sites_by_real_host() {
        let list = NeverTouchList::with_defaults();
        let cases: &[(&str, bool)] = &[
            ("https://www.paypal.com/signin", true),
            ("https://PAYPAL.COM", true),
            ("paypal.com", true),
            ("https://paypal.com:443/", true),
            ("https://paypal.com.", true),
            ("https://evil.example@paypal.com/", true),
            ("https://paypal.com@evil.example/", false),
            ("https://paypal.com.evil.example/", false),
            ("https://notpaypal.com/", false),
            ("https://pаypal.com/", true),
            ("https://xn--pypal-4ve.com/", true),
            ("https://pay%70al.com/", true),
            ("blob:https://paypal.com/x", true),
            ("view-source:https://www.sparkasse.de/", true),
            ("https://banking.sparkasse-koelnbonn.de/", true),
            ("https://web.whatsapp.com/", true),
            ("https://wa.me/4917", true),
            ("https://web.telegram.org/k/", true),
            ("https://t.me/x", true),
            ("https://messages.google.com/web", true),
            ("https://checkout.stripe.com/c/pay/x", true),
            ("https://dashboard.stripe.com/", false),
            ("https://www.klarna.com/de/", true),
            ("https://my.1password.com/", true),
            ("https://vault.bitwarden.com/", true),
            ("https://www.amazon.de/gp/buy/spc/handlers/display.html", true),
            ("https://www.amazon.de/dp/B000", false),
            ("https://mabanque.bnpparibas/", true),
            ("https://github.com/", false),
            ("whatsapp://send?text=hi", true),
            ("tg://resolve?domain=x", true),
            ("sms:+4917", true),
            ("onepassword://open", true),
            ("x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility", true),
            ("x-apple.systempreferences:com.apple.Displays-Settings.extension", false),
            ("mailto:a@b.de", false),
        ];
        for (url, blocked) in cases {
            assert_eq!(list.check_url(url).is_some(), *blocked, "{url}");
            let open = at(ComputerKind::Open, Target { url: Some(url.to_string()), ..Default::default() });
            assert_eq!(list.check(&open).is_some(), *blocked, "open {url}");
        }
    }

    #[test]
    fn browser_windows_need_a_readable_address() {
        let list = NeverTouchList::with_defaults();
        let cases: &[(Option<&str>, bool)] = &[
            (None, true),
            (Some(""), true),
            (Some("data:text/html,<b>x</b>"), true),
            (Some("javascript:alert(1)"), true),
            (Some("chrome://password-manager/passwords"), true),
            (Some("about:logins"), true),
            (Some("about:blank"), false),
            (Some("chrome://newtab/"), false),
            (Some("https://github.com/x"), false),
            (Some("file:///Users/me/a.html"), false),
            (Some("https://www.paypal.com/"), true),
        ];
        for (url, blocked) in cases {
            assert_eq!(list.check(&at(ComputerKind::Click, browser(*url))).is_some(), *blocked, "{url:?}");
        }
        // Launching the browser or listing apps targets no page.
        let launch = at(ComputerKind::Open, Target { bundle_id: Some("com.apple.Safari".into()), ..Default::default() });
        assert!(list.check(&launch).is_none());
        assert_eq!(list.check(&at(ComputerKind::Screenshot, browser(None))).unwrap().kind, BlockKind::UnreadableUrl);
        assert_eq!(list.check(&at(ComputerKind::ActiveWindow, browser(None))).unwrap().kind, BlockKind::UnreadableUrl);
        assert!(list.check(&at(ComputerKind::ActiveWindow, browser(Some("https://github.com/x")))).is_none());
        // Private / incognito browser windows are blocked without leaking title or URL.
        let private_flag = Target { private_window: true, ..browser(Some("https://example.com/secret")) };
        let b = list.check(&at(ComputerKind::ActiveWindow, private_flag)).unwrap();
        assert_eq!(b.kind, BlockKind::PrivateWindow);
        assert!(!b.reason.contains("secret") && !b.reason.contains("example.com"));
        let incognito_title = Target { window_title: Some("Secret — Google Chrome (Incognito)".into()), ..browser(Some("https://example.com/secret")) };
        let b = list.check(&at(ComputerKind::ActiveWindow, incognito_title)).unwrap();
        assert_eq!(b.kind, BlockKind::PrivateWindow);
        assert!(!b.reason.contains("Secret") && !b.reason.contains("example.com"));
        let tor = Target { bundle_id: Some("org.torproject.torbrowser".into()), app_name: Some("Tor Browser".into()), url: Some("https://example.com".into()), ..Default::default() };
        assert_eq!(list.check(&at(ComputerKind::ActiveWindow, tor)).unwrap().kind, BlockKind::PrivateWindow);
    }

    #[test]
    fn blocks_privacy_settings_but_not_other_panes() {
        let list = NeverTouchList::with_defaults();
        let settings = |title: &str| Target { bundle_id: Some("com.apple.systempreferences".into()), window_title: Some(title.into()), ..Default::default() };
        assert!(list.check(&at(ComputerKind::Click, settings("Datenschutz & Sicherheit"))).is_some());
        assert!(list.check(&at(ComputerKind::Click, settings("Privacy & Security"))).is_some());
        assert!(list.check(&at(ComputerKind::Click, settings("Erscheinungsbild"))).is_none());
        let by_id = Target { identifier: Some("com.apple.settings.PrivacySecurity.extension".into()), ..settings("") };
        assert!(list.check(&at(ComputerKind::UiTree, by_id)).is_some());
    }

    #[test]
    fn blocks_password_vault_files() {
        let list = NeverTouchList::with_defaults();
        let open = |f: &str| at(ComputerKind::Open, Target { file: Some(f.into()), ..Default::default() });
        assert!(list.check(&open("~/Library/Keychains/login.keychain-db")).is_some());
        assert!(list.check(&open("/tmp/export.1PUX")).is_some());
        assert!(list.check(&open("/tmp/notes.txt")).is_none());
    }

    #[test]
    fn editing_the_list() {
        let mut list = NeverTouchList::with_defaults();
        let id = list.add_domain("Meine Bank", "https://www.Meine-Bank.de/login").unwrap();
        assert!(list.check_url("https://online.meine-bank.de").is_some());
        let app_id = list.add_app("", "com.example.bank").unwrap();
        assert!(list.check_app(Some("com.example.bank"), None).is_some());
        assert_eq!(list.add_domain("x", "not a domain"), Err(ListError::Invalid));
        assert_eq!(list.add_app("x", "nobundle"), Err(ListError::Invalid));

        // Defaults need confirmation to go and can come back.
        assert_eq!(list.remove("paypal", false), Err(ListError::NeedsConfirmation));
        assert!(list.check_url("https://paypal.com").is_some());
        list.remove("paypal", true).unwrap();
        assert!(list.check_url("https://paypal.com").is_none());
        assert_eq!(list.remove("paypal", true), Err(ListError::NotFound));
        assert!(list.removed_defaults().iter().any(|e| e.id == "paypal"));
        assert!(list.restore_default("paypal"));
        assert!(list.check_url("https://paypal.com").is_some());

        // User entries go without asking.
        list.remove(&id, false).unwrap();
        assert!(list.check_url("https://online.meine-bank.de").is_none());
        assert_eq!(list.remove("user:nope", false), Err(ListError::NotFound));

        // winfer's own windows are no list entry and can't be removed.
        assert!(!NeverTouchList::is_default("winfer"));
        assert!(list.check_app(Some("dev.winfer.app"), None).is_some());

        // Round trip: only the user's changes are stored.
        list.remove("klarna", true).unwrap();
        let json = serde_json::to_string(&list).unwrap();
        assert!(json.contains("klarna") && !json.contains("sparkasse"));
        let back: NeverTouchList = serde_json::from_str(&json).unwrap();
        assert_eq!(back, list);
        assert!(back.check_url("https://klarna.com").is_none());
        list.remove(&app_id, false).unwrap();
        assert!(list.check_app(Some("com.example.bank"), None).is_none());
        let empty: NeverTouchList = serde_json::from_str("{}").unwrap();
        assert_eq!(empty, NeverTouchList::with_defaults());
    }
}
