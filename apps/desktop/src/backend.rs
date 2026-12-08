//! The desktop app's backend: the host agent when one runs, so VMs outlive the window;
//! otherwise an engine in this process, whose VMs shut down when the app quits.

use ui_egui::Backend;

#[cfg(unix)]
pub fn connect() -> Box<dyn Backend> {
    unix::connect()
}

#[cfg(not(unix))]
pub fn connect() -> Box<dyn Backend> {
    Box::new(ui_egui::backend::Offline)
}

#[cfg(unix)]
mod unix {
    use std::path::PathBuf;
    use std::time::Duration;

    use engine::Engine;
    use engine::commands::Registry;
    use engine::host::{self, Host};
    use serde_json::{Map, Value};
    use ui_egui::Backend;

    /// How long VMs started in this process get to shut down when the app quits.
    const GRACE: Duration = Duration::from_secs(30);

    pub fn connect() -> Box<dyn Backend> {
        let socket = agent::socket_path(&host::default_runtime_root());
        match agent::Client::connect(&socket) {
            Ok(_) => Box::new(Agent { socket }),
            Err(_) => Box::new(Local {
                engine: Engine::new(Host::detect()),
                registry: Registry::default(),
            }),
        }
    }

    /// The host agent, reached afresh for each call so a restarted agent is picked up.
    struct Agent {
        socket: PathBuf,
    }

    impl Agent {
        fn client(&self) -> Result<agent::Client, String> {
            agent::Client::connect(&self.socket).map_err(|e| e.to_string())
        }
    }

    impl Backend for Agent {
        fn describe(&mut self) -> Result<Value, String> {
            self.client()?.describe().map_err(|e| e.to_string())
        }

        fn run(&mut self, id: &str, arguments: &Map<String, Value>) -> Result<Value, String> {
            self.client()?.run(id, arguments).map_err(|e| e.to_string())
        }

        fn place(&self) -> String {
            "the host agent".into()
        }
    }

    /// An engine in this process.
    struct Local {
        engine: Engine,
        registry: Registry,
    }

    impl Backend for Local {
        fn describe(&mut self) -> Result<Value, String> {
            Ok(self.registry.describe())
        }

        fn run(&mut self, id: &str, arguments: &Map<String, Value>) -> Result<Value, String> {
            self.registry
                .run(&mut self.engine, id, arguments)
                .map_err(|e| e.to_string())
        }

        fn place(&self) -> String {
            "this app (VMs stop when it quits; start vmcraft-agent to keep them running)".into()
        }
    }

    impl Drop for Local {
        fn drop(&mut self) {
            self.engine.shut_down_all(GRACE);
        }
    }
}
