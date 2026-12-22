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
    pub fn read_persisted_thread(&mut self, thread_id: &str) -> Result<Value, daemon::Error> {
        let reply = self.read_thread(thread_id, false)?;
        let thread = &reply["thread"];
        if thread["id"].as_str() != Some(thread_id) {
            return Err(daemon::Error::InvalidMessage("thread/read identity mismatch".into()));
        }
        match thread["ephemeral"].as_bool() {
            Some(false) => Ok(reply),
            Some(true) => Err(daemon::Error::InvalidMessage(format!(
                "thread `{thread_id}` is ephemeral; this operation requires a persisted thread"
            ))),
            None => Err(daemon::Error::InvalidMessage("thread/read missing boolean thread.ephemeral".into())),
        }
    }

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
