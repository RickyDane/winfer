use super::*;
use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;

const P: &str = "secrets";

#[derive(Default)]
struct Store(RefCell<BTreeMap<String, String>>);

impl Values for Store {
    fn get(&self, key: &str) -> Result<String, String> {
        self.0.borrow().get(key).cloned().ok_or("no value".into())
    }
    fn set(&self, key: &str, value: &str) -> Result<(), String> {
        self.0.borrow_mut().insert(key.into(), value.into());
        Ok(())
    }
    fn delete(&self, key: &str) -> Result<(), String> {
        self.0.borrow_mut().remove(key);
        Ok(())
    }
}

struct Machine {
    id: &'static str,
    now: Cell<u64>,
    partners: RefCell<Vec<Partner>>,
    index: RefCell<Index>,
    values: Store,
    out: RefCell<Vec<(String, Value)>>,
}

impl Host for Machine {
    fn me(&self) -> String {
        self.id.into()
    }
    fn now(&self) -> u64 {
        self.now.set(self.now.get() + 1);
        self.now.get()
    }
    fn partners(&self) -> Vec<Partner> {
        self.partners.borrow().clone()
    }
    fn open<R>(&self, _: &str, f: impl FnOnce(&mut Index, &dyn Values) -> R) -> Result<R, String> {
        Ok(f(&mut self.index.borrow_mut(), &self.values))
    }
    fn send(&self, peer: &str, msg: Value) {
        self.out.borrow_mut().push((peer.into(), msg));
    }
    fn changed(&self) {}
}

type Node = Engine<Machine>;

/// A machine paired with `with`, syncing with all of them.
fn node(id: &'static str, with: &[&str]) -> Node {
    let partners = with.iter().map(|p| Partner { id: p.to_string(), name: p.to_uppercase(), vaults: vec![P.into()] }).collect();
    Engine::new(Machine { id, now: Cell::new(1000), partners: RefCell::new(partners), index: Default::default(), values: Default::default(), out: Default::default() })
}

impl Node {
    /// The user saves a secret, as `vault::set` does.
    fn save(&self, key: &str, value: &str, note: &str) {
        let updated_at = self.host.now();
        self.host.values.set(key, value).unwrap();
        let meta = json!({"description": note}).as_object().unwrap().clone();
        self.host.index.borrow_mut().secrets.insert(key.into(), SecretInfo { key: key.into(), meta, updated_at });
    }
    fn remove(&self, key: &str) {
        let mut index = self.host.index.borrow_mut();
        index.secrets.remove(key);
        if index.sync.contains_key(key) {
            index.deleted.insert(key.into());
        }
        self.host.values.delete(key).unwrap();
    }
    fn value(&self, key: &str) -> Option<String> {
        self.host.index.borrow().secrets.get(key)?;
        self.host.values.get(key).ok()
    }
    fn switch(&mut self, peer: &str, on: bool) {
        for p in self.host.partners.borrow_mut().iter_mut().filter(|p| p.id == peer) {
            p.vaults = if on { vec![P.into()] } else { Vec::new() };
        }
        self.refresh();
    }
    fn clashes(&self) -> usize {
        self.conflicts(P).as_array().unwrap().len()
    }
}

/// Carries messages between the nodes until nobody says anything more; returns them.
fn settle(nodes: &mut [&mut Node]) -> Vec<Value> {
    let mut seen = Vec::new();
    loop {
        let mut mail = Vec::new();
        for n in nodes.iter() {
            mail.extend(n.host.out.borrow_mut().drain(..).map(|(to, msg)| (n.host.id, to, msg)));
        }
        if mail.is_empty() {
            return seen;
        }
        for (from, to, msg) in mail {
            if let Some(n) = nodes.iter_mut().find(|n| n.host.id == to) {
                n.message(from, &msg);
            }
            seen.push(msg);
            assert!(seen.len() < 200, "the machines never stop talking");
        }
    }
}

fn link(a: &mut Node, b: &mut Node) {
    a.up(b.host.id);
    b.up(a.host.id);
}

fn unlink(a: &mut Node, b: &mut Node) {
    a.down(b.host.id);
    b.down(a.host.id);
}

fn pair() -> (Node, Node) {
    (node("a", &["b"]), node("b", &["a"]))
}

