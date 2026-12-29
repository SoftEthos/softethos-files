//! Local file-import protocol. Never dispatch these operations from the
//! general note request handler or MCP. Every call takes bytes or IDs, never paths.
use super::{check_schema, lowercase, DbResult, Result, Session, Store};
use base64::prelude::{Engine as _, BASE64_STANDARD};
use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::fmt::Write as _;

const CHUNK: usize = 192 * 1024;
const MAX_FILE: u64 = 64 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum FileRequest {
    Begin {
        name: String,
        size: u64,
        #[serde(default)]
        mime: String,
        parent_id: Option<i64>,
    },
    Chunk {
        id: i64,
        index: u32,
        data: String,
    },
    Finish {
        id: i64,
    },
    Stop {
        id: i64,
        reason: String,
    },
    Status {
        id: i64,
    },
    Read {
        id: i64,
        index: u32,
    },
}

pub(super) fn check_tables(db: &Connection) -> Result<()> {
    let intact: bool = db
        .prepare_cached(
            "SELECT count(*)=12 FROM sqlite_schema WHERE
          (type='table' AND name IN ('note_files','file_chunks','file_events')) OR
          (type='trigger' AND tbl_name='note_files' AND name IN
            ('files_no_replace','files_no_update','files_no_delete')) OR
          (type='trigger' AND tbl_name='file_chunks' AND name IN
            ('chunks_next','chunks_no_update','chunks_no_delete')) OR
          (type='trigger' AND tbl_name='file_events' AND name IN
            ('file_events_next','file_events_no_update','file_events_no_delete'))",
        )
        .app()?
        .query_row([], |row| row.get(0))
        .app()?;
    if !intact {
        return Err("Incomplete file notebook schema. Check a backup before continuing.".into());
    }
    Ok(())
}

impl Store {
    fn file_transaction(&mut self, mode: TransactionBehavior) -> Result<Transaction<'_>> {
        let tx = self.db.transaction_with_behavior(mode).app()?;
        if !check_schema(&tx)? {
            return Err("This notebook is no longer initialized.".into());
        }
        Ok(tx)
    }

    #[cfg(test)]
    pub(super) fn file_request(&mut self, request: Value, actor: &str) -> Result<Value> {
        self.file_request_as(request, &Session::new(super::Method::Cli, actor)?)
    }

    pub fn file_request_as(&mut self, request: Value, session: &Session) -> Result<Value> {
        use FileRequest::*;
        use TransactionBehavior::{Deferred, Immediate};
        let req: FileRequest =
            serde_json::from_value(request).map_err(|e| format!("Invalid file request: {e}"))?;
        if matches!(req, Status { .. } | Read { .. }) {
            let tx = self.file_transaction(Deferred)?;
            let response = match req {
                Status { id } => status(&tx, id)?,
                Read { id, index } => {
                    let bytes: Vec<u8> = tx
                        .query_row(
                            "SELECT data FROM file_chunks c JOIN file_events e USING(note_id)
                         WHERE note_id=?1 AND chunk_index=?2 AND e.status='complete'",
                            params![id, index],
                            |r| r.get(0),
                        )
                        .optional()
                        .app()?
                        .ok_or("No such chunk in a completed file.")?;
                    json!({"data": BASE64_STANDARD.encode(bytes)})
                }
                _ => unreachable!(),
            };
            tx.commit().app()?;
            return Ok(response);
        }
        if self.read_only {
            return Err("This connection is read-only.".into());
        }
        // Decode before acquiring a writer lock. A final digest is computed
        // in a separate read transaction so ordinary capture can continue.
        let (tx, id) = match req {
            Begin {
                name,
                size,
                mime,
                parent_id,
            } => {
                if size > MAX_FILE {
                    return Err("Choose a file of at most 64 MiB.".into());
                }
                if name.chars().count() > 255
                    || name.chars().any(char::is_control)
                    || name.contains(['/', '\\', ':'])
                    || matches!(name.trim(), "." | "..")
                {
                    return Err("Supply a short filename without a path.".into());
                }
                if mime.len() > 255 || !mime.bytes().all(|b| b.is_ascii_graphic() || b == b' ') {
                    return Err("Invalid media type.".into());
                }
                let tx = self.file_transaction(Immediate)?;
                session.record(&tx)?;
                // BEGIN IMMEDIATE serializes allocation with ordinary note
                // inserts. The generated name can be the immutable body itself.
                let last: i64 = tx
                    .query_row("SELECT coalesce(max(id),0) FROM notes", [], |r| r.get(0))
                    .app()?;
                let id = last.checked_add(1).ok_or("No more note IDs available.")?;
                let filename = generated_name(id, &name, &mime);
                let body = if name.trim().is_empty() {
                    &filename
                } else {
                    &name
                };
                tx.execute(
                    "INSERT INTO notes(id,text,search_text,parent_id,session_id) VALUES (?1,?2,?3,?4,?5)",
                    params![id, body, lowercase(body), parent_id,session.id()],
                )
                .app()?;
                tx.execute("INSERT INTO note_files(note_id,name,filename,size,mime) VALUES (?1,?2,?3,?4,?5)",
                    params![id,body,filename,size as i64,mime]).app()?;
                tx.execute("INSERT INTO file_events(note_id,phase,status,session_id) VALUES (?1,0,'started',?2)",
                    params![id,session.id()]).app()?;
                (tx, id)
            }
            Chunk { id, index, data } => {
                if data.len() > CHUNK / 3 * 4 {
                    return Err("File chunk exceeds 192 KiB.".into());
                }
                let bytes = BASE64_STANDARD
                    .decode(data)
                    .map_err(|_| "Invalid base64 chunk.")?;
                let tx = self.file_transaction(Immediate)?;
                // The chunks_next trigger checks length, order and event state.
                tx.execute(
                    "INSERT INTO file_chunks(note_id,chunk_index,data) VALUES (?1,?2,?3)",
                    params![id, index, bytes],
                )
                .app()?;
                (tx, id)
            }
            Finish { id } => {
                let reader = self.file_transaction(Deferred)?;
                let digest = verified_digest(&reader, id)?;
                reader.commit().app()?;
                let tx = self.file_transaction(Immediate)?;
                session.record(&tx)?;
                // At full size the chunk sequence cannot grow or change.
                // file_events_next rejects this insert if a stop or another
                // completion won the race between verification and publication.
                tx.execute(
                    "INSERT INTO file_events(note_id,phase,status,session_id,sha256)
                            VALUES (?1,1,'complete',?2,?3)",
                    params![id, session.id(), digest],
                )
                .app()?;
                (tx, id)
            }
            Stop { id, reason } => {
                if !matches!(reason.as_str(), "cancelled" | "failed") {
                    return Err("Choose cancelled or failed.".into());
                }
                let tx = self.file_transaction(Immediate)?;
                session.record(&tx)?;
                tx.execute(
                    "INSERT INTO file_events(note_id,phase,status,session_id) VALUES (?1,1,?2,?3)",
                    params![id, reason, session.id()],
                )
                .app()?;
                (tx, id)
            }
            _ => unreachable!(),
        };
        let metadata = status(&tx, id)?;
        tx.commit().app()?;
        Ok(metadata)
    }
}

