//! OpenSci account inbox. The authenticated router supplies the exact subject,
//! display name, current device ID and device secret digest. One DB per issuer.
#![forbid(unsafe_code)]

mod devices;
mod messages;
mod rooms;
#[cfg(feature = "router")]
mod router;

use rusqlite::{Connection, OptionalExtension, TransactionBehavior};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use uuid::Uuid;

pub fn init(db: &mut Connection) -> rusqlite::Result<()> {
    db.execute_batch(include_str!("schema.sql"))
}

struct Error(&'static str);
type Result<T> = std::result::Result<T, Error>;
const INVALID: Error = Error("invalid");
const DENIED: Error = Error("no_access");
const CONFLICT: Error = Error("conflict");
const LIMITED: Error = Error("rate_limit");

impl From<rusqlite::Error> for Error {
    fn from(_: rusqlite::Error) -> Self {
        Self("unavailable")
    }
}

fn field<'a>(object: &'a Value, key: &str) -> Result<&'a str> {
    object[key].as_str().ok_or(INVALID)
}

fn id(s: &str) -> Result<&str> {
    let uuid = Uuid::parse_str(s).map_err(|_| INVALID)?;
    if uuid.get_version_num() != 4 || uuid.to_string() != s {
        return Err(INVALID);
    }
    Ok(s)
}

fn subject(s: &str) -> Result<&str> {
    // Match the router's ORCID_ID, including a final X.
    if s.len() == 19
        && s.bytes().enumerate().all(|(i, c)| match i {
            4 | 9 | 14 => c == b'-',
            18 if c == b'X' => true,
            _ => c.is_ascii_digit(),
        })
    {
        Ok(s)
    } else {
        Err(INVALID)
    }
}

fn after(command: &Value) -> Result<i64> {
    command["after"].as_i64().filter(|n| *n >= 0).ok_or(INVALID)
}

struct Inbox<'a> {
    db: &'a Connection,
    me: &'a str,
    changed: BTreeSet<String>,
}

/// Returns the response and the accounts whose cursors advanced at commit.
/// The account set is internal routing metadata and must never go on the wire.
pub fn handle(
    db: &mut Connection,
    actor: &str,
    name: &str,
    command: Value,
) -> std::result::Result<(Value, BTreeSet<String>), &'static str> {
    let mut run = || -> Result<_> {
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut inbox = Inbox {
            changed: BTreeSet::new(),
            db: &tx,
            me: subject(actor)?,
        };
        let output = inbox.dispatch(name, &command)?;
        let changed = inbox.changed;
        tx.commit()?;
        Ok((output, changed))
    };
    run().map_err(|e| e.0)
}

impl Inbox<'_> {
    fn dispatch(&mut self, name: &str, command: &Value) -> Result<Value> {
        let op = field(command, "op")?;
        match op {
            "changes" => {
                after(command)?;
                // Pending devices may wait for their own approval but must not
                // learn about account activity or contact identities.
                let (_, status) = self.bound_device(command)?;
                return Ok(match status.as_deref() {
                    Some("approved") => json!({"cursor":self.cursor()?}),
                    Some("revoked") => json!({"cursor":0,"revoked":true}),
                    _ => json!({"cursor":0}),
                });
            }
            "devices" => return self.devices(),
            "list" => {
                let mut snapshot = self.devices()?;
                let mut list = if let Ok(device) = self.approved_device(command) {
                    self.profile(name)?;
                    self.list(device)?
                } else {
                    json!({"cursor":0,"rooms":[]})
                };
                list["devices"] = snapshot["devices"].take();
                return Ok(list);
            }
            "register" => {
                self.profile(name)?;
                self.register(command)?;
                return self.devices();
            }
            _ => {}
        }

        let device = self.approved_device(command)?;
        match op {
            "approve" | "revoke" => {
                self.set_device(id(field(command, "id")?)?, op == "approve")?;
                self.devices()
            }
            "request" => self.request(subject(field(command, "peer")?)?),
            "group" => self.group(id(field(command, "operation")?)?, &command["peers"]),
            "accept" | "decline" | "withdraw" | "leave" | "block" => {
                self.membership(id(field(command, "room")?)?, op)
            }
            "recipients" | "history" | "receipt" | "send" | "recover" => {
                let room = id(field(command, "room")?)?;
                if self.state(room)? != "ready" {
                    return Err(DENIED);
                }
                match op {
                    "recipients" => Ok(json!({"devices":self.recipients(room)?})),
                    "history" => self.history(room, device, command),
                    "recover" => self.recover(room, device, command),
                    "receipt" => self.receipt(room, id(field(command, "operation")?)?),
                    _ => self.send(room, device, command),
                }
            }
            _ => Err(INVALID),
        }
    }

    fn cursor(&self) -> Result<i64> {
        Ok(self
            .db
            .query_row(
                "SELECT cursor FROM accounts WHERE subject=?",
                [self.me],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or_default())
    }

    fn advance(&mut self, sql: &str, key: &str) -> Result<()> {
        let mut update = self.db.prepare(sql)?;
        let mut rows = update.query([key])?;
        while let Some(row) = rows.next()? {
            self.changed.insert(row.get(0)?);
        }
        Ok(())
    }

    fn changed(&mut self, room: &str) -> Result<()> {
        self.advance(
            "UPDATE accounts SET cursor=cursor+1 WHERE subject IN
             (SELECT subject FROM members WHERE room=?) RETURNING subject",
            room,
        )
    }

    fn account_changed(&mut self) -> Result<()> {
        self.advance(
            "UPDATE accounts SET cursor=cursor+1 WHERE subject=? RETURNING subject",
            self.me,
        )
    }

    fn profile_changed(&mut self) -> Result<()> {
        self.advance(
            "UPDATE accounts SET cursor=cursor+1 WHERE subject=?1 OR subject IN
             (SELECT m.subject FROM members mine JOIN rooms r ON mine.room=r.id
              JOIN members m ON m.room=r.id WHERE mine.subject=?1 AND
              (r.state='ready' OR (r.state='pending' AND r.creator=?1)))
             RETURNING subject",
            self.me,
        )
    }

    fn profile(&mut self, name: &str) -> Result<()> {
        let display = if name.trim().is_empty() || name.len() > 512 {
            self.me
        } else {
            name
        };
        let changed = self.db.execute(
            "INSERT INTO accounts(subject,name) VALUES(?1,?2)
             ON CONFLICT(subject) DO UPDATE SET name=excluded.name WHERE name<>excluded.name",
            [self.me, display],
        )?;
        if changed != 0 {
            self.profile_changed()?;
        }
        Ok(())
    }

    // One fixed window per action and account. Failed commands roll back and
    // idempotent retries never spend quota.
    fn limit(&self, action: &str, max: i64, seconds: i64) -> Result<()> {
        let wrote = self.db.execute(
            "INSERT INTO limits(subject,action,until,uses) VALUES(?1,?2,unixepoch()+?3,1)
             ON CONFLICT(subject,action) DO UPDATE SET
                uses=CASE WHEN until<=unixepoch() THEN 1 ELSE uses+1 END,
                until=CASE WHEN until<=unixepoch() THEN excluded.until ELSE until END
             WHERE until<=unixepoch() OR uses<?4",
            (self.me, action, seconds, max),
        )?;
        if wrote == 0 {
            return Err(LIMITED);
        }
        Ok(())
    }
}
