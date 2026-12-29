//! 로컬 서버를 안에서 켜고 자체 창에 띄우는 앱. 앱을 끝내면 서버도 끝난다.

use pgdesk_postgres::Connection;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use tauri::menu::{Menu, MenuItem, Submenu};
use tauri::webview::DownloadEvent;
use tauri::{AppHandle, Manager, Url, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

/// 토큰이 든 주소. 창을 열 때마다 쓴다.
struct Address(Url);

/// 앱을 켤 때 바로 열어도 되는 연결. 프로덕션은 화면에서 매번 고른다.
fn last_connection(file: &Path) -> Option<String> {
    let last = std::fs::read_to_string(file).ok()?;
    Connection::names().into_iter().find(|(name, production)| !production && *name == last)?;
    Some(last)
}

fn open_window(app: &AppHandle) -> tauri::Result<()> {
    static COUNT: AtomicUsize = AtomicUsize::new(0);
    let label = format!("main-{}", COUNT.fetch_add(1, Ordering::Relaxed));
    let url = app.state::<Address>().0.clone();
    let home = url.origin();
    WebviewWindowBuilder::new(app, label, WebviewUrl::External(url))
        .title("pgdesk")
        .inner_size(1280.0, 820.0)
        .min_inner_size(720.0, 480.0)
        // 읽은 데이터를 웹뷰가 디스크에 남기지 않는다.
        .incognito(true)
        .zoom_hotkeys_enabled(true)
        // 창은 이 서버만 보여 준다. `blob:` 은 CSV 저장이다.
        .on_navigation(move |to| to.origin() == home)
        .on_download(|webview, event| {
            if let DownloadEvent::Requested { destination, .. } = event {
                let Ok(folder) = webview.path().download_dir() else { return false };
                let name = destination.file_name().map_or("pgdesk.csv".into(), PathBuf::from);
                *destination = folder.join(name);
            }
            true
        })
        .build()?;
    Ok(())
}

fn focused(app: &AppHandle) -> Option<WebviewWindow> {
    app.webview_windows().into_values().find(|w| w.is_focused().unwrap_or(false))
}

fn on_menu(app: &AppHandle, id: &str) {
    let script = match id {
        "new" => {
            let _ = open_window(app);
            return;
        }
        "back" => "history.back()",
        "forward" => "history.forward()",
        "reload" => "location.reload()",
        _ => return,
    };
    if let Some(window) = focused(app) {
        let _ = window.eval(script);
    }
}

fn menu(app: &AppHandle) -> tauri::Result<Menu<tauri::Wry>> {
    let item = |id, text, key| MenuItem::with_id(app, id, text, true, Some(key));
    let menu = Menu::default(app)?;
    menu.append(&Submenu::with_items(
        app,
        "이동",
        true,
        &[
            &item("new", "새 창", "CmdOrCtrl+N")?,
            &item("back", "뒤로", "CmdOrCtrl+[")?,
            &item("forward", "앞으로", "CmdOrCtrl+]")?,
            &item("reload", "새로 고침", "CmdOrCtrl+R")?,
        ],
    )?)?;
    Ok(menu)
}

fn main() {
    tauri::Builder::default()
        .menu(menu)
        .on_menu_event(|app, event| on_menu(app, event.id().as_ref()))
        .setup(|app| {
            let file = app.path().home_dir()?.join(".config/pgdesk/last-connection");
            let last = last_connection(&file);
            let server = tauri::async_runtime::block_on(pgdesk_ui::bind(
                last.as_deref(),
                0,
                // 폴더가 없으면 연결도 없으므로 만들지 않는다.
                move |name| drop(std::fs::write(&file, name)),
            ))
            .map_err(|e| e.to_string())?;
            app.manage(Address(server.url.parse()?));
            tauri::async_runtime::spawn(server.run());
            open_window(app.handle())?;
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("pgdesk 를 시작하지 못했습니다");
}
