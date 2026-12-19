PRAGMA foreign_keys = ON;
CREATE TABLE IF NOT EXISTS accounts (
  subject TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  cursor INTEGER NOT NULL DEFAULT 0
) STRICT;

CREATE TABLE IF NOT EXISTS devices (
  id TEXT PRIMARY KEY,
  subject TEXT NOT NULL REFERENCES accounts,
  device_hash TEXT NOT NULL,
  name TEXT NOT NULL,
  public_key TEXT NOT NULL,
  modulus TEXT NOT NULL UNIQUE,
  status TEXT NOT NULL CHECK (status IN ('pending','approved','revoked'))
) STRICT;
CREATE INDEX IF NOT EXISTS devices_account ON devices(subject, status);

-- A single subject identifies Saved, a sorted pair identifies a contact,
-- and each explicit group starts a new independent journal (NULL).
CREATE TABLE IF NOT EXISTS rooms (
  id TEXT PRIMARY KEY,
  contact TEXT UNIQUE,
  state TEXT NOT NULL CHECK (state IN ('pending','ready','blocked')),
  creator TEXT NOT NULL REFERENCES accounts
) STRICT;
CREATE TABLE IF NOT EXISTS members (
  room TEXT REFERENCES rooms ON DELETE CASCADE,
  subject TEXT REFERENCES accounts,
  PRIMARY KEY(room,subject)
) STRICT;
CREATE INDEX IF NOT EXISTS account_rooms ON members(subject,room);

-- Group membership can shrink after a block or departure. Keep the original audience
-- with the receipt so a retry cannot silently target a different group.
CREATE TABLE IF NOT EXISTS group_operations (
  creator TEXT REFERENCES accounts,
  operation TEXT,
  room TEXT NOT NULL REFERENCES rooms,
  audience TEXT NOT NULL,
  PRIMARY KEY(creator,operation)
) STRICT;

CREATE TABLE IF NOT EXISTS messages (
  room TEXT REFERENCES rooms,
  seq INTEGER,
  author TEXT NOT NULL REFERENCES accounts,
  operation TEXT NOT NULL,
  device TEXT NOT NULL REFERENCES devices,
  envelope TEXT NOT NULL,
  created INTEGER NOT NULL,
  PRIMARY KEY(room,seq),
  UNIQUE(author,operation)
) STRICT;

-- A marker is part of the immutable send receipt. Only the client can
-- decrypt the event and tell whether it announces a join or departure.
-- Clearing the current pointer preserves the marker for immutable retries.
CREATE TABLE IF NOT EXISTS presence (
  room TEXT,
  seq INTEGER,
  current_device TEXT REFERENCES devices,
  PRIMARY KEY(room,seq),
  FOREIGN KEY(room,seq) REFERENCES messages(room,seq)
) STRICT, WITHOUT ROWID;

CREATE UNIQUE INDEX IF NOT EXISTS current_presence ON presence(room,current_device)
  WHERE current_device IS NOT NULL;

-- Extra wraps for an approved device. Original envelopes and receipts stay
-- immutable. A batch shares the account cursor at which it was committed.
CREATE TABLE IF NOT EXISTS recovery_keys (
  device TEXT REFERENCES devices,
  room TEXT,
  seq INTEGER,
  encrypted_key TEXT NOT NULL,
  revision INTEGER NOT NULL,
  PRIMARY KEY(device,room,seq),
  FOREIGN KEY(room,seq) REFERENCES messages(room,seq)
) STRICT;
CREATE INDEX IF NOT EXISTS recovery_revision ON recovery_keys(device,room,revision);

CREATE TABLE IF NOT EXISTS limits (
  subject TEXT REFERENCES accounts,
  action TEXT,
  until INTEGER NOT NULL,
  uses INTEGER NOT NULL,
  PRIMARY KEY(subject,action)
) STRICT;
