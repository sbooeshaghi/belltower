//! Disposable principals and opaque format fixtures. No router or private keys.
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use bt_inbox::{handle, init};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{
    sync::{Arc, Barrier},
    thread,
};
use uuid::Uuid;

#[derive(Clone, Copy)]
struct Client<'a>(&'a str, u8);
const A: Client = Client("0000-0000-0000-0001", 1);
const B: Client = Client("0000-0000-0000-0002", 2);
const C: Client = Client("0000-0000-0000-000X", 3);
const PHONE: Client = Client(A.0, 4);

impl Client<'_> {
    fn id(self) -> String {
        format!("00000000-0000-4000-8000-{:012}", self.1)
    }
    fn register(self) -> Value {
        let key = json!({"kty":"RSA","e":"AQAB","n":B64.encode([self.1;384])});
        json!({"op":"register","device":{"id":self.id(),"name":"Laptop","key":key.to_string()}})
    }
    fn execute(
        self,
        db: &mut Connection,
        mut command: Value,
    ) -> Result<(Value, std::collections::BTreeSet<String>), &'static str> {
        command["current_device"] = self.id().into();
        command["device_hash"] = format!("{:064x}", self.1).into();
        handle(db, self.0, &format!("Name {}", self.0), command)
    }
    fn run(self, db: &mut Connection, command: Value) -> Result<Value, &'static str> {
        self.execute(db, command).map(|(result, _)| result)
    }
    fn ok(self, db: &mut Connection, command: Value) -> Value {
        self.run(db, command).unwrap()
    }
    fn cursor(self, db: &mut Connection) -> i64 {
        self.ok(db, json!({"op":"changes","after":0}))["cursor"]
            .as_i64()
            .unwrap()
    }
    fn contact(self, db: &mut Connection, peer: Client) -> Value {
        let room = self.ok(db, json!({"op":"request","peer":peer.0}))["id"].take();
        peer.ok(db, json!({"op":"accept","room":room}));
        room
    }
    fn send(self, room: &Value, audience: &[Client]) -> Value {
        let recipients: Vec<_> = audience
            .iter()
            .map(|c| json!({"header":{"kid":c.id()},"encrypted_key":B64.encode([1;384])}))
            .collect();
        let envelope = json!({"protected":B64.encode(br#"{"alg":"RSA-OAEP-256","enc":"A256GCM"}"#),
                "iv":B64.encode([0;12]),"tag":B64.encode([0;16]),"ciphertext":"AQ","recipients":recipients});
        json!({"op":"send","room":room,"device":self.id(),"operation":Uuid::new_v4(),
            "envelope":envelope.to_string(),"recipients":audience.iter().map(|c|c.id()).collect::<Vec<_>>()})
    }
}

fn seeded(mut db: Connection) -> Connection {
    init(&mut db).unwrap();
    for c in [A, B, C] {
        let response = c.ok(&mut db, c.register());
        assert_eq!(response["devices"][0]["approved"], true);
        assert!(!response.to_string().contains("device_hash"));
    }
    db
}

fn history(room: &Value, after: i64) -> Value {
    json!({"op":"history","room":room,"after":after})
}

fn recover(room: &Value, target: Client, seqs: &[i64]) -> Value {
    let keys: Vec<_> = seqs
        .iter()
        .map(|seq| json!({"seq":seq,"encrypted_key":B64.encode([target.1;384])}))
        .collect();
    json!({"op":"recover","room":room,"id":target.id(),"keys":keys})
}

