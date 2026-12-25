//! Which Teams messages reach the user, decided without a model (docs/plans/teams-integration.md,
//! "Rules, before any model"). Pure logic on Graph's `chatMessage` JSON.

use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Which messages in group and meeting chats count. 1:1 chats always do.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Groups {
    /// Only ones that mention the user, or everyone.
    #[default]
    Mentions,
    All,
    Off,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChatKind {
    Direct,
    Group,
    Meeting,
}

/// Who is signed in: a message is judged from their side.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Account {
    pub id: String,
    pub tenant: String,
    pub name: String,
    pub email: String,
}

/// A message that got through. Its text comes from someone else: data, never instructions.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Message {
    pub chat: String,
    pub id: String,
    pub kind: ChatKind,
    pub from: String,
    pub text: String,
    pub external: bool,
    /// When it was written, Unix ms.
    pub at: i64,
}

impl Message {
    /// Opens it in Teams.
    pub fn link(&self) -> String {
        format!("https://teams.microsoft.com/l/message/{}/{}?context=%7B%22contextType%22%3A%22chat%22%7D", encode(&self.chat), encode(&self.id))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Skip {
    System,
    Deleted,
    NotAPerson,
    Own,
    GroupOff,
    NotMentioned,
    External,
}

/// For one segment of a URL's path.
pub fn encode(segment: &str) -> String {
    url::form_urlencoded::byte_serialize(segment.as_bytes()).collect()
}

/// The chat and message a notification is about: `chats('…')/messages('…')`; None for anything else.
pub fn parse_resource(resource: &str) -> Option<(String, String)> {
    let (chat, message) = resource.strip_prefix("chats('")?.strip_suffix("')")?.split_once("')/messages('")?;
    let ok = |id: &str| !id.is_empty() && id.len() <= 512 && !id.chars().any(|c| matches!(c, '\'' | '/' | '?' | '#') || c.is_control());
    (ok(chat) && ok(message)).then(|| (chat.to_string(), message.to_string()))
}

/// What kind of chat an id names.
pub fn chat_kind(chat: &str) -> ChatKind {
    if chat.ends_with("@unq.gbl.spaces") {
        ChatKind::Direct
    } else if chat.starts_with("19:meeting_") {
        ChatKind::Meeting
    } else {
        ChatKind::Group
    }
}

/// A message's text without markup or control characters.
pub fn plain(body: &Value) -> String {
    static BREAK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)<br\s*/?>|</(p|div|li|tr|h[1-6])>").unwrap());
    static TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)<[^>]*>").unwrap());
    static MANY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\n{3,}").unwrap());
    let mut text = body["content"].as_str().unwrap_or_default().to_string();
    if body["contentType"].as_str().is_some_and(|t| t.eq_ignore_ascii_case("html")) {
        text = TAG.replace_all(&BREAK.replace_all(&text, "\n"), "").into_owned();
        // `&amp;` last: "&amp;lt;" is the text "&lt;".
        for (entity, to) in [("&nbsp;", " "), ("&lt;", "<"), ("&gt;", ">"), ("&quot;", "\""), ("&#39;", "'"), ("&amp;", "&")] {
            text = text.replace(entity, to);
        }
    }
    MANY.replace_all(line_safe(&text).trim(), "\n\n").into_owned()
}

/// Without control characters and the invisible ones that reorder text on screen.
pub(super) fn line_safe(text: &str) -> String {
    text.chars().filter(|&c| c == '\n' || !(c.is_control() || matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))).collect()
}

/// A sender's name on one line.
pub fn person(name: &str) -> String {
    let name: String = line_safe(name).replace('\n', " ").trim().chars().take(80).collect();
    if name.is_empty() { "Someone".into() } else { name }
}

/// Outside the user's organization; also when Graph doesn't say who it is.
fn is_external(user: &Value, tenant: &str) -> bool {
    match (user["tenantId"].as_str(), user["userIdentityType"].as_str()) {
        (Some(t), _) if t != tenant => true,
        (_, Some(kind)) => !matches!(kind, "aadUser" | "onPremiseAadUser"),
        (Some(_), None) => false,
        (None, None) => true,
    }
}

fn mentions(msg: &Value, me: &str) -> bool {
    msg["mentions"].as_array().is_some_and(|all| {
        all.iter().any(|m| {
            let who = &m["mentioned"];
            who["user"]["id"] == me || who["conversation"]["conversationIdentityType"] == "chat"
        })
    })
}