#[test]
fn both_get_everything_and_later_changes() {
    let (mut a, mut b) = pair();
    a.save("ONE", "1111", "from a");
    b.save("TWO", "2222", "from b");
    link(&mut a, &mut b);
    settle(&mut [&mut a, &mut b]);
    for n in [&a, &b] {
        assert_eq!((n.value("ONE").as_deref(), n.value("TWO").as_deref()), (Some("1111"), Some("2222")));
        assert_eq!(n.host.index.borrow().secrets["ONE"].meta["description"], "from a");
    }

    b.save("ONE", "changed", "by b");
    b.refresh();
    settle(&mut [&mut a, &mut b]);
    assert_eq!(a.value("ONE").as_deref(), Some("changed"));

    a.remove("TWO");
    a.refresh();
    settle(&mut [&mut a, &mut b]);
    assert_eq!((b.value("TWO"), b.host.values.get("TWO").is_err()), (None, true));

    // The name can be used again.
    b.save("TWO", "again", "");
    b.refresh();
    settle(&mut [&mut a, &mut b]);
    assert_eq!(a.value("TWO").as_deref(), Some("again"));
    a.refresh();
    assert!(settle(&mut [&mut a, &mut b]).is_empty(), "nothing left to say");
}

#[test]
fn nothing_leaves_until_both_switched_it_on() {
    let (mut a, mut b) = pair();
    a.switch("b", false);
    a.save("ONE", "1111", "");
    b.save("TWO", "2222", "");
    link(&mut a, &mut b);
    let said = settle(&mut [&mut a, &mut b]);
    assert!(said.iter().all(|m| m["t"] == "vault.hello"), "{said:?}");
    assert_eq!(a.machines(P)[0], json!({"id": "b", "name": "B", "online": true, "on": false, "theirs": true}));
    assert_eq!(b.machines(P)[0]["theirs"], false);

    // Nor is anything taken from one that sends it anyway.
    let item = json!({"key": "EVIL", "versions": {"b": 1}, "value": "x"});
    a.message("b", &json!({"t": "vault.put", "plugin": P, "items": [item]}));
    assert_eq!(a.value("EVIL"), None);

    a.switch("b", true);
    settle(&mut [&mut a, &mut b]);
    assert_eq!((a.value("TWO").as_deref(), b.value("ONE").as_deref()), (Some("2222"), Some("1111")));

    // Off again: what's there stays, nothing new goes over.
    b.switch("a", false);
    settle(&mut [&mut a, &mut b]);
    a.save("ONE", "newer", "");
    a.refresh();
    assert!(settle(&mut [&mut a, &mut b]).is_empty());
    assert_eq!(b.value("ONE").as_deref(), Some("1111"));
}

#[test]
fn a_link_that_changes_on_one_side_first_goes_on() {
    let (mut a, mut b) = pair();
    // a's hello is there before b knows of the link.
    a.up("b");
    settle(&mut [&mut a, &mut b]);
    b.up("a");
    settle(&mut [&mut a, &mut b]);
    a.save("ONE", "1111", "");
    a.refresh();
    a.host.out.borrow_mut().clear(); // Lost with the old transport.
    b.up("a");
    settle(&mut [&mut a, &mut b]);
    assert_eq!(b.value("ONE").as_deref(), Some("1111"));
    b.save("TWO", "2222", "");
    b.refresh();
    settle(&mut [&mut a, &mut b]);
    assert_eq!(a.value("TWO").as_deref(), Some("2222"));
}

#[test]
fn unknown_machines_are_ignored() {
    let mut a = node("a", &["b"]);
    a.save("ONE", "1111", "");
    a.message("stranger", &json!({"t": "vault.hello", "on": [P]}));
    a.message("stranger", &json!({"t": "vault.have", "plugin": P, "have": {}}));
    assert!(a.host.out.borrow().is_empty());
}

#[test]
fn different_values_wait_for_the_user() {
    for theirs in [false, true] {
        let (mut a, mut b) = pair();
        a.save("KEY", "from-a", "");
        b.save("KEY", "from-b", "");
        link(&mut a, &mut b);
        settle(&mut [&mut a, &mut b]);
        assert_eq!((a.value("KEY").as_deref(), b.value("KEY").as_deref()), (Some("from-a"), Some("from-b")), "neither is lost");
        assert_eq!((a.clashes(), b.clashes()), (1, 1));
        assert_eq!(a.conflicts(P)[0]["sameValue"], false);

        a.resolve(P, "KEY", "b", theirs).unwrap();
        settle(&mut [&mut a, &mut b]);
        let want = if theirs { "from-b" } else { "from-a" };
        assert_eq!((a.value("KEY").as_deref(), b.value("KEY").as_deref()), (Some(want), Some(want)));
        assert_eq!((a.clashes(), b.clashes()), (0, 0));
        assert!(a.resolve(P, "KEY", "b", theirs).is_err(), "settled");
    }
}