#[test]
fn recovery_is_specific_to_an_approved_device_room_and_message() {
    let db = &mut seeded(Connection::open_in_memory().unwrap());
    let room = A.contact(db, B);
    let other = A.contact(db, C);
    let first = B.send(&room, &[A, B]);
    B.ok(db, first.clone());
    A.ok(db, A.send(&room, &[A, B]));
    C.ok(db, C.send(&other, &[A, C]));
    let original = A.ok(db, history(&room, 0));
    let grant = recover(&room, PHONE, &[1]);
    let tablet = Client(A.0, 5);
    for target in [PHONE, tablet] {
        target.ok(db, target.register());
        assert_eq!(A.run(db, recover(&room, target, &[1])), Err("no_access"));
        assert_eq!(target.run(db, grant.clone()), Err("device_pending"));
        A.ok(db, json!({"op":"approve","id":target.id()}));
    }
    for target in [A, B, C] {
        assert_eq!(A.run(db, recover(&room, target, &[1])), Err("no_access"));
    }
    assert_eq!(PHONE.ok(db, history(&room, 0)), original);
    let before = A.cursor(db);
    let peer = B.cursor(db);
    assert_eq!(A.ok(db, grant.clone()), json!({"added":1}));
    assert_eq!(A.cursor(db), before + 1);
    assert_eq!(B.cursor(db), peer);
    assert_eq!(A.ok(db, grant.clone()), json!({"added":0}));
    let mut fresh_wrap = grant.clone();
    fresh_wrap["keys"][0]["encrypted_key"] = B64.encode([99; 384]).into();
    assert_eq!(A.ok(db, fresh_wrap), json!({"added":0}));
    assert_eq!(A.cursor(db), before + 1);
    assert_eq!(B.ok(db, first)["seq"], 1);
    let mut recovered = original.clone();
    recovered["messages"][0]["recovery_key"] = grant["keys"][0]["encrypted_key"].clone();
    assert_eq!(PHONE.ok(db, history(&room, 0)), recovered);
    for actor in [A, B, tablet] {
        assert_eq!(actor.ok(db, history(&room, 0)), original);
        assert!(
            actor.ok(db, json!({"op":"list"}))["rooms"]
                .as_array()
                .unwrap()
                .iter()
                .all(|r| r["recovery_revision"] == 0)
        );
    }
    // A new device may forward only the messages it actually received.
    let forward = recover(&room, tablet, &[1]);
    assert_eq!(
        PHONE.run(db, recover(&other, tablet, &[1])),
        Err("no_access")
    );
    assert_eq!(
        PHONE.run(db, recover(&room, tablet, &[1, 2])),
        Err("no_access")
    );
    assert_eq!(tablet.ok(db, history(&room, 0)), original);
    assert_eq!(PHONE.ok(db, forward.clone())["added"], 1);
    A.ok(db, json!({"op":"revoke","id":PHONE.id()}));
    assert_eq!(PHONE.run(db, forward.clone()), Err("device_pending"));
    assert_eq!(PHONE.run(db, history(&room, 0)), Err("device_pending"));
    assert_eq!(A.run(db, grant), Err("no_access"));
    assert_eq!(
        tablet.ok(db, history(&room, 0))["messages"][0]["recovery_key"],
        forward["keys"][0]["encrypted_key"]
    );
    B.ok(db, json!({"op":"block","room":room}));
    assert_eq!(A.run(db, forward), Err("no_access"));
    assert_eq!(tablet.run(db, history(&room, 0)), Err("no_access"));
}

#[test]
fn recovery_batches_are_bounded_and_atomic() {
    let db = &mut seeded(Connection::open_in_memory().unwrap());
    let room = A.ok(db, json!({"op":"list"}))["rooms"][0]["id"].take();
    for _ in 1..=51 {
        A.ok(db, A.send(&room, &[A]));
    }
    PHONE.ok(db, PHONE.register());
    A.ok(db, json!({"op":"approve","id":PHONE.id()}));
    A.ok(db, A.send(&room, &[A, PHONE]));
    let before = A.cursor(db);
    let batch: Vec<_> = (1..=51).collect();
    for seqs in [&[][..], &[0], &[-1], &[1, 1], &batch] {
        assert_eq!(A.run(db, recover(&room, PHONE, seqs)), Err("invalid"));
    }
    for invalid in [
        B64.encode([0; 383]),
        B64.encode([0; 385]),
        "+".repeat(512),
        "=".repeat(512),
    ] {
        let mut bad = recover(&room, PHONE, &[1, 2]);
        bad["keys"][1]["encrypted_key"] = invalid.into();
        assert_eq!(A.run(db, bad), Err("invalid"));
    }
    assert_eq!(A.run(db, recover(&room, PHONE, &[1, 53])), Err("no_access"));
    assert_eq!(A.ok(db, recover(&room, PHONE, &[52]))["added"], 0);
    assert_eq!(A.cursor(db), before);
    assert_eq!(A.ok(db, recover(&room, PHONE, &batch[..50]))["added"], 50);
    assert_eq!(A.ok(db, recover(&room, PHONE, &[50, 51]))["added"], 1);
    assert_eq!(A.cursor(db), before + 2);
    let page = PHONE.ok(db, history(&room, 50));
    assert!(page["messages"][0]["recovery_key"].is_string());
    assert!(page["messages"][1].get("recovery_key").is_none());
}

