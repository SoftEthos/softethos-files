#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
use contributor::Contributor;
use notes_core::Store;
use serde_json::Value;
use std::sync::{Arc, Mutex};
use tauri::Manager;
mod contributor;
mod location;
mod notebook;
const EXTENSION: &str = "bfiles";
const OTHER_EXTENSION: &str = "bnotes";
const OTHER_APP: &str = "SoftEthos Notes";
const APP_TITLE: &str = "SoftEthos Files";
const DB_VAR: &str = "SOFTETHOS_FILES_DB";
const TRIAL_VAR: &str = "SOFTETHOS_FILES_TRIAL";

#[cfg(target_os = "linux")]
mod heic;
#[cfg(not(target_os = "linux"))]
mod heic {
    pub fn convert(_: &[u8]) -> Result<Vec<u8>, String> {
        Err("HEIC preview is available on Linux. Use Export copy for the original.".into())
    }
}

// Only installed after a notebook has been chosen and validated.
struct Database {
    store: Arc<Mutex<Option<Store>>>,
    path: std::path::PathBuf,
    name: String,
}

#[tauri::command]
async fn notes(
    request: Value,
    db: tauri::State<'_, Database>,
    contributor: tauri::State<'_, Arc<Contributor>>,
) -> Result<Value, String> {
    let session = contributor.session()?;
    // Lock contention or a slow disk must not stall WebKit's event loop.
    let state = db.store.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let mut handle = state
            .lock()
            .map_err(|_| "Database unavailable. Please reopen Notes.")?;
        handle
            .as_mut()
            .ok_or("Notebook is closing.")?
            .run_as(request, &session, false)
    })
    .await
    .map_err(|e| format!("Cannot run notebook operation: {e}"))?
}

// Use a separate connection so hashing and exports never hold the text queue.
#[tauri::command]
async fn file_op(
    request: Value,
    db: tauri::State<'_, Database>,
    contributor: tauri::State<'_, Arc<Contributor>>,
) -> Result<Value, String> {
    let session = contributor.session()?;
    let path = db.path.clone();
    tauri::async_runtime::spawn_blocking(move || {
        if request["op"] == "read" {
            return Err("Use Export copy for file contents.".into());
        }
        Store::open_existing(&path)?.file_request_as(request, &session)
    })
    .await
    .map_err(|e| format!("Import failed: {e}"))?
}

#[tauri::command]
async fn export_file(id: i64, db: tauri::State<'_, Database>) -> Result<String, String> {
    let source = db.path.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let path = Store::open_read_only(&source)?.export_file(id)?;
        Ok(path.to_string_lossy().into_owned())
    })
    .await
    .map_err(|e| format!("Export failed: {e}"))?
}

// This read accepts one notebook ID. No paths, raw file requests, or
// temporary exports are needed to display a saved image.
#[tauri::command]
async fn preview_image(
    id: i64,
    db: tauri::State<'_, Database>,
) -> Result<tauri::ipc::Response, String> {
    let source = db.path.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let bytes = Store::open_read_only(&source)?.preview_image_with_heic(id, heic::convert)?;
        Ok(tauri::ipc::Response::new(bytes))
    })
    .await
    .map_err(|e| format!("Cannot load image: {e}"))?
}

