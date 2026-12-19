use super::*;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::Deserialize;

// Accept only the public fields emitted by the browser. Never persist an
// arbitrary JWK (which may also contain private key material).
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PublicKey {
    kty: String,
    n: String,
    e: String,
}

fn binding(command: &Value) -> Result<(&str, &str)> {
    let current = id(field(command, "current_device")?)?;
    let digest = field(command, "device_hash")?;
    if digest.len() != 64
        || !digest
            .bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
    {
        return Err(INVALID);
    }
    Ok((current, digest))
}

fn device(row: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    Ok(json!({
        "id":row.get::<_,String>(0)?,
        "key":row.get::<_,String>(1)?,
        "name":row.get::<_,String>(2)?,
        "approved":row.get::<_,bool>(3)?,
        "subject":row.get::<_,String>(4)?,
    }))
}

impl Inbox<'_> {
    pub(super) fn bound_device<'a>(&self, command: &'a Value) -> Result<(&'a str, Option<String>)> {
        let (current, digest) = binding(command)?;
        let status = self
            .db
            .query_row(
                "SELECT status FROM devices WHERE id=? AND subject=? AND device_hash=?",
                (current, self.me, digest),
                |r| r.get(0),
            )
            .optional()?;
        Ok((current, status))
    }

    pub(super) fn approved_device<'a>(&self, command: &'a Value) -> Result<&'a str> {
        let (current, status) = self.bound_device(command)?;
        if status.as_deref() != Some("approved") {
            return Err(Error("device_pending"));
        }
        Ok(current)
    }

    pub(super) fn register(&mut self, command: &Value) -> Result<()> {
        let (current, digest) = binding(command)?;
        let input = &command["device"];
        let key = field(input, "key")?;
        let name = field(input, "name")?;
        if field(input, "id")? != current
            || key.len() > 1024
            || name.trim().is_empty()
            || name.len() > 128
            || name.contains(char::is_control)
        {
            return Err(INVALID);
        }
        let public: PublicKey = serde_json::from_str(key).map_err(|_| INVALID)?;
        if public.kty != "RSA"
            || public.e != "AQAB"
            || URL_SAFE_NO_PAD
                .decode(&public.n)
                .map_err(|_| INVALID)?
                .len()
                != 384
        {
            return Err(INVALID);
        }

        let known = self.db.query_row(
            "SELECT id=?1 AND subject=?2 AND device_hash=?3 AND public_key=?4 AND status<>'revoked'
             FROM devices WHERE id=?1 OR modulus=?5",
            (current,self.me,digest,key,&public.n), |r| r.get::<_,bool>(0)).optional()?;
        match known {
            Some(true) => return Ok(()),
            Some(false) => return Err(CONFLICT),
            None => {}
        }

        let count: i64 = self.db.query_row(
            "SELECT count(*) FROM devices WHERE subject=? AND status<>'revoked'",
            [self.me],
            |r| r.get(0),
        )?;
        if count >= 8 {
            return Err(LIMITED);
        }
        self.limit("register", 16, 3600)?;
        let status = if count == 0 { "approved" } else { "pending" };
        self.db.execute(
            "INSERT INTO devices(id,subject,device_hash,name,public_key,modulus,status) VALUES(?,?,?,?,?,?,?)",
            (current,self.me,digest,name,key,public.n,status))?;
        if count == 0 {
            self.profile_changed()
        } else {
            self.account_changed()
        }
    }

    pub(super) fn device_status(&self, target: &str) -> Result<String> {
        self.db
            .query_row(
                "SELECT status FROM devices WHERE id=? AND subject=?",
                (target, self.me),
                |r| r.get(0),
            )
            .optional()?
            .ok_or(DENIED)
    }

    pub(super) fn set_device(&mut self, target: &str, approve: bool) -> Result<()> {
        let old = self.device_status(target)?;
        let status = if approve { "approved" } else { "revoked" };
        if old == status {
            return Ok(());
        }
        if old == "revoked" {
            return Err(CONFLICT);
        }
        if old=="approved" && !self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM devices WHERE subject=? AND status='approved' AND id<>?)",
            (self.me,target),|r|r.get::<_,bool>(0))? {
            return Err(CONFLICT);
        }
        self.db
            .execute("UPDATE devices SET status=? WHERE id=?", [status, target])?;
        if !approve {
            self.db
                .execute("DELETE FROM recovery_keys WHERE device=?", [target])?;
        }
        if old == "pending" && !approve {
            self.account_changed()
        } else {
            self.profile_changed()
        }
    }

    pub(super) fn devices(&self) -> Result<Value> {
        let mut query = self.db.prepare(
            "SELECT id,public_key,name,status='approved',subject FROM devices
             WHERE subject=? AND status<>'revoked' ORDER BY rowid",
        )?;
        let devices = query
            .query_map([self.me], device)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(json!({"devices":devices}))
    }

    pub(super) fn recipients(&self, room: &str) -> Result<Vec<Value>> {
        let mut query = self.db.prepare(
            "SELECT d.id,d.public_key,d.name,1,m.subject FROM members m
             LEFT JOIN devices d ON d.subject=m.subject AND d.status='approved'
             WHERE m.room=? ORDER BY d.id",
        )?;
        let mut rows = query.query([room])?;
        let mut all = Vec::new();
        while let Some(row) = rows.next()? {
            if matches!(row.get_ref(0)?, rusqlite::types::ValueRef::Null) {
                return Err(Error("missing_device"));
            }
            all.push(device(row)?);
        }
        Ok(all)
    }
}