#[test]
fn requests_do_not_disclose_accounts_or_authorize_reads() {
    let db = &mut seeded(Connection::open_in_memory().unwrap());
    let original = C.cursor(db);
    let request = json!({"op":"request","peer":B.0});
    let room = A.ok(db, request.clone())["id"].take();
    assert_eq!(B.ok(db, json!({"op":"request","peer":A.0}))["id"], room);
    let list = A.ok(db, json!({"op":"list"}));
    assert!(!list.to_string().contains(&format!("Name {}", B.0)));
    let saved = &list["rooms"][0];
    assert_eq!(saved["people"].as_array().unwrap().len(), 1);
    assert_eq!(A.ok(db, A.send(&saved["id"], &[A]))["seq"], 1);
    assert_eq!(B.run(db, history(&saved["id"], 0)), Err("no_access"));
    assert_eq!(
        A.run(db, json!({"op":"accept","room":room})),
        Err("no_access")
    );
    for actor in [A, B, C] {
        assert_eq!(actor.run(db, history(&room, 0)), Err("no_access"));
        assert_eq!(
            actor.run(db, json!({"op":"recipients","room":room})),
            Err("no_access")
        );
    }
    B.ok(db, json!({"op":"decline","room":room}));
    assert_eq!(
        B.run(db, json!({"op":"accept","room":room})),
        Err("no_access")
    );
    assert_ne!(A.contact(db, B), room);
    assert_eq!(original, C.cursor(db));
    for i in 10..28 {
        A.ok(
            db,
            json!({"op":"request","peer":format!("0000-0000-0000-{i:04}")}),
        );
    }
    assert_eq!(
        A.run(db, json!({"op":"request","peer":"0000-0000-0000-0088"})),
        Err("rate_limit")
    );
    A.ok(db, request);
}

