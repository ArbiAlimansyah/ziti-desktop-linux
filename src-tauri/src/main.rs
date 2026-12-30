#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod activity;
#[cfg(target_os = "linux")]
mod autostart;
mod defaults;
mod dns_alert;
mod event_loop;
mod login_clock;
mod mfa;
mod pause_control;
mod power;
mod prompts;
mod report;
mod services;
mod settings;
mod theme;
mod tray;
mod update;
mod view;

use ziti_desktop_core::{
    atomic_file, daemon, dns, identities, ipc, login, login_flow, login_gate, pause, problem_log,
};

use event_loop::{read_status, CONTACT, EVENT_LINK, EVENT_LOG, NOTICE_PREFS, STATUS_LINK};
use ipc::client::{Client, Request, DEFAULT_COMMAND_SOCKET};
use ipc::expiry::EXPIRY_CACHE;
use ipc::model::{is_authenticated, IdentityInfo, TunnelStatus};
use login_flow::{fresh_status, WAITS};
use login_gate::LOGIN_GATE;
use settings::{Settings, SettingsStore};
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::LazyLock;
use std::time::{Duration, Instant, SystemTime};
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_autostart::ManagerExt;
use tauri_plugin_opener::OpenerExt;
use view::StatusView;

/// Run blocking work on the blocking thread pool and map a join error to text.
pub async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(work)
        .await
        .map_err(|e| e.to_string())?
}

/// Open a checked URL in the default browser.
fn open_url(app: &AppHandle, url: &url::Url) -> Result<(), String> {
    app.opener()
        .open_url(url.as_str(), None::<&str>)
        .map_err(|e| e.to_string())
}

/// Login end per active identity without a pending login, from the refresh
/// token expiry in `ZitiDump` (the access token expiry when there is no
/// refresh token). Identities without a value are left out.
fn exact_login_ends(
    client: &Client,
    status: &TunnelStatus,
    infos: &[IdentityInfo],
    now: u64,
) -> HashMap<String, u64> {
    let logged_in: Vec<&str> = status
        .identities
        .iter()
        // the daemon clears ExtAuthProviders after a login, so every active
        // identity without a pending login is asked; cert-only identities
        // give an empty value, which the cache keeps as well
        .filter(|i| i.active && !i.needs_ext_auth && is_authenticated(infos, &i.identifier))
        .map(|i| i.identifier.as_str())
        .collect();
    EXPIRY_CACHE.retain(&logged_in);
    logged_in
        .into_iter()
        .filter_map(|id| {
            let value = EXPIRY_CACHE.get(id, Instant::now(), now, || {
                client.login_expiry(id).ok().map(Option::unwrap_or_default)
            })?;
            Some((id.to_owned(), value.refresh.or(value.access)?))
        })
        .collect()
}

/// Read the daemon status and return the view model for the window.
#[tauri::command]
async fn tunnel_status(app: AppHandle) -> Result<StatusView, String> {
    blocking(move || {
        let client = Client::new(DEFAULT_COMMAND_SOCKET);
        let status = read_status(&client)?;
        CONTACT.forget_inactive(&status);
        pause_control::follow_status(&app, &status);
        // Older daemons reject or lack ListIdentities; the view then shows no login state.
        let infos = client.list_identities(&status).unwrap_or_default();
        let now = login_clock::unix_now();
        let ends = login_clock::LOGIN_CLOCK.observe(&status, now);
        let exact = exact_login_ends(&client, &status, &infos, now);
        Ok(StatusView::build(&status, &infos, &ends, &exact, |id| {
            login_clock::LOGIN_CLOCK.was_signed_in(id)
        })
        .with_lost_contact(|id| CONTACT.is_lost(id, Instant::now())))
    })
    .await
}

/// Check that the names of the services are resolved by the tunnel only.
#[tauri::command]
async fn dns_check() -> Result<dns::check::DnsCheck, String> {
    blocking(|| {
        let check = check_dns()?;
        DNS_ALERT.follow(check.state);
        Ok(check)
    })
    .await
}

fn check_dns() -> Result<dns::check::DnsCheck, String> {
    read_status(&Client::new(DEFAULT_COMMAND_SOCKET)).map(|status| dns::check::run(&status))
}

static DNS_ALERT: LazyLock<dns_alert::DnsAlert> = LazyLock::new(Default::default);