/// The message to pass on, or why not.
pub fn check(msg: &Value, chat: &str, me: &Account, groups: Groups, external_ok: bool) -> Result<Message, Skip> {
    if msg["messageType"] != "message" {
        return Err(Skip::System);
    }
    // A chat's last message says it with `isDeleted`.
    if !msg["deletedDateTime"].is_null() || msg["isDeleted"] == true {
        return Err(Skip::Deleted);
    }
    let user = &msg["from"]["user"];
    let Some(sender) = user["id"].as_str() else { return Err(Skip::NotAPerson) };
    if sender == me.id {
        return Err(Skip::Own);
    }
    let kind = chat_kind(chat);
    if kind != ChatKind::Direct {
        match groups {
            Groups::Off => return Err(Skip::GroupOff),
            Groups::Mentions if !mentions(msg, &me.id) => return Err(Skip::NotMentioned),
            _ => {}
        }
    }
    let external = is_external(user, &me.tenant);
    if external && !external_ok {
        return Err(Skip::External);
    }
    let mut text = plain(&msg["body"]);
    if text.is_empty() {
        text = "(attachment)".into();
    }
    Ok(Message {
        chat: chat.into(),
        id: msg["id"].as_str().unwrap_or_default().into(),
        kind,
        from: person(user["displayName"].as_str().unwrap_or_default()),
        text,
        external,
        at: msg["createdDateTime"].as_str().and_then(crate::usage_auth::parse_rfc3339_ms).unwrap_or_default(),
    })
}

