//! Publish only verified bytes, in memory for preview or under exports/ for a copy.
//! No notes API, MCP request, or webview command takes a destination path.
use super::{
    check_schema,
    files::{copy_and_hash, generated_name},
    preview, DbResult, Result, Store,
};
use rusqlite::{Connection, OptionalExtension};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

const MAX_PREVIEW: usize = 16 * 1024 * 1024;

struct CompletedFile {
    id: i64,
    name: String,
    mime: String,
    size: usize,
    sha256: String,
}

impl CompletedFile {
    fn load(db: &Connection, id: i64) -> Result<Self> {
        if !check_schema(db)? {
            return Err("The notebook is empty.".into());
        }
        db.query_row(
            "SELECT name,mime,size,sha256 FROM note_files JOIN file_events USING(note_id)
             WHERE note_id=?1 AND phase=1 AND status='complete'",
            [id],
            |r| {
                Ok(Self {
                    id,
                    name: r.get(0)?,
                    mime: r.get(1)?,
                    size: r.get::<_, u32>(2)? as usize,
                    sha256: r.get(3)?,
                })
            },
        )
        .optional()
        .app()?
        .ok_or_else(|| "Only completed files can be previewed or exported.".into())
    }

    // The caller keeps the buffer or temporary file private until this succeeds.
    fn copy_verified(&self, db: &Connection, out: &mut impl Write) -> Result<()> {
        if copy_and_hash(db, self.id, self.size, out)? != self.sha256 {
            return Err("Stored bytes do not match the completed file. Check a backup.".into());
        }
        Ok(())
    }
}

impl Store {
    /// Read a bounded image into memory. Only the desktop preview needs these bytes.
    pub fn preview_image(&mut self, id: i64) -> Result<Vec<u8>> {
        self.preview_image_with_heic(id, |_| {
            Err("HEIC preview is unavailable. Use Export copy.".into())
        })
    }

    /// Decode only after verification and after releasing the database snapshot.
    /// The optional desktop converter returns a JPEG, never an original HEIF stream.
    pub fn preview_image_with_heic(
        &mut self,
        id: i64,
        convert: impl FnOnce(&[u8]) -> Result<Vec<u8>>,
    ) -> Result<Vec<u8>> {
        let tx = self.db.transaction().app()?;
        let file = CompletedFile::load(&tx, id)?;
        if file.size > MAX_PREVIEW {
            return Err("This file exceeds the 16 MiB preview limit.".into());
        }
        let mut bytes = Vec::with_capacity(file.size);
        file.copy_verified(&tx, &mut bytes)?;
        tx.commit().app()?;
        if file.name.rsplit_once('.').is_some_and(|(_, ext)| {
            ext.eq_ignore_ascii_case("heic") || ext.eq_ignore_ascii_case("heif")
        }) {
            if !preview::heic_header(&bytes) {
                return Err(
                    "This file does not contain a supported HEIC photo. Use Export copy.".into(),
                );
            }
            let jpeg = convert(&bytes)?;
            if jpeg.len() > MAX_PREVIEW || !jpeg.ends_with(&[0xff, 0xd9]) {
                return Err("Could not prepare the HEIC preview. Use Export copy.".into());
            }
            preview::check("preview.jpg", &jpeg)?;
            return Ok(jpeg);
        }
        preview::check(&file.name, &bytes)?;
        Ok(bytes)
    }