/// Check the names again and show a desktop notice when they bypass the tunnel
/// or another program claims them, once per problem.
#[tauri::command]
async fn dns_alert(app: AppHandle) -> Result<(), String> {
    blocking(move || {
        let check = check_dns()?;
        if let Some(notice) = DNS_ALERT.notice(check.state, check.contested_by.as_deref()) {
            event_loop::show(&app, &notice);
        }
        Ok(())
    })
    .await
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct AppInfo {
    version: String,
    /// The program file was replaced since the app started.
    update_pending: bool,
}

#[tauri::command]
fn app_info(app: AppHandle, program: State<update::ProgramFile>) -> AppInfo {
    AppInfo {
        version: app.package_info().version.to_string(),
        update_pending: program.was_replaced(),
    }
}

/// The app has to start again after its end, see `start_again`.
static RESTART: AtomicBool = AtomicBool::new(false);

/// End the app and start it again. The tunnel is not touched.
#[tauri::command]
fn restart_app(app: AppHandle) {
    RESTART.store(true, Ordering::Relaxed);
    app.exit(0);
}

/// Start the program file once more. `AppHandle::request_restart` does the same,
/// but it repeats all arguments, so an app from the login item would come back
/// without its window.
fn start_again(app: &AppHandle) {
    // Frees the name of the single instance, otherwise the new one ends.
    app.cleanup_before_exit();
    let env = app.env();
    let started = tauri::process::current_binary(&env).and_then(|path| {
        std::process::Command::new(path)
            .args(update::restart_args(&env.args_os, HIDDEN_ARG))
            .spawn()
    });
    if let Err(e) = started {
        eprintln!("the app did not start again: {e}");
    }
}

/// Return a plain text report for the help desk; it works without the tunnel.
#[tauri::command]
async fn support_report(app: AppHandle) -> Result<String, String> {
    blocking(move || {
        let info = app_info(app.clone(), app.state());
        let status = read_status(&Client::new(DEFAULT_COMMAND_SOCKET));
        let none = HashMap::new();
        let view = status.as_ref().map(|status| {
            StatusView::build(status, &[], &none, &none, |_| false)
                .with_lost_contact(|id| CONTACT.is_lost(id, Instant::now()))
        });
        // Without a status the check still tells about the helper.
        let dns = dns::check::run(&status.as_ref().cloned().unwrap_or_default());
        Ok(report::text(&report::Facts {
            time: SystemTime::now(),
            app_version: &info.version,
            update_pending: info.update_pending,
            system: std::fs::read_to_string("/etc/os-release")
                .ok()
                .and_then(|text| report::system_name(&text)),
            status: view.as_ref().map_err(|e| e.as_str()),
            dns: serde_json::to_value(dns).unwrap_or_default(),
            problems: [&STATUS_LINK, &EVENT_LINK]
                .into_iter()
                .filter_map(problem_log::ProblemLog::last)
                .collect(),
            events: &EVENT_LOG.newest_first(),
        }))
    })
    .await
}

/// Start the external login of one identity and open the provider page in
/// the default browser. The window arguments must match an active identity
/// with an expired or running external login in a fresh status; the URL
/// comes from the daemon and is checked first.
#[tauri::command]
async fn external_login(
    app: AppHandle,
    identifier: String,
    provider: Option<String>,
) -> Result<(), String> {
    let id = identifier.clone();
    let result = start_external_login(app, identifier, provider).await;
    if result.is_err() {
        // No browser page waits for this identity, so others may log in.
        LOGIN_GATE.release(&id);
    }
    result
}

async fn start_external_login(
    app: AppHandle,
    identifier: String,
    provider: Option<String>,
) -> Result<(), String> {
    let raw = blocking(move || {
        login_flow::start_external_login(
            &Client::new(DEFAULT_COMMAND_SOCKET),
            &LOGIN_GATE,
            WAITS,
            &identifier,
            provider.as_deref(),
        )
    })
    .await?;
    open_url(
        &app,
        &login::with_fresh_login(login::checked_login_url(&raw)?),
    )
}

/// Start the TOTP enrollment of one identity. The reply carries the TOTP
/// seed as QR code and text; it goes to the window only and is never logged.
#[tauri::command]
async fn mfa_enroll(identifier: String) -> Result<mfa::EnrollmentView, String> {
    blocking(move || {
        let client = Client::new(DEFAULT_COMMAND_SOCKET);
        mfa::check_mfa_request(&fresh_status(&client)?, &identifier, mfa::MfaStep::Enroll)?;
        let data = client
            .send(&Request::EnableMfa { identifier })
            .map_err(|e| e.to_string())?;
        mfa::enrollment_view(&data)
    })
    .await
}

/// Confirm the TOTP enrollment (`MfaStep::Verify`) or send a code for a
/// login or a posture check (`MfaStep::Submit`).
#[tauri::command]
async fn mfa_code(identifier: String, code: String, verify: bool) -> Result<(), String> {
    blocking(move || {
        let code = mfa::checked_code(&code)?;
        let client = Client::new(DEFAULT_COMMAND_SOCKET);
        let step = if verify {
            mfa::MfaStep::Verify
        } else {
            mfa::MfaStep::Submit
        };
        mfa::check_mfa_request(&fresh_status(&client)?, &identifier, step)?;
        let request = if verify {
            Request::VerifyMfa { identifier, code }
        } else {
            Request::SubmitMfa { identifier, code }
        };
        client.send(&request).map(drop).map_err(|e| e.to_string())
    })
    .await
}

/// Open the web address of one service in the default browser. The URL is
/// built from a fresh status, never taken from the window.
#[tauri::command]
async fn open_service(
    app: AppHandle,
    identifier: String,
    service: String,
    address: String,
) -> Result<(), String> {
    let url = blocking(move || {
        let status = fresh_status(&Client::new(DEFAULT_COMMAND_SOCKET))?;
        services::link_in_status(&status, &identifier, &service, &address)
    })
    .await?;
    open_url(&app, &url)
}

/// Remove one identity from the daemon. The identifier must be in a fresh status.
#[tauri::command]
async fn remove_identity(identifier: String) -> Result<(), String> {
    blocking(move || {
        login_flow::remove_identity(
            &Client::new(DEFAULT_COMMAND_SOCKET),
            &LOGIN_GATE,
            &identifier,
        )
    })
    .await
}

/// Enroll a new identity from the content of a token file.
#[tauri::command]
async fn add_identity(name: String, jwt: String) -> Result<(), String> {
    identities::check_file_name(&name)?;
    let jwt = identities::checked_jwt(&jwt)?;
    blocking(move || {
        Client::new(DEFAULT_COMMAND_SOCKET)
            .send(&Request::AddIdentity {
                file_name: name,
                jwt,
            })
            .map(drop)
            .map_err(|e| e.to_string())
    })
    .await
}

/// Add an identity by controller URL and open the sign-in page of its identity
/// provider. `enroll` registers a new identity at the controller. Returns the
/// identifier of the identity that signs in.
#[tauri::command]
async fn add_identity_url(
    app: AppHandle,
    name: String,
    url: String,
    provider: String,
    enroll: bool,
) -> Result<String, String> {
    identities::check_file_name(&name)?;
    let url = identities::checked_controller_url(&url)?;
    let provider = identities::checked_provider(&provider)?;
    let (identifier, raw) = blocking(move || {
        let client = Client::new(DEFAULT_COMMAND_SOCKET);
        if enroll {
            login_flow::enroll_new_identity(&client, &LOGIN_GATE, &name, &url, provider.as_deref())
        } else {
            login_flow::add_known_identity(
                &client,
                &LOGIN_GATE,
                WAITS,
                name,
                url,
                provider.as_deref(),
            )
        }
    })
    .await?;
    open_url(
        &app,
        &login::with_fresh_login(login::checked_login_url(&raw)?),
    )?;
    Ok(identifier)
}

/// Return the prefill of the "Add by URL" form and of the welcome card.
#[tauri::command]
fn enrollment_defaults(app: AppHandle) -> Result<defaults::EnrollmentDefaults, String> {
    app.path()
        .app_config_dir()
        .map(|dir| defaults::load(&dir, Path::new(defaults::SYSTEM_DIR)))
        .map_err(|e| e.to_string())
}

/// Return the tunnel events of this app session, newest first.
#[tauri::command]
fn activity_events() -> Vec<activity::EventEntry> {
    EVENT_LOG.newest_first()
}

/// Return the newest journal lines of the tunnel service up to `max_level`.
#[tauri::command]
async fn tunnel_journal(lines: u32, max_level: u8) -> Result<Vec<activity::JournalLine>, String> {
    blocking(move || activity::read_journal(lines, max_level)).await
}

/// Return true for a dark system colour scheme, `null` when unknown.
#[tauri::command]
async fn system_dark() -> Option<bool> {
    tauri::async_runtime::spawn_blocking(theme::system_dark)
        .await
        .ok()
        .flatten()
}

/// Open the settings file in the app config directory.
fn settings_store(app: &AppHandle) -> Result<SettingsStore, String> {
    app.path()
        .app_config_dir()
        .map(|dir| SettingsStore::new(&dir))
        .map_err(|e| e.to_string())
}

/// Apply the notice switches of `settings` to the event loop.
fn apply_notice_prefs(settings: &Settings) {
    NOTICE_PREFS.set(settings.notify_login, settings.notify_services);
}

/// Return the saved settings, or the defaults.
#[tauri::command]
fn load_settings(app: AppHandle) -> Result<Settings, String> {
    Ok(settings_store(&app)?.load())
}

/// Check, save and apply the settings of the settings page.
#[tauri::command]
fn save_settings(app: AppHandle, settings: Settings) -> Result<(), String> {
    settings.check()?;
    settings_store(&app)?
        .save(&settings)
        .map_err(|e| e.to_string())?;
    apply_notice_prefs(&settings);
    Ok(())
}

/// Start argument of the login item; the window stays hidden in the panel.
const HIDDEN_ARG: &str = "--hidden";

/// The login item of the user and the one of the package.
#[cfg(target_os = "linux")]
fn login_item(app: &AppHandle) -> Result<autostart::LoginItem, String> {
    let home = app.path().home_dir().map_err(|e| e.to_string())?;
    Ok(autostart::LoginItem::new(
        // The plugin always uses this directory.
        &home.join(".config/autostart"),
        Path::new(autostart::SYSTEM_DIR),
        &app.package_info().name,
    ))
}

/// Return true when the app starts at login.
#[tauri::command]
fn autostart_state(app: AppHandle) -> Result<bool, String> {
    #[cfg(target_os = "linux")]
    return login_item(&app).map(|item| item.is_on());
    #[cfg(not(target_os = "linux"))]
    app.autolaunch().is_enabled().map_err(|e| e.to_string())
}

/// Add or remove the login item of the app.
#[tauri::command]
fn set_autostart(app: AppHandle, on: bool) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    if login_item(&app)?
        .switch_system_item(on)
        .map_err(|e| e.to_string())?
    {
        return Ok(());
    }
    let manager = app.autolaunch();
    if on {
        manager.enable()
    } else {
        manager.disable()
    }
    .map_err(|e| e.to_string())
}