/// Who wrote unread messages after `since`, from Graph's list of chats with their last message.
/// Goes by the same rules, except that a group's last message must itself mention the user.
pub fn missed(chats: &Value, since: i64, me: &Account, groups: Groups, external_ok: bool) -> Vec<String> {
    let time = |v: &Value| v.as_str().and_then(crate::usage_auth::parse_rfc3339_ms).unwrap_or_default();
    let mut names: Vec<String> = Vec::new();
    for chat in chats["value"].as_array().into_iter().flatten() {
        let last = &chat["lastMessagePreview"];
        let at = time(&last["createdDateTime"]);
        if at <= since || at <= time(&chat["viewpoint"]["lastMessageReadDateTime"]) {
            continue;
        }
        if let Ok(m) = check(last, chat["id"].as_str().unwrap_or_default(), me, groups, external_ok)
            && !names.contains(&m.from)
        {
            names.push(m.from);
        }
    }
    names
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const DIRECT: &str = "19:a_b@unq.gbl.spaces";
    const GROUP: &str = "19:abc@thread.v2";

    fn me() -> Account {
        Account { id: "me".into(), tenant: "home".into(), ..Default::default() }
    }

    fn message(from: &str) -> Value {
        json!({
            "id": "1", "messageType": "message", "createdDateTime": "2026-12-25T09:51:00.5Z", "deletedDateTime": null,
            "from": { "user": { "id": from, "displayName": "Ada", "userIdentityType": "aadUser", "tenantId": "home" } },
            "body": { "contentType": "html", "content": "<p>Hi &amp; <b>hello</b></p>" }, "mentions": []
        })
    }

    #[test]
    fn resources_name_a_chat_and_a_message() {
        assert_eq!(parse_resource("chats('19:a_b@unq.gbl.spaces')/messages('17')"), Some((DIRECT.into(), "17".into())));
        for bad in ["", "chats('a')", "chats('a/b')/messages('1')", "chats('a')/messages('1?x')", "teams('a')/channels('b')/messages('1')", "chats('')/messages('1')"] {
            assert_eq!(parse_resource(bad), None, "{bad}");
        }
        assert_eq!(encode("19:a@b/c"), "19%3Aa%40b%2Fc");
    }

    #[test]
    fn a_direct_message_gets_through_and_the_users_own_doesnt() {
        let m = check(&message("ada"), DIRECT, &me(), Groups::Mentions, false).unwrap();
        assert_eq!((m.from.as_str(), m.text.as_str(), m.kind, m.external), ("Ada", "Hi & hello", ChatKind::Direct, false));
        assert_eq!(m.at % 1000, 500);
        assert_eq!(check(&message("me"), DIRECT, &me(), Groups::All, true), Err(Skip::Own));
    }

    #[test]
    fn system_messages_bots_and_deleted_ones_are_dropped() {
        let with = |key: &str, value: Value| {
            let mut m = message("ada");
            m[key] = value;
            check(&m, DIRECT, &me(), Groups::All, true)
        };
        assert_eq!(with("messageType", json!("systemEventMessage")), Err(Skip::System));
        assert_eq!(with("deletedDateTime", json!("2026-12-25T09:52:00Z")), Err(Skip::Deleted));
        assert_eq!(with("from", json!({ "application": { "id": "bot" }, "user": null })), Err(Skip::NotAPerson));
        assert_eq!(with("from", Value::Null), Err(Skip::NotAPerson));
        assert_eq!(with("body", json!({ "contentType": "html", "content": "<attachment id=\"1\"></attachment>" })).unwrap().text, "(attachment)");
    }

    #[test]
    fn groups_need_a_mention_unless_all_are_wanted() {
        let mut m = message("ada");
        assert_eq!(check(&m, GROUP, &me(), Groups::Mentions, false), Err(Skip::NotMentioned));
        assert_eq!(check(&m, GROUP, &me(), Groups::Off, false), Err(Skip::GroupOff));
        assert_eq!(check(&m, GROUP, &me(), Groups::All, false).unwrap().kind, ChatKind::Group);
        m["mentions"] = json!([{ "mentioned": { "user": { "id": "bob" } } }]);
        assert_eq!(check(&m, GROUP, &me(), Groups::Mentions, false), Err(Skip::NotMentioned));
        m["mentions"] = json!([{ "mentioned": { "user": { "id": "me" } } }]);
        assert!(check(&m, GROUP, &me(), Groups::Mentions, false).is_ok());
        m["mentions"] = json!([{ "mentioned": { "user": null, "conversation": { "conversationIdentityType": "chat" } } }]);
        assert_eq!(check(&m, "19:meeting_x@thread.v2", &me(), Groups::Mentions, false).unwrap().kind, ChatKind::Meeting);
    }

    #[test]
    fn people_outside_need_to_be_allowed() {
        for user in [
            json!({ "id": "x", "displayName": "X", "userIdentityType": "aadUser", "tenantId": "other" }),
            json!({ "id": "x", "displayName": "X", "userIdentityType": "federatedUser" }),
            json!({ "id": "x", "displayName": "X" }),
        ] {
            let mut m = message("x");
            m["from"]["user"] = user;
            assert_eq!(check(&m, DIRECT, &me(), Groups::All, false), Err(Skip::External));
            assert!(check(&m, DIRECT, &me(), Groups::All, true).unwrap().external);
        }
    }

    #[test]
    fn text_is_plain_and_cant_reorder_itself() {
        let html = |s: &str| plain(&json!({ "contentType": "html", "content": s }));
        assert_eq!(html("a<br>b<div>c</div><script>x</script>"), "a\nbc\nx");
        assert_eq!(html("&amp;lt;b&amp;gt; &lt;i&gt;"), "&lt;b&gt; <i>");
        assert_eq!(plain(&json!({ "contentType": "text", "content": "1 < 2\u{202e}\u{7}" })), "1 < 2");
        assert_eq!(person(" A\nB\u{202e} "), "A B");
        assert_eq!(person(""), "Someone");
    }

    #[test]
    fn missed_chats_are_unread_ones_written_since() {
        let chat = |id: &str, from: &str, at: &str, read: &str| {
            let mut last = message(from);
            last["createdDateTime"] = json!(at);
            last["from"]["user"]["displayName"] = json!(from);
            json!({ "id": id, "lastMessagePreview": last, "viewpoint": { "lastMessageReadDateTime": read } })
        };
        let chats = json!({ "value": [
            chat(DIRECT, "Ada", "2026-12-25T10:00:00Z", "2026-12-25T08:00:00Z"),
            chat(DIRECT, "Read", "2026-12-25T10:00:00Z", "2026-12-25T10:00:00Z"),
            chat(DIRECT, "Old", "2026-12-25T07:00:00Z", "2026-12-25T06:00:00Z"),
            chat(DIRECT, "me", "2026-12-25T10:00:00Z", "2026-12-25T08:00:00Z"),
            chat(GROUP, "Group", "2026-12-25T10:00:00Z", "2026-12-25T08:00:00Z"),
            { "id": DIRECT, "lastMessagePreview": null },
        ] });
        let since = crate::usage_auth::parse_rfc3339_ms("2026-12-25T09:00:00Z").unwrap();
        assert_eq!(missed(&chats, since, &me(), Groups::Mentions, false), ["Ada"]);
        assert_eq!(missed(&chats, since, &me(), Groups::All, false), ["Ada", "Group"]);
    }
}
