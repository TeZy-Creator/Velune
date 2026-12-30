//! The desktop window: a Tauri shell around the local UI, with native file dialogs.
use crate::app::{App, home};
use crate::http;
use anyhow::Result;
use rfd::{AsyncFileDialog, MessageButtons, MessageDialog, MessageDialogResult, MessageLevel};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tauri::{WebviewUrl, WebviewWindowBuilder, WindowEvent};

pub async fn pick(app: &App, a: &Value) -> Result<Value> {
    let project = app.say("Velune project", "Proyecto de Velune");
    let d = AsyncFileDialog::new();
    let models: &[&str] = &["glb", "gltf", "obj", "stl"];
    let name = a["name"].as_str().unwrap_or("untitled");
    let file = match a["mode"].as_str().unwrap_or("") {
        "open" => d.add_filter(project, &["velune", "forma"]).pick_file().await,
        "save" => d.add_filter(project, &["velune"]).set_file_name(format!("{name}.velune")).save_file().await,
        "import" => d.add_filter(app.say("3D models", "Modelos 3D"), models).pick_file().await,
        "picture" => d.add_filter(app.say("Pictures", "Imágenes"), &["png", "jpg", "jpeg"]).pick_file().await,
        "export" => {
            let d = d.add_filter("glTF binary", &["glb"]).add_filter("Wavefront OBJ", &["obj"]).add_filter("STL", &["stl"]);
            d.set_file_name(format!("{name}.glb")).save_file().await
        }
        "video" => d.add_filter(app.say("MP4 video", "Video MP4"), &["mp4"]).set_file_name(format!("{name}.mp4")).save_file().await,
        m => anyhow::bail!("unknown dialog '{m}'"),
    };
    Ok(json!({"path": file.map(|f| f.path().to_path_buf())}))
}

/// Keeps a copy of unsaved work so that a crash costs seconds, not hours.
async fn autosave(app: Arc<App>, path: PathBuf) {
    let mut last = 0;
    loop {
        tokio::time::sleep(Duration::from_secs(5)).await;
        let (app, path) = (app.clone(), path.clone());
        let job = move || {
            let s = app.session();
            if s.rev != last {
                if !s.dirty() {
                    let _ = std::fs::remove_file(&path);
                } else if let Err(e) = s.save_to(&path) {
                    eprintln!("autosave failed: {e:#}");
                }
            }
            s.rev
        };
        last = tokio::task::spawn_blocking(job).await.unwrap_or(last);
    }
}

pub fn run(app: Arc<App>, runtime: tokio::runtime::Runtime, file: Option<PathBuf>, port: Option<u16>) -> Result<()> {
    let backup = home()?.join("autosave.velune");
    // Unsaved work from when the program was called FORMA.
    if let Some(old) = dirs::data_local_dir().map(|d| d.join("FORMA").join("autosave.forma")).filter(|o| o.exists() && !backup.exists()) {
        std::fs::copy(&old, &backup)?;
        std::fs::rename(&old, old.with_extension("moved"))?;
    }
    if let Some(f) = &file {
        if backup.exists() {
            // Work recovered later is better than work overwritten now.
            let t = std::time::UNIX_EPOCH.elapsed()?.as_secs();
            std::fs::rename(&backup, backup.with_file_name(format!("recovered-{t}.velune")))?;
        }
        app.open_or_create(f)?;
    } else if backup.exists()
        && let Err(e) = app.session().recover(&backup)
    {
        // Keep the unreadable file for a person to look at instead of overwriting it.
        let _ = std::fs::rename(&backup, backup.with_extension("damaged"));
        eprintln!("could not recover the autosave: {e:#}");
    }
    // Windows needs a while, and some cores, for the window; the project gets ready on the others.
    let early = app.clone();
    std::thread::spawn(move || early.prepare(rayon::current_num_threads() / 2));
    let started = runtime.block_on(http::start(app.clone(), port))?;
    runtime.spawn(autosave(app.clone(), backup.clone()));

    tauri::Builder::default()
        .setup(move |t| {
            WebviewWindowBuilder::new(t, "main", WebviewUrl::External(started.url.parse()?))
                .title("Velune")
                .inner_size(1440.0, 900.0)
                .min_inner_size(960.0, 600.0)
                .disable_drag_drop_handler() // on Windows it keeps dragging inside the page from working
                .build()?;
            Ok(())
        })
        .on_window_event(move |window, event| {
            let WindowEvent::CloseRequested { api, .. } = event else { return };
            if app.session().dirty() {
                api.prevent_close();
                let (app, window, backup) = (app.clone(), window.clone(), backup.clone());
                // The dialog must not block the window's own event loop.
                std::thread::spawn(move || {
                    let r = MessageDialog::new()
                        .set_level(MessageLevel::Warning)
                        .set_title(app.say("Unsaved changes", "Cambios sin guardar"))
                        .set_description(app.say("Save the project before closing?", "¿Guardar el proyecto antes de cerrar?"))
                        .set_buttons(MessageButtons::YesNoCancel)
                        .show();
                    let close = match r {
                        MessageDialogResult::Yes => save(&app),
                        MessageDialogResult::No => true,
                        _ => false,
                    };
                    if close {
                        let _ = std::fs::remove_file(&backup);
                        let _ = window.destroy();
                    }
                });
            } else {
                let _ = std::fs::remove_file(&backup);
            }
        })
        .run(tauri::generate_context!())?;
    Ok(())
}

/// Saves to the project's file, asking for one if it has none. False when cancelled or failed.
fn save(app: &App) -> bool {
    let has_file = app.human("document", Value::Null).is_ok_and(|d| d["file"].is_string());
    let params = if has_file {
        Value::Null
    } else {
        let d = rfd::FileDialog::new().add_filter(app.say("Velune project", "Proyecto de Velune"), &["velune"]).set_file_name("untitled.velune");
        let Some(p) = d.save_file() else { return false };
        json!({"path": p, "overwrite": true}) // the dialog already asked
    };
    match app.human("save", params) {
        Ok(_) => true,
        Err(e) => {
            MessageDialog::new().set_level(MessageLevel::Error).set_title(app.say("Not saved", "No se guardó")).set_description(format!("{e:#}")).show();
            false
        }
    }
}
