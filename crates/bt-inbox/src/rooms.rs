use super::*;

fn pair(a: &str, b: &str) -> String {
    format!("{}/{}", a.min(b), a.max(b))
}

impl Inbox<'_> {
    pub(super) fn state(&self, room: &str) -> Result<String> {
        self.db.query_row(
            "SELECT CASE WHEN state<>'pending' THEN state WHEN creator=?1 THEN 'outgoing' ELSE 'incoming' END
             FROM rooms JOIN members ON room=id WHERE subject=?1 AND room=?2",
            (self.me,room), |r|r.get(0)).optional()?.ok_or(DENIED)
    }

    fn create(&mut self, people: &[&str], contact: Option<&str>, state: &str) -> Result<String> {
        let room = Uuid::new_v4().to_string();
        self.db.execute(
            "INSERT INTO rooms(id,contact,state,creator) VALUES(?,?,?,?)",
            (&room, contact, state, self.me),
        )?;
        for person in people {
            self.db.execute(
                "INSERT INTO members(room,subject) VALUES(?,?)",
                (&room, person),
            )?;
        }
        if state == "ready" && people.len() > 1 {
            self.check_capacity(&room)?;
        }
        self.changed(&room)?;
        Ok(room)
    }

    // Check every participant after admitting a direct chat or group. A failure
    // rolls back the entire transaction. Saved has its own slot.
    fn check_capacity(&self, room: &str) -> Result<()> {
        let over: bool = self.db.query_row(
            "SELECT EXISTS(
                SELECT 1 FROM members joining JOIN members m ON m.subject=joining.subject
                JOIN rooms r ON r.id=m.room
                WHERE joining.room=? AND r.state='ready' AND r.contact IS NOT m.subject
                GROUP BY joining.subject HAVING count(*)>511)",
            [room],
            |r| r.get(0),
        )?;
        if over {
            return Err(LIMITED);
        }
        Ok(())
    }

    pub(super) fn list(&mut self, device: &str) -> Result<Value> {
        let saved: bool = self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM rooms WHERE contact=?)",
            [self.me],
            |r| r.get(0),
        )?;
        if !saved {
            self.create(&[self.me], Some(self.me), "ready")?;
        }

        // An outgoing request must not reveal whether the peer has an account.
        let mut query = self.db.prepare(
            "SELECT r.id,CASE WHEN r.state<>'pending' THEN r.state WHEN r.creator=?1 THEN 'outgoing' ELSE 'incoming' END,
               COALESCE((SELECT MAX(seq) FROM messages WHERE room=r.id),0),
               a.subject, CASE WHEN r.state='ready' OR a.subject=?1 OR
                 (r.state='pending' AND r.creator=a.subject) THEN a.name ELSE a.subject END, r.contact IS NULL,
               COALESCE((SELECT MAX(revision) FROM recovery_keys WHERE device=?2 AND room=r.id),0),
               COALESCE((SELECT created FROM messages WHERE room=r.id ORDER BY seq DESC LIMIT 1),0)
             FROM members mine JOIN rooms r ON r.id=mine.room
             JOIN members m ON m.room=r.id JOIN accounts a ON a.subject=m.subject
             WHERE mine.subject=?1 AND r.state<>'blocked'
             ORDER BY (SELECT rowid FROM messages WHERE room=r.id ORDER BY seq DESC LIMIT 1) DESC,
                      r.rowid DESC,a.subject")?;
        // Only the latest encrypted record per approved device is current.
        let mut presence = self.db.prepare(
            "SELECT p.seq FROM presence p JOIN devices d ON d.id=p.current_device
             JOIN members m ON m.room=p.room AND m.subject=d.subject
             WHERE p.room=? AND p.current_device IS NOT NULL AND d.status='approved'
             ORDER BY p.current_device",
        )?;
        let mut rows = query.query((self.me, device))?;
        let mut rooms = Vec::<Value>::new();
        while let Some(row) = rows.next()? {
            let id: String = row.get(0)?;
            if rooms.last().is_none_or(|r| r["id"] != id) {
                let state: String = row.get(1)?;
                let mut snapshot = json!({
                    "id":id,
                    "state":state,
                    "last":row.get::<_,i64>(2)?,
                    "recovery_revision":row.get::<_,i64>(6)?,
                    "group":row.get::<_,bool>(5)?,
                    "updated":row.get::<_,i64>(7)?,
                    "people":[]
                });
                if state == "ready" {
                    let mut latest = presence
                        .query_map([&id], |r| r.get::<_, i64>(0))?
                        .collect::<rusqlite::Result<Vec<_>>>()?;
                    latest.sort_unstable();
                    snapshot["presence"] = latest.into();
                }
                rooms.push(snapshot);
            }
            let people = rooms
                .last_mut()
                .and_then(|r| r["people"].as_array_mut())
                .ok_or(Error("unavailable"))?;
            people.push(json!({"subject":row.get::<_,String>(3)?,"name":row.get::<_,String>(4)?}));
        }
        Ok(json!({"cursor":self.cursor()?,"rooms":rooms}))
    }

    pub(super) fn request(&mut self, peer: &str) -> Result<Value> {
        if peer == self.me {
            return Err(INVALID);
        }
        let contact = pair(self.me, peer);
        if let Some(room) = self
            .db
            .query_row("SELECT id FROM rooms WHERE contact=?", [&contact], |r| {
                r.get::<_, String>(0)
            })
            .optional()?
        {
            if self.state(&room)? == "blocked" {
                return Err(DENIED);
            }
            return Ok(json!({"id":room}));
        }
        self.limit("request", 20, 3600)?;
        // Incoming requests cannot consume outgoing or active capacity.
        for (person, outgoing) in [(self.me, true), (peer, false)] {
            let count: i64 = self.db.query_row(
                "SELECT count(*) FROM members m JOIN rooms r ON r.id=m.room
                 WHERE m.subject=?1 AND (r.creator=?1)=?2 AND r.state='pending'",
                (person, outgoing),
                |r| r.get(0),
            )?;
            if count >= 64 {
                return Err(LIMITED);
            }
        }
        self.db.execute(
            "INSERT INTO accounts(subject,name) VALUES(?1,?1) ON CONFLICT DO NOTHING",
            [peer],
        )?;
        Ok(json!({"id":self.create(&[self.me,peer],Some(&contact),"pending")?}))
    }

    pub(super) fn group(&mut self, operation: &str, peers: &Value) -> Result<Value> {
        let peers = peers
            .as_array()
            .filter(|p| (2..=15).contains(&p.len()))
            .ok_or(INVALID)?;
        let mut people = vec![self.me];
        for peer in peers {
            let peer = subject(peer.as_str().ok_or(INVALID)?)?;
            if people.contains(&peer) {
                return Err(INVALID);
            }
            people.push(peer);
        }
        people.sort_unstable();
        let audience = people.join("/");
        let previous = self
            .db
            .query_row(
                "SELECT room,audience FROM group_operations WHERE creator=? AND operation=?",
                (self.me, operation),
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
            )
            .optional()?;
        if let Some((room, original)) = &previous {
            if self.state(room)? != "ready" {
                return Err(DENIED);
            }
            let current: String = self.db.query_row(
                "SELECT group_concat(subject,'/' ORDER BY subject) FROM members WHERE room=?",
                [room],
                |r| r.get(0),
            )?;
            if current != *original {
                return Err(DENIED);
            }
            if audience != *original {
                return Err(CONFLICT);
            }
        }
        let mut ready = self
            .db
            .prepare("SELECT EXISTS(SELECT 1 FROM rooms WHERE contact=? AND state='ready')")?;
        for (i, peer) in people.iter().enumerate() {
            for other in &people[..i] {
                if !ready.query_row([pair(peer, other)], |r| r.get::<_, bool>(0))? {
                    return Err(DENIED);
                }
            }
        }
        if let Some((room, _)) = previous {
            return Ok(json!({"id":room}));
        }
        self.limit("group", 20, 3600)?;
        let room = self.create(&people, None, "ready")?;
        self.db.execute(
            "INSERT INTO group_operations(creator,operation,room,audience) VALUES(?,?,?,?)",
            (self.me, operation, &room, audience),
        )?;
        Ok(json!({"id":room}))
    }

    // All links were authorized for the old audience, including those
    // belonging to remaining members. History and receipts stay intact.
    fn clear_presence(&self, room: &str) -> Result<()> {
        self.db.execute(
            "UPDATE presence SET current_device=NULL WHERE room=? AND current_device IS NOT NULL",
            [room],
        )?;
        Ok(())
    }

    pub(super) fn membership(&mut self, room: &str, op: &str) -> Result<Value> {
        let state = self.state(room)?;
        match (op, state.as_str()) {
            ("accept", "incoming") => {
                self.db
                    .execute("UPDATE rooms SET state='ready' WHERE id=?", [room])?;
                self.check_capacity(room)?;
                self.changed(room)?;
            }
            ("decline", "incoming") | ("withdraw", "outgoing") => {
                self.changed(room)?;
                self.db.execute("DELETE FROM rooms WHERE id=?", [room])?;
            }
            ("leave", "ready") => {
                self.clear_presence(room)?;
                // Include the departing account in the same cursor change.
                self.changed(room)?;
                if self.db.execute(
                    "DELETE FROM members WHERE room=?1 AND subject=?2
                     AND EXISTS(SELECT 1 FROM rooms WHERE id=?1 AND contact IS NULL)",
                    (room, self.me),
                )? == 0
                {
                    return Err(DENIED);
                }
            }
            ("block", _) => {
                // Block the direct contact and leave all groups containing
                // this pair. The remaining members retain their original journal.
                let peer: String = self
                    .db
                    .query_row(
                        "SELECT subject FROM rooms JOIN members ON room=id
                     WHERE id=? AND contact IS NOT NULL AND subject<>?",
                        (room, self.me),
                        |r| r.get(0),
                    )
                    .optional()?
                    .ok_or(DENIED)?;
                if state == "blocked" {
                    return Ok(json!({}));
                }
                self.db
                    .execute("UPDATE rooms SET state='blocked' WHERE id=?", [room])?;
                self.changed(room)?;
                let mut query = self.db.prepare(
                    "DELETE FROM members WHERE subject=? AND room IN
                        (SELECT room FROM members JOIN rooms ON id=room
                         WHERE subject=? AND contact IS NULL)
                     RETURNING room",
                )?;
                let groups = query
                    .query_map((self.me, peer), |r| r.get::<_, String>(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                for group in groups {
                    self.clear_presence(&group)?;
                    self.changed(&group)?;
                }
            }
            _ => return Err(DENIED),
        }
        Ok(json!({}))
    }
}