#[test]
fn only_approved_devices_can_change_the_directory_or_post() {
    let db = &mut seeded(Connection::open_in_memory().unwrap());
    let room = A.contact(db, B);
    let stale = B.send(&room, &[A, B]);
    let mut private = PHONE.register();
    let mut key: Value = serde_json::from_str(private["device"]["key"].as_str().unwrap()).unwrap();
    key["d"] = "never store".into();
    private["device"]["key"] = key.to_string().into();
    assert_eq!(PHONE.run(db, private), Err("invalid"));
    let before = B.cursor(db);
    let devices = PHONE.ok(db, PHONE.register());
    assert_eq!(devices["devices"][1]["approved"], false);
    assert_eq!(B.cursor(db), before);
    let approve = json!({"op":"approve","id":PHONE.id()});
    assert_eq!(PHONE.run(db, approve.clone()), Err("device_pending"));
    assert_eq!(PHONE.run(db, history(&room, 0)), Err("device_pending"));
    assert_eq!(B.run(db, approve.clone()), Err("no_access"));
    let mut forged = approve.clone();
    forged["current_device"] = A.id().into();
    forged["device_hash"] = "a".repeat(64).into();
    assert_eq!(handle(db, A.0, "", forged), Err("device_pending"));
    let revoke = json!({"op":"revoke","id":A.id()});
    assert_eq!(A.run(db, revoke.clone()), Err("conflict"));
    A.ok(db, approve);
    assert!(B.cursor(db) > before);
    assert_eq!(B.run(db, stale), Err("devices_changed"));
    let send = PHONE.send(&room, &[A, PHONE, B]);
    assert_eq!(PHONE.ok(db, send.clone())["seq"], 1);
    PHONE.ok(db, revoke);
    assert_eq!(A.run(db, A.register()), Err("conflict"));
    assert_eq!(A.run(db, history(&room, 0)), Err("device_pending"));
    assert_eq!(PHONE.ok(db, send)["seq"], 1);
    assert_eq!(
        PHONE.ok(db, json!({"op":"recipients","room":room}))["devices"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn pending_poll_distinguishes_own_revocation_from_unknown_proof() {
    let db = &mut seeded(Connection::open_in_memory().unwrap());
    let poll = json!({"op":"changes","after":0});
    PHONE.ok(db, PHONE.register());
    assert_eq!(PHONE.ok(db, poll.clone()), json!({"cursor":0}));
    A.ok(db, json!({"op":"revoke","id":PHONE.id()}));
    assert_eq!(
        PHONE.ok(db, poll.clone()),
        json!({"cursor":0,"revoked":true})
    );
    let other = Client(B.0, PHONE.1);
    assert_eq!(other.ok(db, poll.clone()), json!({"cursor":0}));
    let forged =
        json!({"op":"changes","after":0,"current_device":PHONE.id(),"device_hash":"0".repeat(64)});
    assert_eq!(
        handle(db, A.0, "", forged),
        Ok((json!({"cursor":0}), Default::default()))
    );
}

#[test]
fn group_retry_survives_restart_without_spending_more_quota_or_restoring_membership() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("journal.db");
    let mut db = seeded(Connection::open(&file).unwrap());
    A.contact(&mut db, B);
    A.contact(&mut db, C);
    B.contact(&mut db, C);
    let operation = Uuid::new_v4();
    let group = json!({"op":"group","peers":[B.0,C.0],"operation":operation});
    assert_eq!(
        A.run(&mut db, json!({"op":"group","peers":[B.0,C.0]})),
        Err("invalid")
    );
    let created = A.ok(&mut db, group.clone());
    let before = [A, B, C].map(|user| user.cursor(&mut db));
    drop(db);

    let db = &mut Connection::open(&file).unwrap();
    init(db).unwrap();
    let retry = json!({"op":"group","peers":[C.0,B.0],"operation":operation});
    for _ in 0..21 {
        assert_eq!(A.ok(db, retry.clone()), created);
    }
    let changed = json!({"op":"group","peers":[B.0,"0000-0000-0000-0008"],"operation":operation});
    assert_eq!(A.run(db, changed), Err("conflict"));
    assert_eq!([A, B, C].map(|user| user.cursor(db)), before);
    let another = json!({"op":"group","peers":[A.0,C.0],"operation":operation});
    assert_ne!(B.ok(db, another), created);
    A.ok(db, json!({"op":"leave","room":created["id"]}));
    assert_eq!(A.run(db, group), Err("no_access"));
}

#[test]
fn blocker_leaves_every_shared_group_without_erasing_others_history() {
    let db = &mut seeded(Connection::open_in_memory().unwrap());
    let ab = A.contact(db, B);
    A.contact(db, C);
    let group = json!({"op":"group","peers":[B.0,C.0],"operation":Uuid::new_v4()});
    assert_eq!(A.run(db, group.clone()), Err("no_access"));
    let bc = B.contact(db, C);
    let room = A.ok(db, group.clone())["id"].take();
    let send = C.send(&room, &[A, B, C]);
    C.ok(db, send.clone());
    let fresh = A.ok(
        db,
        json!({"op":"group","peers":[B.0,C.0],"operation":Uuid::new_v4()}),
    )["id"]
        .take();
    assert_ne!(fresh, room);
    assert_eq!(B.ok(db, history(&fresh, 0))["messages"], json!([]));
    let mut marked = A.send(&fresh, &[A, B, C]);
    marked["presence"] = true.into();
    A.ok(db, marked);
    assert_eq!(
        B.ok(db, json!({"op":"list"}))["rooms"][0]["presence"],
        json!([1])
    );
    let before = [A, B, C].map(|who| who.cursor(db));
    C.ok(db, json!({"op":"block","room":bc}));
    for (actor, cursor) in [A, B, C].into_iter().zip(before) {
        assert!(actor.cursor(db) > cursor);
    }
    assert_eq!(A.run(db, group), Err("no_access"));
    assert_eq!(C.run(db, send.clone()), Err("no_access"));
    assert_eq!(
        C.run(
            db,
            json!({"op":"receipt","room":room,"operation":send["operation"]})
        ),
        Err("no_access")
    );
    assert_eq!(C.run(db, history(&room, 0)), Err("no_access"));
    assert_eq!(B.run(db, history(&bc, 0)), Err("no_access"));
    assert_eq!(
        C.run(db, json!({"op":"recipients","room":fresh})),
        Err("no_access")
    );
    let list = A.ok(db, json!({"op":"list"}));
    let groups: Vec<_> = list["rooms"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["group"] == true)
        .collect();
    assert_eq!(groups.len(), 2);
    assert!(groups.iter().all(|g| g["presence"] == json!([])));
    assert!(
        groups
            .iter()
            .all(|g| g["people"].as_array().unwrap().len() == 2)
    );
    assert_eq!(B.ok(db, history(&room, 0))["messages"][0]["author"], C.0);
    assert_eq!(A.run(db, A.send(&room, &[A, B, C])), Err("devices_changed"));
    assert_eq!(A.ok(db, A.send(&room, &[A, B]))["seq"], 2);
    assert_eq!(A.ok(db, A.send(&ab, &[A, B]))["seq"], 1);
    assert_eq!(A.ok(db, json!({"op":"list"}))["rooms"][0]["id"], ab);
    A.ok(db, history(&room, 0));
    assert_eq!(A.ok(db, json!({"op":"list"}))["rooms"][0]["id"], ab);
}

#[test]
fn lost_acknowledgement_survives_restart_but_not_membership_loss() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("journal.db");
    let mut db = seeded(Connection::open(&file).unwrap());
    let room = A.contact(&mut db, B);
    let other = A.contact(&mut db, C);
    let send = A.send(&room, &[A, B]);
    let receipt = json!({"op":"receipt","room":room,"operation":send["operation"]});
    let before = B.cursor(&mut db);
    assert_eq!(A.ok(&mut db, receipt.clone())["seq"], Value::Null);
    A.ok(&mut db, send.clone());
    drop(db);

    let db = &mut Connection::open(&file).unwrap();
    init(db).unwrap();
    let after = B.cursor(db);
    assert!(after > before);
    assert_eq!(A.ok(db, receipt.clone())["seq"], 1);
    assert_eq!(B.ok(db, receipt.clone())["seq"], Value::Null);
    assert_eq!(A.ok(db, send.clone())["seq"], 1);
    let mut changed = send.clone();
    changed["envelope"] = changed["envelope"]
        .as_str()
        .unwrap()
        .replace("\"AQ\"", "\"Ag\"")
        .into();
    assert_eq!(A.run(db, changed), Err("conflict"));
    let mut retarget = send.clone();
    retarget["room"] = other;
    assert_eq!(A.run(db, retarget), Err("conflict"));
    assert_eq!(B.cursor(db), after);
    let messages = B.ok(db, history(&room, 0))["messages"].take();
    assert_eq!(messages.as_array().unwrap().len(), 1);
    assert_eq!(messages[0]["author"], A.0);
    assert_eq!(messages[0]["envelope"], send["envelope"]);
    assert!(messages[0]["created"].as_i64().unwrap() > 1_000_000_000_000);

    // Simulate administrative removal without changing the room state.
    db.execute(
        "DELETE FROM members WHERE room=? AND subject=?",
        (room.as_str().unwrap(), A.0),
    )
    .unwrap();
    for command in [
        receipt,
        send,
        A.send(&room, &[A, B]),
        history(&room, 0),
        json!({"op":"recipients","room":room}),
    ] {
        assert_eq!(A.run(db, command), Err("no_access"));
    }
}

#[test]
fn concurrent_retry_and_catch_up_are_gap_free() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("journal.db");
    let db = &mut seeded(Connection::open(&file).unwrap());
    let room = A.contact(db, B);
    let a: Vec<_> = (0..32).map(|_| A.send(&room, &[A, B])).collect();
    let b: Vec<_> = (0..32).map(|_| B.send(&room, &[A, B])).collect();
    let gate = Arc::new(Barrier::new(3));
    let workers = [(A, a.clone()), (A, a), (B, b)].map(|(actor, batch)| {
        let gate = gate.clone();
        let path = file.clone();
        thread::spawn(move || {
            let mut db = Connection::open(path).unwrap();
            init(&mut db).unwrap();
            gate.wait();
            batch
                .into_iter()
                .map(|send| actor.ok(&mut db, send)["seq"].take())
                .collect::<Vec<_>>()
        })
    });
    let [first, retry, _] = workers.map(|worker| worker.join().unwrap());
    assert_eq!(first, retry);
    let mut all = Vec::new();
    for after in [0, 50] {
        let page = A.ok(db, history(&room, after));
        assert_eq!(page, B.ok(db, history(&room, after)));
        assert_eq!(page["more"], after == 0);
        all.extend(
            page["messages"]
                .as_array()
                .unwrap()
                .iter()
                .map(|msg| msg["seq"].as_i64().unwrap()),
        );
    }
    assert_eq!(all, (1..=64).collect::<Vec<_>>());
    assert_eq!(
        A.ok(db, history(&room, 64)),
        json!({"messages":[],"more":false})
    );
    assert_eq!(A.run(db, history(&room, -1)), Err("invalid"));
}

