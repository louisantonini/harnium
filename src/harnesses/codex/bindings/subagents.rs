#[path = "subagents_activity.rs"]
pub mod activity;
#[path = "subagents_list.rs"]
mod list;

use crate::core::Binding;
use crate::core::contract::{Contract, Effect, Response};

pub const BINDINGS: &[Binding] = &[
    Binding::new(
        "subagents.protocol.list",
        "List subagent threads for an explicit project and parent thread over App Server JSON-RPC (direct children via parentThreadId, or full tree via --descendants / ancestorThreadId)",
        list::APP_SERVER_LIST,
    )
    .bind(Contract::read(
        "app-server subagents list",
        list::args,
        list::RESPONSE_SHAPE,
    )),
    Binding::new(
        "subagents.protocol.observe-activity",
        "Observe bounded live subagent lifecycle transitions (subAgentActivity items: started, interacted, interrupted, completed) for one already-loaded persisted thread on an explicitly targeted local daemon socket without cold-loading or mutating the thread",
        activity::DAEMON_ACTIVITY,
    )
    .bind(Contract {
        path: "app-server subagents activity",
        args: activity::args,
        effect: Effect::Observe,
        response: Response::Json(activity::RESPONSE_SHAPE),
    }),
];
