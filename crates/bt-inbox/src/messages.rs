use super::*;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    protected: String,
    iv: String,
    ciphertext: String,
    tag: String,
    recipients: Vec<Recipient>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Recipient {
    header: Header,
    encrypted_key: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Header {
    kid: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RecoveryKey<'a> {
    seq: i64,
    encrypted_key: &'a str,
}

fn decode(text: &str) -> Result<Vec<u8>> {
    URL_SAFE_NO_PAD.decode(text).map_err(|_| INVALID)
}

fn check_wrapped_key(text: &str) -> Result<()> {
    if decode(text)?.len() != 384 {
        return Err(INVALID);
    }
    Ok(())
}

// The client authenticates and decrypts. Here only validate the wire format
// and compare the key IDs with both the request and the live directory.
fn inspect(envelope: &str, recipients: &Value) -> Result<Vec<String>> {
    if envelope.len() > 256 * 1024 {
        return Err(INVALID);
    }
    let body: Envelope = serde_json::from_str(envelope).map_err(|_| INVALID)?;
    let protected: Value =
        serde_json::from_slice(&decode(&body.protected)?).map_err(|_| INVALID)?;
    if protected != json!({"alg":"RSA-OAEP-256","enc":"A256GCM"})
        || decode(&body.iv)?.len() != 12
        || decode(&body.tag)?.len() != 16
        || decode(&body.ciphertext)?.is_empty()
        || !(1..=128).contains(&body.recipients.len())
    {
        return Err(INVALID);
    }
    let mut audience = Vec::new();
    for recipient in body.recipients {
        check_wrapped_key(&recipient.encrypted_key)?;
        audience.push(recipient.header.kid);
    }
    audience.sort_unstable();
    let mut declared: Vec<&str> = recipients
        .as_array()
        .ok_or(INVALID)?
        .iter()
        .map(|r| r.as_str().ok_or(INVALID))
        .collect::<Result<_>>()?;
    declared.sort_unstable();
    if declared != audience || audience.windows(2).any(|p| p[0] == p[1]) {
        return Err(INVALID);
    }
    Ok(audience)
}

impl Inbox<'_> {
    pub(super) fn receipt(&self, room: &str, operation: &str) -> Result<Value> {
        let seq: Option<i64> = self
            .db
            .query_row(
                "SELECT seq FROM messages WHERE author=? AND operation=? AND room=?",
                (self.me, operation, room),
                |r| r.get(0),
            )
            .optional()?;
        Ok(json!({"seq":seq}))
    }

    pub(super) fn send(&mut self, room: &str, current: &str, command: &Value) -> Result<Value> {
        if field(command, "device")? != current {
            return Err(DENIED);
        }
        let operation = id(field(command, "operation")?)?;
        let envelope = field(command, "envelope")?;
        let presence = match command.get("presence") {
            None => false,
            Some(value) => value.as_bool().ok_or(INVALID)?,
        };
        let previous = self
            .db
            .query_row(
                "SELECT seq,room=? AND device=? AND envelope=? AND ?=EXISTS(
                    SELECT 1 FROM presence p WHERE p.room=m.room AND p.seq=m.seq
                 ) FROM messages m WHERE author=? AND operation=?",
                (room, current, envelope, presence, self.me, operation),
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, bool>(1)?)),
            )
            .optional()?;
        // A committed send may have since gained or lost recipients. Only
        // the original immutable operation can recover its acknowledgement.
        if let Some((seq, same)) = previous {
            if !same || inspect(envelope, &command["recipients"]).is_err() {
                return Err(CONFLICT);
            }
            return Ok(json!({"seq":seq}));
        }

        let audience = inspect(envelope, &command["recipients"])?;
        let approved = self.recipients(room)?;
        if !approved
            .iter()
            .map(|d| d["id"].as_str())
            .eq(audience.iter().map(|s| Some(s.as_str())))
        {
            return Err(Error("devices_changed"));
        }
        self.limit("send", 120, 60)?;
        let seq: i64 = self.db.query_row(
            "INSERT INTO messages(room,seq,author,operation,device,envelope,created)
             VALUES(?1,(SELECT COALESCE(MAX(seq),0)+1 FROM messages WHERE room=?1),
                    ?2,?3,?4,?5,CAST(unixepoch('subsec')*1000 AS INTEGER)) RETURNING seq",
            (room, self.me, operation, current, envelope),
            |r| r.get(0),
        )?;
        if presence {
            self.db.execute(
                "UPDATE presence SET current_device=NULL WHERE room=? AND current_device=?",
                (room, current),
            )?;
            self.db.execute(
                "INSERT INTO presence(room,current_device,seq) VALUES(?,?,?)",
                (room, current, seq),
            )?;
        }
        self.changed(room)?;
        Ok(json!({"seq":seq}))
    }

    pub(super) fn recover(&mut self, room: &str, current: &str, command: &Value) -> Result<Value> {
        let target = id(field(command, "id")?)?;
        if target == current || self.device_status(target)? != "approved" {
            return Err(DENIED);
        }
        let keys = command["keys"]
            .as_array()
            .filter(|keys| (1..=50).contains(&keys.len()))
            .ok_or(INVALID)?;
        let mut original = self.db.prepare(
            "SELECT envelope, EXISTS(SELECT 1 FROM recovery_keys WHERE device=?3 AND room=?1 AND seq=?2)
             FROM messages WHERE room=?1 AND seq=?2",
        )?;
        // OAEP wraps are randomized. A retry must never replace a prior grant.
        let mut insert = self.db.prepare(
            "INSERT INTO recovery_keys(device,room,seq,encrypted_key,revision) VALUES(?,?,?,?,?)
             ON CONFLICT(device,room,seq) DO NOTHING",
        )?;
        let revision = self.cursor()? + 1;
        let mut added = 0;
        let mut seen = std::collections::HashSet::new();
        for key in keys {
            let RecoveryKey { seq, encrypted_key } =
                RecoveryKey::deserialize(key).map_err(|_| INVALID)?;
            if seq <= 0 || !seen.insert(seq) {
                return Err(INVALID);
            }
            check_wrapped_key(encrypted_key)?;
            // A device approved after this send is absent from the original
            // audience. It can forward only messages it has itself recovered.
            let (envelope, recovered) = original
                .query_row((room, seq, current), |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, bool>(1)?))
                })
                .optional()?
                .ok_or(DENIED)?;
            let body: Envelope = serde_json::from_str(&envelope).map_err(|_| INVALID)?;
            let included = |device: &str| body.recipients.iter().any(|r| r.header.kid == device);
            if !recovered && !included(current) {
                return Err(DENIED);
            }
            if !included(target) {
                added += insert.execute((target, room, seq, encrypted_key, revision))?;
            }
        }
        if added > 0 {
            self.account_changed()?;
        }
        Ok(json!({"added":added}))
    }

    pub(super) fn history(&self, room: &str, current: &str, command: &Value) -> Result<Value> {
        let after = after(command)?;
        let limit = match command.get("limit") {
            None => 50,
            Some(value) => value
                .as_i64()
                .filter(|n| (1..=50).contains(n))
                .ok_or(INVALID)?,
        };
        let mut query = self.db.prepare(
            "SELECT m.seq,m.author,m.operation,m.device,m.envelope,m.created,k.encrypted_key
             FROM messages m LEFT JOIN recovery_keys k
               ON k.room=m.room AND k.seq=m.seq AND k.device=?1
             WHERE m.room=?2 AND m.seq>?3 ORDER BY m.seq LIMIT ?4",
        )?;
        let mut rows = query.query((current, room, after, limit + 1))?;
        let mut messages = Vec::new();
        let mut bytes = 0;
        let mut more = false;
        while let Some(row) = rows.next()? {
            let envelope: String = row.get(4)?;
            bytes += envelope.len();
            if messages.len() == limit as usize || bytes > 1024 * 1024 {
                more = true;
                break;
            }
            let mut message = json!({
                "seq":row.get::<_,i64>(0)?,
                "author":row.get::<_,String>(1)?,
                "operation":row.get::<_,String>(2)?,
                "device":row.get::<_,String>(3)?,
                "envelope":envelope,
                "created":row.get::<_,i64>(5)?,
            });
            if let Some(key) = row.get::<_, Option<String>>(6)? {
                message["recovery_key"] = key.into();
            }
            messages.push(message);
        }
        Ok(json!({"messages":messages,"more":more}))
    }
}