pub(super) fn generated_name(id: i64, original: &str, mime: &str) -> String {
    // A supplied label is never an export path. Default to an inert extension
    // for unknown formats and preserve the original name in the entry.
    let suffix = original
        .rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_lowercase())
        .unwrap_or_default();
    let ext = match suffix.as_str() {
        "jpg" | "jpeg" | "png" | "webp" | "gif" | "bmp" | "avif" | "heic" | "heif" | "tif"
        | "tiff" | "mp4" | "m4v" | "webm" | "mov" | "mkv" | "avi" | "mp3" | "m4a" | "wav"
        | "flac" | "ogg" | "opus" | "pdf" | "txt" | "md" | "csv" | "json" | "zip" => {
            suffix.as_str()
        }
        _ => match mime {
            "image/jpeg" => "jpg",
            "image/heic" => "heic",
            "image/heif" => "heif",
            "image/png" => "png",
            "image/webp" => "webp",
            "image/gif" => "gif",
            "audio/ogg" => "ogg",
            "audio/mpeg" => "mp3",
            "audio/wav" => "wav",
            "audio/webm" | "video/webm" => "webm",
            "video/mp4" => "mp4",
            "video/quicktime" => "mov",
            "application/pdf" => "pdf",
            "text/plain" => "txt",
            _ => "bin",
        },
    };
    format!("note-{id:08}.{ext}")
}

fn status(db: &Connection, id: i64) -> Result<Value> {
    if !db
        .prepare_cached("SELECT 1 FROM notes WHERE id=?1")
        .app()?
        .exists([id])
        .app()?
    {
        return Err(format!("Note {id} not found."));
    }
    // Contiguous fixed-size chunks let us read progress from one index
    // lookup, even for a large import. Never select file bytes for status.
    db.query_row(
        "SELECT f.name,f.filename,f.size,f.mime,coalesce(e.status,'pending'),e.sha256,
         coalesce((SELECT chunk_index*196608+length(data) FROM file_chunks
                  WHERE note_id=f.note_id ORDER BY chunk_index DESC LIMIT 1),0),
         n.actor,n.created_at,n.method,n.session_id
         FROM note_files f JOIN note_view n ON n.id=f.note_id LEFT JOIN file_events e ON f.note_id=e.note_id AND e.phase=1
         WHERE f.note_id=?1",
        [id],
        |r| {
            Ok(json!({
                "id":id, "name":r.get::<_,String>(0)?, "filename":r.get::<_,String>(1)?,
                "size":r.get::<_,i64>(2)?, "mime":r.get::<_,String>(3)?,
                "status":r.get::<_,String>(4)?, "sha256":r.get::<_,Option<String>>(5)?,
                "received":r.get::<_,i64>(6)?,
                "actor":r.get::<_,String>(7)?, "created_at":r.get::<_,String>(8)?,
                "method":r.get::<_,String>(9)?, "session_id":r.get::<_,String>(10)?
            }))
        },
    )
    .optional()
    .app()
    .map(|v| v.unwrap_or(Value::Null))
}