#[test]
fn malformed_or_stale_envelopes_do_not_advance_the_journal() {
    let db = &mut seeded(Connection::open_in_memory().unwrap());
    let room = A.contact(db, B);
    let before = B.cursor(db);
    let mut fake = A.send(&room, &[A, C]);
    fake["recipients"] = json!([A.id(), B.id()]);
    assert_eq!(A.run(db, fake), Err("invalid"));
    assert_eq!(A.run(db, A.send(&room, &[A, B, B])), Err("invalid"));
    assert_eq!(A.run(db, A.send(&room, &[A, B, C])), Err("devices_changed"));
    let mut bad = A.send(&room, &[A, B]);
    for envelope in [
        "unencrypted".to_owned(),
        "{\"text\":\"hello\"}".to_owned(),
        "A".repeat(256 * 1024 + 1),
    ] {
        bad["envelope"] = envelope.into();
        assert_eq!(A.run(db, bad.clone()), Err("invalid"));
    }
    assert_eq!(B.cursor(db), before);
    let mut big = A.send(&room, &[A, B]);
    big["envelope"] = big["envelope"]
        .as_str()
        .unwrap()
        .replace("\"AQ\"", &format!("\"{}\"", B64.encode(vec![0; 180_000])))
        .into();
    // A full database must not publish a receipt, marker, or cursor advance.
    let pages: i64 = db.query_row("PRAGMA page_count", [], |r| r.get(0)).unwrap();
    db.pragma_update(None, "max_page_count", pages).unwrap();
    big["presence"] = true.into();
    assert_eq!(A.run(db, big.clone()), Err("unavailable"));
    assert_eq!(B.cursor(db), before);
    assert_eq!(
        A.ok(
            db,
            json!({"op":"receipt","room":room,"operation":big["operation"]})
        )["seq"],
        Value::Null
    );
    db.pragma_update(None, "max_page_count", pages + 4096)
        .unwrap();
    for seq in 1..=5 {
        assert_eq!(A.ok(db, big.clone())["seq"], seq);
        big["operation"] = Uuid::new_v4().to_string().into();
    }
    let first = B.ok(db, history(&room, 0));
    assert_eq!(first["more"], true);
    assert_eq!(first["messages"].as_array().unwrap().len(), 4);
    assert_eq!(B.ok(db, history(&room, 4))["messages"][0]["seq"], 5);
}