fn main() {
    // Identify this copy without opening a window or touching a notebook.
    let mut args = std::env::args_os().skip(1);
    if args.next().is_some_and(|arg| arg == "--version") && args.next().is_none() {
        println!("{APP_TITLE} {}", env!("CARGO_PKG_VERSION"));
        return;
    }

    #[cfg(target_os = "linux")]
    if std::env::args_os()
        .nth(1)
        .is_some_and(|s| s == heic::SWITCH)
    {
        std::process::exit(heic::worker());
    }
    let startup = notebook::start().unwrap_or_else(|e| notebook::startup_error(&e));
    #[cfg(target_os = "linux")]
    if !matches!(startup, notebook::Startup::Cancelled)
        && std::env::var_os("DISPLAY").is_none()
        && std::env::var_os("WAYLAND_DISPLAY").is_none()
    {
        eprintln!(
            "{APP_TITLE} needs a graphical desktop. Use the CLI or MCP server for headless access."
        );
        std::process::exit(1);
    }
    let mut context = tauri::generate_context!();
    let window = &mut context.config_mut().app.windows[0];
    let builder = tauri::Builder::default().manage(notebook::Picker::default());
    let builder = match startup {
        notebook::Startup::Welcome => {
            window.url = tauri::WebviewUrl::App("start.html".into());
            builder
        }
        notebook::Startup::Book(book) => {
            window.title = book.title();
            builder.manage(book.into_database())
        }
        notebook::Startup::Cancelled => return,
    };
    builder
        .setup(|app| {
            app.manage(Contributor::open(app.path().app_config_dir().ok())?);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            notes,
            contributor::set_contributor,
            notebook::choose_notebook,
            notebook::notebook_location,
            notebook::show_in_files,
            notebook::copy_file_path,
            file_op,
            export_file,
            preview_image,
        ])
        .build(context)
        .expect("Unable to open SoftEthos Files")
        .run(|app, event| {
            if let tauri::RunEvent::Exit = event {
                // The runtime may exit without dropping managed state. Close the
                // connection explicitly so the last writer checkpoints SQLite's WAL.
                let Some(db) = app.try_state::<Database>() else {
                    return;
                };
                drop(
                    db.store
                        .lock()
                        .unwrap_or_else(|poison| poison.into_inner())
                        .take(),
                );
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tauri::ipc::{CallbackFn, InvokeBody};
    use tauri::test::{get_ipc_response, mock_builder, INVOKE_KEY};

    #[test]
    fn packaged_ui_can_call_the_real_command() {
        let ctx = tauri::generate_context!();
        for file in [
            "index.html",
            "start.html",
            "start.js",
            "app.js",
            "style.css",
            "icon.png",
            "close-guard.js",
            "files.js",
            "files.css",
        ] {
            assert!(
                ctx.assets().get(&file.into()).is_some(),
                "missing asset: {file}"
            );
        }
        let temp = std::env::temp_dir().join(format!(
            "softethos-ipc-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&temp).unwrap();
        let app = mock_builder()
            .manage(Contributor::open(Some(temp.join("config"))).unwrap())
            .manage(Database {
                name: "Test".into(),
                store: Arc::new(Mutex::new(Some(
                    Store::open(&temp.join("test.db")).unwrap(),
                ))),
                path: temp.join("test.db"),
            })
            .invoke_handler(tauri::generate_handler![
                notes,
                contributor::set_contributor,
                notebook::notebook_location,
                file_op,
                export_file,
                preview_image
            ])
            .build(ctx)
            .unwrap();
        let window = tauri::WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .unwrap();
        let ipc = |cmd: &str, body: Value| {
            get_ipc_response(
                &window,
                tauri::webview::InvokeRequest {
                    cmd: cmd.into(),
                    callback: CallbackFn(1),
                    error: CallbackFn(2),
                    url: "tauri://localhost".parse().unwrap(),
                    body: InvokeBody::Json(body),
                    headers: Default::default(),
                    invoke_key: INVOKE_KEY.into(),
                },
            )
        };
        let invoke =
            |cmd: &str, body: Value| ipc(cmd, body).unwrap().deserialize::<Value>().unwrap();
        let call = |request: Value| invoke("notes", json!({"request":request}));
        let file = |request: Value| invoke("file_op", json!({"request":request}));
        assert_eq!(invoke("notebook_location", json!({}))["contributor"], "");
        let jane = call(json!({"op":"add","text":"Jane"}));
        assert_eq!(jane["actor"], "Unknown");
        assert_eq!(jane["method"], "Desktop");
        assert!(jane["session_id"].is_string());
        assert!(ipc(
            "notes",
            json!({"request":{"op":"add","text":"No","actor":"Override"}})
        )
        .is_err());
        assert_eq!(invoke("set_contributor", json!({"name":" Anne "})), "Anne");
        assert_eq!(
            invoke("notebook_location", json!({}))["contributor"],
            "Anne"
        );
        let first = call(json!({"op":"add","text":"Broke a dish","parent_id":jane["id"]}));
        assert!(ipc(
            "file_op",
            json!({"request":{
                "op":"begin", "name":"forged.txt", "size":4, "actor":"Override"
            }})
        )
        .is_err());
        let item = file(json!({
            "op":"begin", "name":"receipt.txt", "size":4, "parent_id":jane["id"]
        }));
        let id = &item["id"];
        assert_eq!(item["status"], "pending");
        let pending = call(json!({"op":"get","id":id}));
        assert_eq!(pending["parent_id"], jane["id"]);
        assert_eq!(pending["file_status"], "pending");
        assert_eq!(pending["actor"], "Anne");
        assert_eq!(pending["method"], "Desktop");
        assert_eq!(pending["session_id"], first["session_id"]);
        file(json!({"op":"chunk","id":id,"index":0,"data":"RmlsZQ=="}));

        // An ordinary entry can be added under Jane while the file is pending.
        let second = call(
            json!({"op":"add","text":"Replacement dish bought for $22","parent_id":jane["id"]}),
        );
        assert_eq!(file(json!({"op":"finish","id":id}))["status"], "complete");
        let receipt = call(json!({"op":"get","id":id,"text_only":true}));
        assert_eq!(receipt["parent_id"], jane["id"]);
        assert_eq!(receipt["file_status"], "complete");
        assert_eq!(receipt["session_id"], first["session_id"]);
        assert_eq!(first["actor"], "Anne");
        assert_ne!(first["session_id"], jane["session_id"]);
        assert_eq!(first["session_id"], second["session_id"]);
        let home = call(json!({"op":"list"}));
        assert_eq!(home["items"][0]["actor"], "Unknown");
        assert_eq!(home["total"], 1);
        assert_eq!(home["items"][0]["child_count"], 3);
        let open = call(json!({"op":"get","id":jane["id"]}));
        assert_eq!(open["children"], json!([second, receipt, first]));
        let found = call(json!({"op":"list","q":"$22"}));
        assert_eq!(found["items"][0]["parent_text"], "Jane");
        assert_eq!(found["total"], 1);

        // A real 1x1 PNG. Only the deliberate preview command returns bytes.
        assert!(ipc("preview_image", json!({"id":id})).is_err());
        assert!(ipc("preview_image", json!({"path":"/some/file.png"})).is_err());
        let image = file(json!({"op":"begin","name":"sample.png","size":69,"parent_id":1}));
        let img = &image["id"];
        file(
            json!({"op":"chunk","id":img,"index":0,"data":"iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGMQCFgAAAF0AQFrYJXPAAAAAElFTkSuQmCC"}),
        );
        assert!(ipc("preview_image", json!({"id":img})).is_err());
        file(json!({"op":"finish","id":img}));
        assert!(ipc(
            "file_op",
            json!({"request":{"op":"read","id":img,"index":0}})
        )
        .is_err());
        assert!(ipc("notes", json!({"request":{"op":"preview_image","id":img}})).is_err());
        let result = ipc("preview_image", json!({"id":img})).unwrap();
        let tauri::ipc::InvokeResponseBody::Raw(bytes) = result else {
            panic!("Expected a binary image")
        };
        assert_eq!(bytes.len(), 69);
        assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
        // Previewing an HEIC sends a JPEG to the view, but export must retain
        // every byte of the original. The codec is optional on test hosts.
        use base64::prelude::{Engine as _, BASE64_STANDARD};
        let source = include_bytes!("../../../tests/sample.heic");
        let photo =
            file(json!({"op":"begin","name":"Receipt.HEIC","size":source.len(),"parent_id":1}));
        let photo = &photo["id"];
        file(json!({"op":"chunk","id":photo,"index":0,"data":BASE64_STANDARD.encode(source)}));
        assert!(ipc("preview_image", json!({"id":photo})).is_err());
        file(json!({"op":"finish","id":photo}));
        let preview = ipc("preview_image", json!({"id":photo}));
        if cfg!(target_os = "linux") && std::env::var_os("NOTES_TEST_HEIC_BINARY").is_some() {
            let tauri::ipc::InvokeResponseBody::Raw(jpeg) = preview.unwrap() else {
                panic!("Expected a JPEG preview")
            };
            assert!(jpeg.starts_with(&[0xff, 0xd8]) && jpeg.ends_with(&[0xff, 0xd9]));
        } else {
            assert!(preview.err().unwrap().to_string().contains("Export copy"));
        }
        assert!(!temp.join("exports").exists());
        let path = invoke("export_file", json!({"id":photo}));
        assert_eq!(std::fs::read(path.as_str().unwrap()).unwrap(), source);
        let path = invoke("export_file", json!({"id":id}));
        assert_eq!(std::fs::read(path.as_str().unwrap()).unwrap(), b"File");
        drop((window, app));
        std::fs::remove_dir_all(temp).unwrap();
    }
}
