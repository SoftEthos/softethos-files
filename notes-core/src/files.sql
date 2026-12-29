-- Experimental notebook only. One file per entry. Stopping or adding
-- another file cannot replace previously committed bytes.
CREATE TABLE note_files (
    note_id  INTEGER PRIMARY KEY REFERENCES notes(id),
    name     TEXT NOT NULL CHECK (length(name) BETWEEN 1 AND 255),
    filename TEXT NOT NULL,
    size     INTEGER NOT NULL CHECK (size BETWEEN 0 AND 67108864),
    mime     TEXT NOT NULL CHECK (length(mime) <= 255)
) STRICT, WITHOUT ROWID;

CREATE TABLE file_chunks (
    note_id     INTEGER NOT NULL REFERENCES note_files(note_id),
    chunk_index INTEGER NOT NULL CHECK (chunk_index BETWEEN 0 AND 341),
    data        BLOB NOT NULL CHECK (length(data) BETWEEN 1 AND 196608),
    PRIMARY KEY (note_id,chunk_index)
) STRICT, WITHOUT ROWID;

-- Phase 0 is the reservation. At most one terminal event (phase 1) can win.
-- The initiating session owns the note. A different client may finish or stop it.
-- Chunks have no individual contributor records.
CREATE TABLE file_events (
    note_id    INTEGER NOT NULL REFERENCES note_files(note_id),
    phase      INTEGER NOT NULL,
    status     TEXT NOT NULL,
    session_id TEXT NOT NULL REFERENCES sessions(id),
    sha256     TEXT,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
    PRIMARY KEY (note_id,phase),
    CHECK ((phase=0 AND status='started') OR
           (phase=1 AND status IN ('complete','failed','cancelled'))),
    CHECK ((status='complete' AND sha256 IS NOT NULL AND length(sha256)=64
            AND sha256 NOT GLOB '*[^0-9a-f]*') OR
           (status<>'complete' AND sha256 IS NULL))
) STRICT, WITHOUT ROWID;

CREATE TRIGGER files_no_replace BEFORE INSERT ON note_files
WHEN EXISTS (SELECT 1 FROM note_files WHERE note_id=NEW.note_id) BEGIN
    SELECT RAISE(ABORT,'File metadata cannot be replaced.');
END;
CREATE TRIGGER files_no_update BEFORE UPDATE ON note_files BEGIN
    SELECT RAISE(ABORT,'File metadata is append-only.');
END;
CREATE TRIGGER files_no_delete BEFORE DELETE ON note_files BEGIN
    SELECT RAISE(ABORT,'File metadata is append-only.');
END;

-- Only accept the next index. This also blocks INSERT OR REPLACE even
-- with recursive triggers disabled, and rejects data after a terminal event.
CREATE TRIGGER chunks_next BEFORE INSERT ON file_chunks BEGIN
    SELECT CASE WHEN (SELECT count(*) FROM file_events WHERE note_id=NEW.note_id)<>1
        THEN RAISE(ABORT,'This import is not pending.') END;
    SELECT CASE WHEN NEW.chunk_index<>COALESCE(
        (SELECT max(chunk_index)+1 FROM file_chunks WHERE note_id=NEW.note_id),0)
        THEN RAISE(ABORT,'Expected the next file chunk in order.') END;
    SELECT CASE WHEN length(NEW.data)<>min(196608,
        (SELECT size FROM note_files WHERE note_id=NEW.note_id)-NEW.chunk_index*196608)
        THEN RAISE(ABORT,'Incorrect file chunk size.') END;
END;
CREATE TRIGGER chunks_no_update BEFORE UPDATE ON file_chunks BEGIN
    SELECT RAISE(ABORT,'File chunks are append-only.');
END;
CREATE TRIGGER chunks_no_delete BEFORE DELETE ON file_chunks BEGIN
    SELECT RAISE(ABORT,'File chunks are append-only.');
END;

CREATE TRIGGER file_events_next BEFORE INSERT ON file_events BEGIN
    SELECT CASE WHEN NEW.phase=0 AND NEW.session_id IS NOT
        (SELECT session_id FROM notes WHERE id=NEW.note_id)
        THEN RAISE(ABORT,'File reservation must match its note.') END;
    SELECT CASE WHEN NEW.phase<>(SELECT count(*) FROM file_events WHERE note_id=NEW.note_id)
        THEN RAISE(ABORT,'This import has already started or stopped.') END;
    SELECT CASE WHEN NEW.status='complete' AND
        (SELECT coalesce(sum(length(data)),0) FROM file_chunks WHERE note_id=NEW.note_id)
          <>(SELECT size FROM note_files WHERE note_id=NEW.note_id)
        THEN RAISE(ABORT,'This file is incomplete.') END;
END;
CREATE TRIGGER file_events_no_update BEFORE UPDATE ON file_events BEGIN
    SELECT RAISE(ABORT,'File history is append-only.');
END;
CREATE TRIGGER file_events_no_delete BEFORE DELETE ON file_events BEGIN
    SELECT RAISE(ABORT,'File history is append-only.');
END;
