//! The Windows "Save as" and "Open" windows. NewsRO opens them itself, because Windows must be asked
//! not to leave a shortcut to the file in the account's recent documents (AppData\Roaming).

use std::path::PathBuf;

use tauri::{AppHandle, Manager};
use windows::core::{Interface, HSTRING, PCWSTR};
use windows::Win32::Foundation::{ERROR_CANCELLED, HWND};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    FileOpenDialog, FileSaveDialog, IFileDialog, IFileOpenDialog, IFileSaveDialog, FOS_DONTADDTORECENT, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FOS_NOCHANGEDIR,
    SIGDN_FILESYSPATH,
};

/// "Save as" with a proposed name; None when cancelled.
pub async fn save(app: &AppHandle, kind: &str, extension: &str, name: &str) -> Result<Option<PathBuf>, String> {
    ask(app, Ask { kind: kind.into(), pattern: pattern(&[extension]), save: Some((extension.into(), name.into())) }).await
}

/// "Open" for one existing file; None when cancelled.
pub async fn pick(app: &AppHandle, kind: &str, extensions: &[&str]) -> Result<Option<PathBuf>, String> {
    ask(app, Ask { kind: kind.into(), pattern: pattern(extensions), save: None }).await
}

struct Ask {
    kind: HSTRING,
    pattern: HSTRING,
    /// Extension and proposed name.
    save: Option<(HSTRING, HSTRING)>,
}

fn pattern(extensions: &[&str]) -> HSTRING {
    extensions.iter().map(|e| format!("*.{e}")).collect::<Vec<_>>().join(";").into()
}

/// The window runs on its own thread, with the COM apartment it needs; NewsRO's window waits behind it.
async fn ask(app: &AppHandle, ask: Ask) -> Result<Option<PathBuf>, String> {
    let owner = app.get_webview_window("main").and_then(|w| w.hwnd().ok()).map(|h| h.0 as isize);
    let (done, answer) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        // SAFETY: COM is started and stopped on this thread and every object is released in between.
        let shown = unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE).ok().and_then(|()| {
                let shown = show(&ask, owner.map(|h| HWND(h as _)));
                CoUninitialize();
                shown
            })
        };
        let _ = done.send(shown);
    });
    match answer.await {
        Ok(Ok(path)) => Ok(Some(path)),
        Ok(Err(e)) if e.code() == ERROR_CANCELLED.to_hresult() => Ok(None),
        Ok(Err(e)) => Err(format!("Fereastra Windows pentru fișiere nu s-a deschis: {}", e.message())),
        Err(_) => Err("Fereastra Windows pentru fișiere s-a închis neașteptat.".into()),
    }
}

/// # Safety
/// COM must be started on this thread.
unsafe fn show(ask: &Ask, owner: Option<HWND>) -> windows::core::Result<PathBuf> {
    let filter = [COMDLG_FILTERSPEC { pszName: PCWSTR(ask.kind.as_ptr()), pszSpec: PCWSTR(ask.pattern.as_ptr()) }];
    let dialog: IFileDialog = match &ask.save {
        Some((extension, name)) => {
            let dialog: IFileSaveDialog = CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER)?;
            dialog.SetDefaultExtension(extension)?;
            dialog.SetFileName(name)?;
            dialog.cast()?
        }
        None => {
            let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
            dialog.SetOptions(dialog.GetOptions()? | FOS_FILEMUSTEXIST)?;
            dialog.cast()?
        }
    };
    dialog.SetFileTypes(&filter)?;
    dialog.SetOptions(dialog.GetOptions()? | FOS_DONTADDTORECENT | FOS_FORCEFILESYSTEM | FOS_NOCHANGEDIR)?;
    dialog.Show(owner)?;
    let path = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
    let found = path.to_string();
    CoTaskMemFree(Some(path.0 as _));
    Ok(PathBuf::from(found?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_extension_is_offered_together() {
        assert_eq!(pattern(&["opml", "xml"]).to_string(), "*.opml;*.xml");
        assert_eq!(pattern(&["json"]).to_string(), "*.json");
    }
}
