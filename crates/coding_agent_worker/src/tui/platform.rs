pub(crate) enum BrowserTarget {
    Pairing(String),
    /// The web settings page that owns the runtime's name, access, and permissions.
    Settings(String),
}

pub(crate) fn open_pending_browser(pending: &mut Option<BrowserTarget>) -> Option<(String, bool)> {
    let target = pending.take()?;
    let (url, success, failure) = match target {
        BrowserTarget::Pairing(url) => (
            url,
            "sent the approval page to your browser",
            "could not launch a browser; use the pairing link",
        ),
        BrowserTarget::Settings(url) => (
            url,
            "opened the machine settings in your browser",
            "could not launch a browser; open the settings link shown in Config",
        ),
    };
    Some(match launch_browser_helper(&url) {
        Ok(()) => (success.to_owned(), false),
        Err(error) => (format!("{failure} ({error})"), true),
    })
}

pub(crate) fn launch_browser_helper(url: &str) -> std::io::Result<()> {
    let executable = std::env::current_exe()?;
    std::process::Command::new(executable)
        .args(["--open-url", url])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(|_| ())
}

/// Put text on the system clipboard.
pub(crate) fn copy_to_clipboard(text: &str) -> bool {
    thread_local! {
        static CLIPBOARD: std::cell::RefCell<Option<arboard::Clipboard>> = const { std::cell::RefCell::new(None) };
    }
    CLIPBOARD.with(|owner| {
        let mut owner = owner.borrow_mut();
        if owner.is_none() {
            *owner = arboard::Clipboard::new().ok();
        }
        owner
            .as_mut()
            .is_some_and(|clipboard| clipboard.set_text(text).is_ok())
    })
}