#[test]
fn withdraw_only_cancels_your_own_pending_request_and_wakes_both_people() {
    let db = &mut seeded(Connection::open_in_memory().unwrap());
    let request = json!({"op":"request","peer":B.0});
    let (created, changed) = A.execute(db, request.clone()).unwrap();
    let both = [A.0.to_owned(), B.0.to_owned()].into();
    assert_eq!(changed, both);
    assert!(A.execute(db, request).unwrap().1.is_empty());
    let withdraw = json!({"op":"withdraw","room":created["id"]});
    for user in [B, C] {
        assert_eq!(user.run(db, withdraw.clone()), Err("no_access"));
    }
    assert_eq!(A.execute(db, withdraw).unwrap().1, both);
    assert_eq!(
        B.run(db, json!({"op":"accept","room":created["id"]})),
        Err("no_access")
    );
    let room = A.contact(db, B);
    assert_ne!(room, created["id"]);
    let cursor = A.cursor(db);
    for op in ["withdraw", "leave"] {
        assert_eq!(A.run(db, json!({"op":op,"room":room})), Err("no_access"));
    }
    assert_eq!(A.cursor(db), cursor);
    let block = json!({"op":"block","room":room});
    assert_eq!(B.execute(db, block.clone()).unwrap().1, both);
    assert!(B.execute(db, block).unwrap().1.is_empty());
    assert_eq!(
        A.run(db, json!({"op":"request","peer":B.0})),
        Err("no_access")
    );
}

