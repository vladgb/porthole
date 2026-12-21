mod connection_center;
mod dialogs;
mod session_window;
mod theme;

use std::cell::RefCell;
use std::ffi::OsString;
use std::rc::Rc;
use std::sync::OnceLock;

use adw::prelude::*;
use gtk4::glib;
use libadwaita as adw;

const APP_ID: &str = "io.github.vladgb.Porthole";

/// One multi-threaded runtime for all sessions; GTK stays on the main thread.
fn runtime() -> &'static tokio::runtime::Runtime {
    static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("porthole-session")
            .enable_all()
            .build()
            .expect("failed to start the tokio runtime")
    })
}

/// Saved PCs and trusted certificates. GTK main thread only.
pub struct Config {
    pub store: RefCell<porthole_store::Store>,
    /// Shown once in the main window: why the saved configuration couldn't be (fully) loaded.
    pub problem: RefCell<Option<String>>,
}

pub fn config() -> Rc<Config> {
    thread_local! {
        static CONFIG: Rc<Config> = Rc::new(open_config());
    }
    CONFIG.with(Rc::clone)
}

/// Runs `future` on the Tokio runtime (needed by IronRDP and the keyring) and waits for it from
/// the GTK main loop. `None` if it panicked.
pub async fn on_runtime<F>(future: F) -> Option<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    runtime().spawn(future).await.ok()
}

fn open_config() -> Config {
    let (store, problem) = match porthole_store::Store::open_default() {
        Ok(store) => {
            let problem = store.recovered().first().map(|r| {
                tracing::warn!(path = %r.path.display(), backup = %r.backup.display(), "Unreadable store file moved aside");
                let what = porthole_store::what(&r.path);
                let mut what = what.to_owned();
                what[..1].make_ascii_uppercase();
                format!("{what} couldn't be read, so Porthole started without them. A copy was kept.")
            });
            (store, problem)
        }
        Err(e) => {
            tracing::warn!(error = %e, "Saved PCs unavailable");
            (
                porthole_store::Store::in_memory(),
                Some(format!(
                    "Saved PCs are unavailable because {e}. Changes won't be saved."
                )),
            )
        }
    };
    Config {
        store: RefCell::new(store),
        problem: RefCell::new(problem),
    }
}

fn main() -> glib::ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_env("PORTHOLE_LOG").unwrap_or_else(|_| "info,sspi=warn".into()),
        )
        .compact()
        .init();

    // The name the desktop shows for the app (permission prompts, sound settings, …).
    glib::set_application_name("Porthole");
    let app = adw::Application::builder()
        .application_id(APP_ID)
        .flags(gtk4::gio::ApplicationFlags::HANDLES_COMMAND_LINE)
        .build();
    app.connect_startup(|_| {
        // Installed, the icon comes from the icon theme; run from the source tree, from here.
        if let Some(display) = gtk4::gdk::Display::default() {
            let icons = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("data/icons");
            if icons.is_dir() {
                gtk4::IconTheme::for_display(&display).add_search_path(icons);
            }
        }
        gtk4::Window::set_default_icon_name(APP_ID);
        theme::follow();
    });
    app.connect_command_line(|app, command_line| {
        let args: Vec<OsString> = command_line.arguments().into_iter().skip(1).collect();
        match parse_args(&args) {
            Ok(launch) => {
                // Relative to where the command was typed, which can be another process.
                connection_center::launch(app, launch, |file| command_line.create_file_for_arg(file));
                glib::ExitCode::SUCCESS
            }
            Err(message) => {
                eprint!("{message}\nUsage: porthole [HOST[:PORT] | FILE.rdp | rdp://LINK] [-u|--user USER] [--app PROGRAM]\n");
                glib::ExitCode::FAILURE
            }
        }
    });
    app.run()
}

/// What to do when the app is started (or started again while running).
#[derive(Debug, Default, PartialEq)]
pub struct Launch {
    pub open: Option<Open>,
    pub user: Option<String>,
    /// Show only this program's windows (RemoteApp).
    pub program: Option<String>,
}

#[derive(Debug, PartialEq)]
pub enum Open {
    Address(String),
    /// A path or `file:` URI of an `.rdp` file.
    File(OsString),
    /// An `rdp:` link.
    Link(String),
}

impl Open {
    fn new(arg: &OsString) -> Self {
        let text = arg.to_string_lossy();
        let lower = text.to_ascii_lowercase();
        if lower.starts_with("rdp:") {
            Self::Link(text.into_owned())
        } else if lower.starts_with("file:") || lower.ends_with(".rdp") || lower.contains('/') {
            Self::File(arg.clone())
        } else {
            Self::Address(text.into_owned())
        }
    }
}

fn parse_args(args: &[OsString]) -> Result<Launch, String> {
    let mut launch = Launch::default();
    let mut args = args.iter();
    let text = |arg: &OsString| arg.to_string_lossy().into_owned();
    while let Some(arg) = args.next() {
        match text(arg).as_str() {
            "-u" | "--user" => launch.user = Some(args.next().map(text).ok_or("--user needs a value")?),
            "--app" => launch.program = Some(args.next().map(text).ok_or("--app needs a program")?),
            other if other.starts_with('-') => return Err(format!("Unknown option {other}")),
            _ if launch.open.is_none() => launch.open = Some(Open::new(arg)),
            extra => return Err(format!("Unexpected argument {extra}")),
        }
    }
    Ok(launch)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(a: &[&str]) -> Vec<OsString> {
        a.iter().map(OsString::from).collect()
    }

    #[test]
    fn tells_addresses_files_and_links_apart() {
        let open = |arg: &str| Open::new(&arg.into());
        for address in ["pc", "pc:3390", "[fe80::1]:3390", "10.0.0.1"] {
            assert_eq!(open(address), Open::Address(address.into()));
        }
        for file in ["work.rdp", "Work.RDP", "/tmp/a", "./a", "file:///tmp/My%20PC.rdp"] {
            assert_eq!(open(file), Open::File(file.into()));
        }
        for link in ["rdp://pc", "RDP://pc", "rdp:pc", "rdp://full%20address=s:a.rdp"] {
            assert_eq!(open(link), Open::Link(link.into()));
        }
    }

    #[test]
    fn parses_launch_arguments() {
        assert_eq!(parse_args(&[]), Ok(Launch::default()));
        assert_eq!(
            parse_args(&args(&["pc:3390", "-u", r"D\a"])),
            Ok(Launch {
                open: Some(Open::Address("pc:3390".into())),
                user: Some(r"D\a".into()),
                program: None,
            })
        );
        assert_eq!(
            parse_args(&args(&["pc", "--app", "notepad.exe"])).map(|l| l.program),
            Ok(Some("notepad.exe".into()))
        );
        assert!(parse_args(&args(&["pc", "--app"])).is_err());
        assert!(parse_args(&args(&["--bogus"])).is_err());
        assert!(parse_args(&args(&["a", "b"])).is_err());
        assert!(parse_args(&args(&["-u"])).is_err());
    }
}
