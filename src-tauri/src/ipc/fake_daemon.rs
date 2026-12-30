//! A small `ziti-edge-tunnel` for the tests: it keeps a status, switches its
//! identities and records each command.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use serde_json::{json, Value};

use super::client::Client;
use super::model::{Identity, TunnelStatus};

/// Login URL in the reply to `ExternalAuth` and to a registration.
pub const LOGIN_URL: &str = "https://idp.example.com/authorize?state=x";

/// Return an active identity that waits for its login when `needs_login`.
pub fn identity(identifier: &str, needs_login: bool) -> Identity {
    Identity {
        identifier: identifier.into(),
        active: true,
        needs_ext_auth: needs_login,
        ..Default::default()
    }
}

pub struct FakeDaemon {
    dir: tempdir::Dir,
    status: Arc<Mutex<TunnelStatus>>,
    sent: Arc<Mutex<Vec<String>>>,
    stop: Arc<AtomicBool>,
}

impl FakeDaemon {
    pub fn new(identities: Vec<Identity>) -> Self {
        Self::refusing(identities, |_| false)
    }

    /// Start a daemon that refuses each command for which `refuse` returns
    /// true. A command reads like `IdentityOnOff /ids/a.json false`.
    pub fn refusing(
        identities: Vec<Identity>,
        mut refuse: impl FnMut(&str) -> bool + Send + 'static,
    ) -> Self {
        let mut status = TunnelStatus {
            identities,
            ..Default::default()
        };
        status.service_version.version = "v1.22.1".into();
        let daemon = Self {
            dir: tempdir::Dir::new(),
            status: Arc::new(Mutex::new(status)),
            sent: Arc::default(),
            stop: Arc::default(),
        };
        let listener = UnixListener::bind(daemon.dir.path().join("cmd.sock")).unwrap();
        let (status, sent, stop) = (
            daemon.status.clone(),
            daemon.sent.clone(),
            daemon.stop.clone(),
        );
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                if stop.load(Ordering::SeqCst) {
                    return;
                }
                let mut stream = stream.unwrap();
                let mut line = String::new();
                BufReader::new(&stream).read_line(&mut line).unwrap();
                let request: Value = serde_json::from_str(&line).unwrap();
                let command = describe(&request);
                let reply = if command == "Status" {
                    json!({"Success": true, "Data": *status.lock().unwrap()})
                } else {
                    sent.lock().unwrap().push(command.clone());
                    if refuse(&command) {
                        json!({"Success": false, "Error": "refused by the test"})
                    } else {
                        let data = run(&request, &mut status.lock().unwrap());
                        json!({"Success": true, "Data": data})
                    }
                };
                let _ = stream.write_all(format!("{reply}\n").as_bytes());
            }
        });
        daemon
    }

    pub fn client(&self) -> Client {
        let uid = std::fs::metadata(self.dir.path()).unwrap().uid();
        Client::new(self.dir.path().join("cmd.sock")).with_trusted_uids(vec![uid])
    }

    pub fn status(&self) -> MutexGuard<'_, TunnelStatus> {
        self.status.lock().unwrap()
    }

    /// Return the commands so far, without the status requests.
    pub fn sent(&self) -> Vec<String> {
        self.sent.lock().unwrap().clone()
    }

    /// Return a directory for the state files of a test.
    pub fn dir(&self) -> &std::path::Path {
        self.dir.path()
    }
}

impl Drop for FakeDaemon {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Wakes the thread, so it sees the flag and ends.
        let _ = UnixStream::connect(self.dir.path().join("cmd.sock"));
    }
}

fn describe(request: &Value) -> String {
    let mut text = request["Command"].as_str().unwrap().to_owned();
    for key in ["Identifier", "IdentityFilename", "Provider", "OnOff"] {
        match &request["Data"][key] {
            Value::Null => {}
            Value::String(value) => text.push_str(&format!(" {value}")),
            value => text.push_str(&format!(" {value}")),
        }
    }
    text
}

/// Change the status like the daemon does and return the reply data.
fn run(request: &Value, status: &mut TunnelStatus) -> Value {
    let data = &request["Data"];
    let identifier = data["Identifier"].as_str().unwrap_or_default();
    match request["Command"].as_str().unwrap() {
        "IdentityOnOff" => {
            for identity in &mut status.identities {
                if identity.identifier == identifier {
                    identity.active = data["OnOff"] == true;
                }
            }
            Value::Null
        }
        "RemoveIdentity" => {
            status.identities.retain(|i| i.identifier != identifier);
            Value::Null
        }
        "AddIdentity" => {
            let file = format!("/ids/{}.json", data["IdentityFilename"].as_str().unwrap());
            if data["EnrollMode"] == "token" {
                // The identity appears only after the sign-in.
                return json!({"identifier": file, "url": LOGIN_URL});
            }
            status.identities.push(identity(&file, true));
            Value::Null
        }
        "ExternalAuth" => json!({"identifier": identifier, "url": LOGIN_URL}),
        other => panic!("unexpected command {other}"),
    }
}

/// Minimal self-cleaning temporary directory for socket tests.
pub mod tempdir {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU32, Ordering};

    static COUNTER: AtomicU32 = AtomicU32::new(0);

    pub struct Dir(PathBuf);

    impl Dir {
        pub fn new() -> Self {
            let n = COUNTER.fetch_add(1, Ordering::SeqCst);
            let path = std::env::temp_dir().join(format!("zd-test-{}-{n}", std::process::id()));
            std::fs::create_dir_all(&path).unwrap();
            Dir(path)
        }
        pub fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}