#[test]
fn the_same_secret_on_both_is_no_conflict() {
    let (mut a, mut b) = pair();
    for n in [&a, &b] {
        n.save("KEY", "same", "note");
    }
    b.save("DETAILS", "same", "one");
    a.save("DETAILS", "same", "other");
    link(&mut a, &mut b);
    settle(&mut [&mut a, &mut b]);
    assert_eq!(a.clashes(), 1);
    assert_eq!((&a.conflicts(P)[0]["key"], &a.conflicts(P)[0]["sameValue"]), (&json!("DETAILS"), &json!(true)));
    a.save("KEY", "next", "note");
    a.refresh();
    settle(&mut [&mut a, &mut b]);
    assert_eq!(b.value("KEY").as_deref(), Some("next"));
}

#[test]
fn a_conflict_ends_when_the_secret_is_changed_to_the_same_or_deleted() {
    let (mut a, mut b) = pair();
    for key in ["TYPED", "DROPPED"] {
        a.save(key, "from-a", "");
        b.save(key, "from-b", "");
    }
    link(&mut a, &mut b);
    settle(&mut [&mut a, &mut b]);
    assert_eq!((a.clashes(), b.clashes()), (2, 2));
    a.save("TYPED", "from-b", "");
    a.remove("DROPPED");
    a.refresh();
    settle(&mut [&mut a, &mut b]);
    assert_eq!((a.clashes(), b.clashes()), (0, 0));
    for n in [&a, &b] {
        assert_eq!((n.value("TYPED").as_deref(), n.value("DROPPED").as_deref()), (Some("from-b"), Some("from-b")));
    }
}

#[test]
fn a_change_made_apart_survives_a_deletion() {
    let (mut a, mut b) = pair();
    a.save("KEY", "old", "");
    link(&mut a, &mut b);
    settle(&mut [&mut a, &mut b]);
    unlink(&mut a, &mut b);
    a.remove("KEY");
    b.save("KEY", "new", "");
    link(&mut a, &mut b);
    settle(&mut [&mut a, &mut b]);
    assert_eq!((a.value("KEY").as_deref(), b.value("KEY").as_deref()), (Some("new"), Some("new")));
}

#[test]
fn a_deletion_made_apart_arrives_later() {
    let (mut a, mut b) = pair();
    a.save("KEY", "old", "");
    link(&mut a, &mut b);
    settle(&mut [&mut a, &mut b]);
    unlink(&mut a, &mut b);
    a.remove("KEY");
    link(&mut a, &mut b);
    settle(&mut [&mut a, &mut b]);
    assert_eq!((a.value("KEY"), b.value("KEY")), (None, None));
}

#[test]
fn a_lost_list_comes_back_instead_of_deleting_everywhere() {
    let (mut a, mut b) = pair();
    a.save("KEY", "kept", "");
    link(&mut a, &mut b);
    settle(&mut [&mut a, &mut b]);
    unlink(&mut a, &mut b);
    a.host.index.borrow_mut().secrets.clear();
    link(&mut a, &mut b);
    settle(&mut [&mut a, &mut b]);
    assert_eq!((a.value("KEY").as_deref(), b.value("KEY").as_deref()), (Some("kept"), Some("kept")));
}

#[test]
fn changes_pass_through_a_machine_in_the_middle() {
    let (mut a, mut b, mut c) = (node("a", &["b"]), node("b", &["a", "c"]), node("c", &["b"]));
    link(&mut a, &mut b);
    link(&mut b, &mut c);
    settle(&mut [&mut a, &mut b, &mut c]);
    a.save("KEY", "far", "");
    a.refresh();
    settle(&mut [&mut a, &mut b, &mut c]);
    assert_eq!(c.value("KEY").as_deref(), Some("far"));
    c.remove("KEY");
    c.refresh();
    settle(&mut [&mut a, &mut b, &mut c]);
    assert_eq!(a.value("KEY"), None);
}

#[test]
fn broken_secrets_are_refused_and_values_never_printed() {
    let (mut index, values) = (Index::default(), Store::default());
    let item = |key: &str, versions: &[(&str, u64)], value: Option<&str>| Item {
        key: key.into(),
        versions: versions.iter().map(|(k, n)| (k.to_string(), *n)).collect(),
        gone: false,
        updated_at: 1,
        meta: Map::new(),
        value: value.map(str::to_string),
    };
    assert!(merge(&mut index, &values, &item("not a key", &[("b", 1)], Some("x"))).is_err());
    assert!(merge(&mut index, &values, &item("KEY", &[], Some("x"))).is_err());
    assert!(merge(&mut index, &values, &item("KEY", &[("b", 1)], None)).is_err());
    assert_eq!(index, Index::default());
    assert!(!format!("{:?}", item("KEY", &[("b", 1)], Some("hunter2"))).contains("hunter2"));
    assert_eq!(index.deleted, BTreeSet::new());
}