#[test]
fn pending_requests_are_bounded_separately_in_each_direction() {
    let db = &mut seeded(Connection::open_in_memory().unwrap());
    // Fill the inbox and outbox across several request-rate windows.
    let mut outgoing = Value::Null;
    for i in 0..64 {
        if i % 20 == 0 {
            db.execute("UPDATE limits SET until=0", []).unwrap();
        }
        outgoing = A.ok(
            db,
            json!({"op":"request","peer":format!("0000-0000-0001-{i:04}")}),
        );
        let person = format!("0000-0000-0002-{i:04}");
        let sender = Client(&person, i + 10);
        sender.ok(db, sender.register());
        sender.ok(db, json!({"op":"request","peer":A.0}));
    }
    let outbound = json!({"op":"request","peer":B.0});
    let inbound = json!({"op":"request","peer":A.0});
    assert_eq!(A.run(db, outbound.clone()), Err("rate_limit"));
    assert_eq!(C.run(db, inbound.clone()), Err("rate_limit"));
    A.ok(db, json!({"op":"withdraw","room":outgoing["id"]}));
    A.ok(db, outbound);
    assert_eq!(C.run(db, inbound), Err("rate_limit"));
}

#[test]
fn active_capacity_is_checked_for_all_members_at_acceptance_and_reclaimed_by_block() {
    let db = &mut seeded(Connection::open_in_memory().unwrap());
    let ab = A.contact(db, B);
    A.contact(db, C);
    B.contact(db, C);
    A.ok(db, json!({"op":"list"})); // Saved has a separate slot.
    // Fill A's remaining slots with groups where all other members have left.
    db.execute(
        "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<509)
                INSERT INTO rooms(id,state,creator) SELECT 'group-' || i,'ready',? FROM n",
        [A.0],
    )
    .unwrap();
    db.execute(
        "INSERT INTO members(room,subject) SELECT id,creator FROM rooms WHERE contact IS NULL",
        [],
    )
    .unwrap();
    let group = json!({"op":"group","operation":Uuid::new_v4(),"peers":[A.0,C.0]});
    assert_eq!(B.run(db, group), Err("rate_limit"));
    let d = Client("0000-0000-0000-0008", 8);
    d.ok(db, d.register());
    let pending = A.ok(db, json!({"op":"request","peer":d.0}));
    let accept = json!({"op":"accept","room":pending["id"]});
    let before = d.cursor(db);
    assert_eq!(d.run(db, accept.clone()), Err("rate_limit"));
    assert_eq!(d.cursor(db), before);
    A.ok(db, json!({"op":"block","room":ab}));
    d.ok(db, accept);
    let catalog = A.ok(db, json!({"op":"list"}));
    assert_eq!(catalog["rooms"].as_array().unwrap().len(), 512);
    assert!(
        !catalog["rooms"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["id"] == ab)
    );
    assert_eq!(
        A.run(db, json!({"op":"request","peer":B.0})),
        Err("no_access")
    );
}

