#[allow(dead_code)]
pub mod app_server;
pub mod daemon;
pub mod native;

use serde_json::{Value, json};

const THREAD_READ_METHOD: &str = "thread/read";

fn thread_read_params(thread_id: &str, include_turns: bool) -> Value {
    json!({
        "threadId": thread_id,
        "includeTurns": include_turns,
    })
}

impl app_server::AppServerClient {
    pub fn read_thread(
        &mut self,
        thread_id: &str,
        include_turns: bool,
    ) -> Result<Value, app_server::Error> {
        self.request_raw(
            THREAD_READ_METHOD,
            Some(thread_read_params(thread_id, include_turns)),
        )
    }
}

impl daemon::DaemonClient {
    pub fn read_thread(
        &mut self,
        thread_id: &str,
        include_turns: bool,
    ) -> Result<Value, daemon::Error> {
        self.request_raw(
            THREAD_READ_METHOD,
            Some(thread_read_params(thread_id, include_turns)),
        )
    }
}