/// Longest time to report a wake or an unlock to a daemon that does not
/// answer; later the report has no value.
const REPORT_WAIT: Duration = Duration::from_secs(30);

fn main() {
    tauri::Builder::default()
        // Must come first: a second start only shows the running window.
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            tray::show_main(app);
        }))
        .plugin(
            tauri_plugin_autostart::Builder::new()
                .arg(HIDDEN_ARG)
                .build(),
        )
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            let program = tauri::process::current_binary(&app.env()).unwrap_or_default();
            app.manage(update::ProgramFile::at(program));
            // The first status corrects this, see `follow_status`.
            let paused = pause_control::pause_store(app.handle())
                .map(|s| s.exists())
                .unwrap_or(false);
            if let Ok(store) = settings_store(app.handle()) {
                apply_notice_prefs(&store.load());
            }
            if let Ok(dir) = app.path().app_config_dir() {
                login_clock::LOGIN_CLOCK.attach(&dir);
            }
            tray::install(app.handle(), paused)?;
            if !std::env::args().any(|a| a == HIDDEN_ARG) {
                tray::show_main(app.handle());
            }
            let handle = app.handle().clone();
            std::thread::spawn(move || event_loop::follow_events(handle));
            power::watch(|request| {
                let sent = Client::new(DEFAULT_COMMAND_SOCKET).send_when_reachable(
                    &request,
                    Instant::now() + REPORT_WAIT,
                    Duration::from_secs(2),
                );
                if let Err(e) = sent {
                    eprintln!("wake or unlock not reported: {e}");
                }
            });
            let handle = app.handle().clone();
            std::thread::spawn(move || {
                theme::watch_system_dark(|dark| {
                    let _ = handle.emit("system-dark", dark);
                })
            });
            Ok(())
        })
        // Closing the window hides it; the panel icon brings it back and
        // its Quit item ends the app.
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .invoke_handler(tauri::generate_handler![
            tunnel_status,
            dns_check,
            dns_alert,
            app_info,
            restart_app,
            support_report,
            external_login,
            mfa_enroll,
            mfa_code,
            load_settings,
            save_settings,
            open_service,
            system_dark,
            pause_control::set_identity_enabled,
            remove_identity,
            add_identity,
            add_identity_url,
            enrollment_defaults,
            activity_events,
            tunnel_journal,
            pause_control::pause_state,
            pause_control::disconnect_all,
            pause_control::reconnect_all,
            autostart_state,
            set_autostart
        ])
        .build(tauri::generate_context!())
        .expect("failed to build application")
        .run(|_app, _event| {
            if let tauri::RunEvent::Exit = _event {
                if RESTART.load(Ordering::Relaxed) {
                    start_again(_app);
                }
            }
            // macOS: a click on the Dock icon shows the hidden window again.
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Reopen { .. } = _event {
                tray::show_main(_app);
            }
        });
}