#[test]
fn presence_tracks_each_current_device_beyond_the_history_window() {
    let db = &mut seeded(Connection::open_in_memory().unwrap());
    A.contact(db, B);
    A.contact(db, C);
    B.contact(db, C);
    PHONE.ok(db, PHONE.register());
    A.ok(db, json!({"op":"approve","id":PHONE.id()}));
    let group = json!({"op":"group","operation":Uuid::new_v4(),"peers":[B.0,C.0]});
    let room = A.ok(db, group.clone())["id"].take();
    let send = |user: Client| {
        let mut send = user.send(&room, &[A, PHONE, B, C]);
        send["presence"] = true.into();
        send
    };
    let first = send(A);
    A.ok(db, first.clone());
    PHONE.ok(db, send(PHONE));
    B.ok(db, send(B));
    A.ok(db, send(A));
    for _ in 0..52 {
        C.ok(db, C.send(&room, &[A, PHONE, B, C]));
    }
    let presence =
        |db: &mut Connection| C.ok(db, json!({"op":"list"}))["rooms"][0]["presence"].take();
    assert_eq!(presence(db), json!([2, 3, 4]));
    let (retry, changed) = A.execute(db, first.clone()).unwrap();
    assert_eq!(retry, json!({"seq":1}));
    assert!(changed.is_empty());
    let mut altered = first.clone();
    altered["presence"] = false.into();
    assert_eq!(A.run(db, altered.clone()), Err("conflict"));
    altered["presence"] = "yes".into();
    assert_eq!(A.run(db, altered), Err("invalid"));
    let mut lookup = json!({"op":"history","room":room,"after":1,"limit":1});
    let page = C.ok(db, lookup.clone());
    assert_eq!(page["messages"].as_array().unwrap().len(), 1);
    assert_eq!(page["messages"][0]["device"], PHONE.id());
    assert_eq!(page["more"], true);
    for n in [-1, 0, 51] {
        lookup["limit"] = n.into();
        assert_eq!(C.run(db, lookup.clone()), Err("invalid"));
    }
    A.ok(db, json!({"op":"revoke","id":PHONE.id()}));
    assert_eq!(presence(db), json!([3, 4]));
    let stale = A.send(&room, &[A, B, C]);
    let (_, changed) = B.execute(db, json!({"op":"leave","room":room})).unwrap();
    assert_eq!(
        changed,
        [A.0.to_owned(), B.0.to_owned(), C.0.to_owned()].into()
    );
    assert_eq!(presence(db), json!([]));
    assert_eq!(A.ok(db, first), json!({"seq":1}));
    assert_eq!(presence(db), json!([]));
    assert_eq!(A.run(db, stale), Err("devices_changed"));
    assert_eq!(A.run(db, group), Err("no_access"));
    assert_eq!(B.run(db, history(&room, 0)), Err("no_access"));
    assert_eq!(A.ok(db, history(&room, 2))["messages"][0]["author"], B.0);
}