fn verified_digest(db: &Connection, id: i64) -> Result<String> {
    let metadata = status(db, id)?;
    if metadata["status"] != "pending" || metadata["received"] != metadata["size"] {
        return Err("Only a pending file with all bytes present can finish.".into());
    }
    let size = metadata["size"].as_u64().ok_or("Invalid file size.")? as usize;
    copy_and_hash(db, id, size, &mut std::io::sink())
}

// Import, preview and export all check the same sequence of stored chunks.
// The caller keeps any copy private until its digest matches.
pub(super) fn copy_and_hash(
    db: &Connection,
    id: i64,
    size: usize,
    out: &mut impl std::io::Write,
) -> Result<String> {
    let mut hash = Sha256::new();
    let mut stmt = db
        .prepare("SELECT chunk_index,data FROM file_chunks WHERE note_id=?1 ORDER BY chunk_index")
        .app()?;
    let mut rows = stmt.query([id]).app()?;
    let mut offset = 0;
    while let Some(row) = rows.next().app()? {
        let bytes = row
            .get_ref(1)
            .app()?
            .as_blob()
            .map_err(|_| "Invalid file chunk.")?;
        if offset >= size
            || row.get::<_, i64>(0).app()? != (offset / CHUNK) as i64
            || bytes.len() != (size - offset).min(CHUNK)
        {
            return Err("The file chunk sequence is inconsistent.".into());
        }
        hash.update(bytes);
        out.write_all(bytes).map_err(|e| e.to_string())?;
        offset += bytes.len();
    }
    if offset != size {
        return Err("The file is incomplete.".into());
    }
    let mut encoded = String::with_capacity(64);
    for b in hash.finalize().iter() {
        write!(encoded, "{b:02x}").expect("String formatting is infallible");
    }
    Ok(encoded)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fresh() -> Store {
        Store::open(std::path::Path::new(":memory:")).unwrap()
    }

    fn file(store: &mut Store, request: Value) -> Value {
        store.file_request(request, "Tester").unwrap()
    }

    fn reject(store: &mut Store, request: Value) {
        assert!(store.file_request(request, "Tester").is_err());
    }

    #[test]
    fn complete_requires_every_chunk_in_order_and_publishes_once() {
        let mut s = fresh();
        let pending = file(
            &mut s,
            json!({"op":"begin","name":"Walk.MP4","size":CHUNK+2,"mime":"video/mp4"}),
        );
        assert_eq!(pending["filename"], "note-00000001.mp4");
        assert_eq!(pending["status"], "pending");
        let head =
            json!({"op":"chunk","id":1,"index":0,"data":BASE64_STANDARD.encode(vec![0u8; CHUNK])});
        let tail = json!({"op":"chunk","id":1,"index":1,"data":"YWI="});
        reject(&mut s, tail.clone());
        reject(&mut s, json!({"op":"chunk","id":1,"index":0,"data":"YWI="}));
        assert_eq!(file(&mut s, head.clone())["received"], CHUNK);
        reject(&mut s, head);
        reject(&mut s, json!({"op":"finish","id":1}));
        reject(&mut s, json!({"op":"chunk","id":1,"index":1,"data":"!"}));
        let n = s
            .run(json!({"op":"add","text":"Still typing"}), "Other", false)
            .unwrap();
        assert_eq!(n["id"], 2);
        assert!(file(&mut s, json!({"op":"status","id":2})).is_null());
        assert_eq!(file(&mut s, tail)["received"], CHUNK + 2);
        reject(&mut s, json!({"op":"read","id":1,"index":0}));
        let done = file(&mut s, json!({"op":"finish","id":1}));
        assert_eq!(done["status"], "complete");
        assert_eq!(
            done["sha256"],
            "8904c0600b9f83437d7dc72423ee0a38f4224f5907bfddaf10f836c657376361"
        );
        assert_eq!(
            file(&mut s, json!({"op":"read","id":1,"index":1})),
            json!({"data":"YWI="})
        );
        reject(&mut s, json!({"op":"finish","id":1}));
        reject(&mut s, json!({"op":"stop","id":1,"reason":"cancelled"}));
        reject(
            &mut s,
            json!({"op":"begin","name":"","size":2,"retry_of":1}),
        );
        assert_eq!(done, file(&mut s, json!({"op":"status","id":1})));
    }

    #[test]
    fn empty_file_and_failed_reservations() {
        let mut s = fresh();
        for req in [
            json!({"op":"begin","name":"/tmp/a","size":3}),
            json!({"op":"begin","name":"..\\xyz","size":3}),
            json!({"op":"begin","name":"x","size":MAX_FILE+1}),
            json!({"op":"begin","name":"x","size":0,"path":"a"}),
            json!({"op":"begin","name":"x","size":0,"parent_id":8}),
            json!({"op":"begin","name":"","size":3,"parent_id":1,"retry_of":1}),
        ] {
            reject(&mut s, req);
        }
        let req = json!({"op":"begin","name":"","size":0,"mime":"image/png"});
        assert!(s.run(req.clone(), "Tester", false).is_err());
        assert_eq!(file(&mut s, req)["name"], "note-00000001.png");
        let done = file(&mut s, json!({"op":"finish","id":1}));
        assert_eq!(
            done["sha256"],
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        let list = s
            .run(json!({"op":"list","q":"00000001.png"}), "Reader", true)
            .unwrap();
        assert_eq!(list["total"], 1);
        assert_eq!(
            file(
                &mut s,
                json!({"op":"begin","name":"run.exe","size":MAX_FILE,"parent_id":1})
            )["filename"],
            "note-00000002.bin"
        );
        assert_eq!(
            s.run(json!({"op":"get","id":2}), "Reader", true).unwrap()["parent_id"],
            1
        );
    }

    #[test]
    fn adding_again_is_a_fresh_sibling_and_does_not_change_the_first_attempt() {
        let mut s = fresh();
        s.run(json!({"op":"add","text":"Jane Smith"}), "You", false)
            .unwrap();
        let start = json!({"op":"begin","name":"receipt.pdf","size":2,"parent_id":1});
        let first = file(&mut s, start.clone());
        assert_eq!(first["id"], 2);
        file(&mut s, json!({"op":"chunk","id":2,"index":0,"data":"YWI="}));
        file(&mut s, json!({"op":"stop","id":2,"reason":"cancelled"}));
        reject(
            &mut s,
            json!({"op":"begin","name":"receipt.pdf","size":2,"retry_of":2}),
        );
        reject(
            &mut s,
            json!({"op":"begin","name":"receipt.pdf","size":2,"parent_id":2}),
        );
        let second = file(&mut s, start);
        assert_eq!(second["id"], 3);
        assert_eq!(second["received"], 0);
        reject(&mut s, json!({"op":"finish","id":3}));
        reject(&mut s, json!({"op":"read","id":2,"index":0}));
        file(&mut s, json!({"op":"chunk","id":3,"index":0,"data":"Y2Q="}));
        file(&mut s, json!({"op":"finish","id":3}));
        let home = s.run(json!({"op":"list"}), "AI", true).unwrap();
        assert_eq!(home["total"], 1);
        assert_eq!(home["items"][0]["child_count"], 2);
        let journal = s.run(json!({"op":"get","id":1}), "AI", true).unwrap();
        assert_eq!(journal["children"][0]["file_status"], "complete");
        assert_eq!(journal["children"][1]["file_status"], "cancelled");
        assert_eq!(file(&mut s, json!({"op":"status","id":2}))["received"], 2);
    }

    #[test]
    fn database_rejects_replacement_and_stale_access() {
        let mut s = fresh();
        file(&mut s, json!({"op":"begin","name":"a","size":2}));
        file(&mut s, json!({"op":"chunk","id":1,"index":0,"data":"YWI="}));
        for recursive in [false, true] {
            s.db.pragma_update(None, "recursive_triggers", recursive)
                .unwrap();
            for table in ["note_files", "file_events", "file_chunks"] {
                for sql in [
                    format!("REPLACE INTO {table} SELECT * FROM {table}"),
                    format!("DELETE FROM {table}"),
                    format!("UPDATE {table} SET note_id=note_id"),
                ] {
                    assert!(s.db.execute(&sql, []).is_err(), "{sql}");
                }
            }
        }
        s.read_only = true;
        reject(&mut s, json!({"op":"finish","id":1}));
        assert_eq!(
            file(&mut s, json!({"op":"status","id":1}))["status"],
            "pending"
        );
        s.read_only = false;
        s.db.execute("DROP TRIGGER chunks_next", []).unwrap();
        reject(&mut s, json!({"op":"status","id":1}));
        reject(&mut s, json!({"op":"finish","id":1}));
    }
}