    pub fn export_file(&mut self, id: i64) -> Result<PathBuf> {
        let path = self
            .db
            .path()
            .ok_or("Export requires a notebook on disk.")?;
        let directory = Path::new(path)
            .parent()
            .ok_or("No notebook folder.")?
            .join("exports");
        let tx = self.db.transaction().app()?;
        let file = CompletedFile::load(&tx, id)?;
        // Derive the safe filename again rather than trusting a path in a notebook.
        let target = directory.join(generated_name(id, &file.name, &file.mime));
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        match builder.create(&directory) {
            Ok(()) => {}
            Err(e)
                if e.kind() == std::io::ErrorKind::AlreadyExists
                    && directory.symlink_metadata().is_ok_and(|m| m.is_dir()) => {}
            Err(e) => return Err(format!("Cannot create the exports directory: {e}")),
        }
        if target.symlink_metadata().is_ok() {
            return Err(format!(
                "An exported copy already exists at {}. Move that copy before exporting again.",
                target.display()
            ));
        }
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|e| e.to_string())?
            .as_nanos();
        let tmp = directory.join(format!(".partial-{}-{nonce}", std::process::id()));
        let mut options = fs::OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut out = options.open(&tmp).map_err(|e| e.to_string())?;
        let result = (|| -> Result<()> {
            file.copy_verified(&tx, &mut out)?;
            tx.commit().app()?;
            out.sync_all().map_err(|e| e.to_string())?;
            drop(out);
            fs::hard_link(&tmp, &target)
                .map_err(|e| format!("Cannot publish verified copy: {e}"))?;
            Ok(())
        })();
        let _ = fs::remove_file(&tmp);
        result.map(|_| target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const GIF: &str = "R0lGODdhAgADAIEAAH9/fwAAAAAAAAAAACwAAAAAAgADAAAIBgABCBwYEAA7";

    fn upload(s: &mut Store, name: &str) -> i64 {
        let start = s
            .file_request(
                json!({"op":"begin","name":name,"mime":"image/gif","size":45}),
                "Tester",
            )
            .unwrap();
        let id = start["id"].as_i64().unwrap();
        s.file_request(json!({"op":"chunk","id":id,"index":0,"data":GIF}), "Tester")
            .unwrap();
        assert!(s.preview_image(id).is_err());
        s.file_request(json!({"op":"finish","id":id}), "Tester")
            .unwrap();
        id
    }

    #[test]
    fn preview_is_read_only_and_export_still_accepts_other_extensions() {
        use base64::prelude::{Engine as _, BASE64_STANDARD};
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("softethos-preview-{}-{nonce}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("test.db");
        let mut s = Store::open(&path).unwrap();
        let image = upload(&mut s, "東京.GiF");
        let mislabeled = upload(&mut s, "test.png");
        let other = upload(&mut s, "test.bin");
        let bytes = BASE64_STANDARD.decode(GIF).unwrap();
        let mut reader = Store::open_read_only(&path).unwrap();
        assert_eq!(reader.preview_image(image).unwrap(), bytes);
        assert!(reader.preview_image(mislabeled).is_err());
        assert!(reader.preview_image(other).is_err());
        assert!(!dir.join("exports").exists());
        assert_eq!(fs::read(reader.export_file(other).unwrap()).unwrap(), bytes);
        drop((reader, s));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn rejects_oversize_before_reading_and_detects_tampered_chunks() {
        let mut s = Store::open(Path::new(":memory:")).unwrap();
        upload(&mut s, "test.gif");
        // Simulate damage to a disposable database, restoring each original trigger.
        fn damage(s: &Store, trigger: &str, sql: &str) {
            let create: String =
                s.db.query_row(
                    "SELECT sql FROM sqlite_schema WHERE name=?1",
                    [trigger],
                    |r| r.get(0),
                )
                .unwrap();
            s.db.execute_batch(&format!("DROP TRIGGER {trigger}; {sql}; {create};"))
                .unwrap();
        }
        damage(&s, "files_no_update", "UPDATE note_files SET size=16777217");
        assert!(s.preview_image(1).unwrap_err().contains("16 MiB"));
        damage(&s, "files_no_update", "UPDATE note_files SET size=45");
        damage(
            &s,
            "chunks_no_update",
            "UPDATE file_chunks SET chunk_index=1",
        );
        assert!(s.preview_image(1).unwrap_err().contains("sequence"));
        damage(
            &s,
            "chunks_no_update",
            "UPDATE file_chunks SET chunk_index=0,data=zeroblob(45)",
        );
        assert!(s.preview_image(1).unwrap_err().contains("do not match"));
    }
}
